use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::{
    BASE_DOCKERFILE, CreateRequest, Credential, Description, Kind, Limits, Provider,
    ProviderStatus, boot_command,
};
use crate::hub::Hub;
use corra_proto::Machine;

pub struct Modal {
    helper: std::path::PathBuf,
    base_image_lock: tokio::sync::Mutex<()>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    BuildImage {
        registry: String,
        commands: Vec<String>,
    },
    Create {
        image_id: String,
        runtime: Runtime,
        docker: bool,
        cpu: f64,
        cpu_limit: f64,
        memory_mib: u32,
        memory_limit_mib: u32,
        timeout_s: u64,
        env: BTreeMap<String, String>,
        command: Vec<String>,
        tags: BTreeMap<String, String>,
    },
    List {
        tags: BTreeMap<String, String>,
    },
    DeleteImage {
        image_id: String,
    },
    Status {
        sandbox_id: String,
    },
    Terminate {
        sandbox_id: String,
    },
    Snapshot {
        sandbox_id: String,
    },
    Bill {
        from: i64,
        to: i64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Vm,
    Gvisor,
}

#[derive(Deserialize)]
struct BilledHour {
    at: i64,
    usd: f64,
}

#[derive(Deserialize)]
struct BillReply {
    hours: Vec<BilledHour>,
}

#[derive(Deserialize)]
struct ImageReply {
    image_id: String,
}

#[derive(Deserialize)]
struct SandboxReply {
    sandbox_id: String,
}

#[derive(Deserialize)]
struct ListReply {
    sandbox_ids: Vec<String>,
}

#[derive(Deserialize)]
struct StatusReply {
    status: String,
}

#[derive(Deserialize)]
struct ErrorReply {
    error: String,
}

impl Request {
    fn within(&self) -> Duration {
        let minutes = match self {
            Request::List { .. }
            | Request::Status { .. }
            | Request::Terminate { .. }
            | Request::DeleteImage { .. }
            | Request::Bill { .. } => 1,
            Request::Create { .. } => 5,
            Request::Snapshot { .. } => 12,
            Request::BuildImage { .. } => 45,
        };
        Duration::from_secs(minutes * 60)
    }
}

fn reply<T: DeserializeOwned>(v: Value) -> Result<T> {
    if v.get("error").is_some() {
        let failed: ErrorReply =
            serde_json::from_value(v).context("reading the Modal helper's error")?;
        bail!("Modal: {}", failed.error);
    }
    serde_json::from_value(v).context("reading the Modal helper's reply")
}

impl Modal {
    pub fn new() -> Self {
        let helper = std::env::var_os("CORRA_MODAL_HELPER")
            .map(Into::into)
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.join("corra-modal")))
            })
            .unwrap_or_else(|| "corra-modal".into());
        Modal {
            helper,
            base_image_lock: tokio::sync::Mutex::new(()),
        }
    }

    async fn call<T: DeserializeOwned>(&self, hub: &Hub, req: &Request) -> Result<T> {
        let id = super::http::secret(hub, "modal.token_id").await?;
        let secret = super::http::secret(hub, "modal.token_secret").await?;
        let mut child = tokio::process::Command::new(&self.helper)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env(
                "HOME",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()),
            )
            .env("MODAL_TOKEN_ID", id)
            .env("MODAL_TOKEN_SECRET", secret)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", self.helper.display()))?;
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(serde_json::to_vec(req)?.as_slice()).await?;
        drop(stdin);
        let within = req.within();
        let out = tokio::time::timeout(within, child.wait_with_output())
            .await
            .map_err(|_| {
                anyhow!(
                    "Modal didn't answer within {}. Try again in a few minutes.",
                    super::http::spelled(within)
                )
            })??;
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| {
            anyhow!(
                "Modal helper failed: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
            )
        })?;
        reply(v)
    }
}

fn dockerfile_commands() -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in BASE_DOCKERFILE.lines() {
        let l = line.trim_end();
        if l.is_empty() || l.starts_with("FROM ") || l.starts_with('#') {
            continue;
        }
        match out.last_mut() {
            Some(prev) if prev.ends_with('\\') => {
                prev.push('\n');
                prev.push_str(l);
            }
            _ => out.push(l.to_string()),
        }
    }
    out
}

fn base_registry() -> String {
    BASE_DOCKERFILE
        .lines()
        .find_map(|l| l.strip_prefix("FROM "))
        .unwrap_or("ubuntu:24.04")
        .trim()
        .to_string()
}

const CPUS: &[u32] = &[1, 2, 4, 8, 16, 32];
const MEMORY_GB: &[u32] = &[2, 4, 8, 16, 32, 64];

pub fn create_request(image: &str, req: &CreateRequest, hub_id: &str) -> Request {
    let container = req.kind == "container";
    Request::Create {
        image_id: image.to_string(),
        runtime: if container {
            Runtime::Gvisor
        } else {
            Runtime::Vm
        },
        docker: container,
        cpu: 0.25,
        cpu_limit: f64::from(req.size.cpu),
        memory_mib: 1024,
        memory_limit_mib: req.size.memory_gb * 1024,
        timeout_s: 24 * 3600,
        env: req.env.iter().cloned().collect(),
        command: boot_command(),
        tags: BTreeMap::from([
            ("corra-hub".to_string(), hub_id.to_string()),
            ("corra-machine".to_string(), req.machine.to_string()),
        ]),
    }
}

impl Modal {
    async fn start(&self, hub: &Hub, image: &str, req: CreateRequest) -> Result<String> {
        let v: SandboxReply = self
            .call(
                hub,
                &create_request(image, &req, &super::hub_id(hub).await?),
            )
            .await?;
        Ok(v.sandbox_id)
    }
}

#[async_trait]
impl Provider for Modal {
    fn name(&self) -> &'static str {
        "modal"
    }

    fn describe(&self) -> Description {
        Description {
            label: "Modal",
            about: "Cloud machines billed on the CPU and memory they use.",
            keys_url: Some("https://modal.com/settings/tokens"),
            credentials: &[
                Credential {
                    name: "modal.token_id",
                    label: "Token ID",
                    hint: "Modal, Settings, API Tokens.",
                    optional: false,
                    check: None,
                },
                Credential {
                    name: "modal.token_secret",
                    label: "Token secret",
                    hint: "The secret half of the same token.",
                    optional: false,
                    check: None,
                },
            ],
            kinds: vec![
                Kind {
                    name: "vm",
                    label: "VM",
                    about: "A full Linux machine: Docker, FUSE and systemd all work.",
                    limits: Some(Limits {
                        cpus: CPUS,
                        memory_gb: MEMORY_GB,
                        sizes: &[],
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: &[],
                    }),
                    sleeps: "Its disk is snapshotted and the machine shut down.",
                    max_hours: Some(24),
                }
                .into(),
                Kind {
                    name: "container",
                    label: "Container",
                    about: "A lighter gVisor container: Docker runs only with --network host, no FUSE or systemd, and no GPUs in Corra yet.",
                    limits: Some(Limits {
                        cpus: CPUS,
                        memory_gb: MEMORY_GB,
                        sizes: &[],
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: &[],
                    }),
                    sleeps: "Its disk is snapshotted and the machine shut down.",
                    max_hours: Some(24),
                }
                .into(),
            ],
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        true
    }

    fn billed(&self) -> String {
        format!(
            "Starts small and grows on demand up to this. Billed per second for what it uses: about ${:.2} per CPU-hour and ${:.3} per GB-hour.",
            crate::pricing::MODAL_CPU.usd * 3600.0,
            crate::pricing::MODAL_MEMORY.usd * 3600.0
        )
    }

    fn max_lifetime(&self) -> Option<Duration> {
        Some(Duration::from_secs(24 * 3600))
    }

    async fn base_image(&self, hub: &Hub) -> Result<String> {
        let recipe = crate::hub::hash_token(BASE_DOCKERFILE);
        if let Some(id) = super::saved_base_image(hub.db(), "modal", &recipe).await? {
            return Ok(id);
        }
        let _guard = self.base_image_lock.lock().await;
        if let Some(id) = super::saved_base_image(hub.db(), "modal", &recipe).await? {
            return Ok(id);
        }
        let v: ImageReply = self
            .call(
                hub,
                &Request::BuildImage {
                    registry: base_registry(),
                    commands: dockerfile_commands(),
                },
            )
            .await?;
        let id = v.image_id;
        super::save_base_image(hub.db(), "modal", &recipe, &id).await?;
        Ok(id)
    }

    fn tells_its_bill(&self) -> bool {
        true
    }

    async fn bill(&self, hub: &Hub, from: i64, to: i64) -> Result<Vec<(i64, f64)>> {
        let v: BillReply = self.call(hub, &Request::Bill { from, to }).await?;
        Ok(v.hours.into_iter().map(|h| (h.at, h.usd)).collect())
    }

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let image = self.base_image(hub).await?;
        self.start(hub, &image, req).await
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn kinds_share_disk(&self) -> bool {
        true
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        let v: ImageReply = self
            .call(
                hub,
                &Request::Snapshot {
                    sandbox_id: provider_ref.to_string(),
                },
            )
            .await?;
        Ok(v.image_id)
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.start(hub, sleep_ref, req).await
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        let _: IgnoredAny = self
            .call(
                hub,
                &Request::DeleteImage {
                    image_id: sleep_ref.to_string(),
                },
            )
            .await?;
        Ok(())
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        let v: ListReply = self
            .call(
                hub,
                &Request::List {
                    tags: BTreeMap::from([("corra-hub".to_string(), super::hub_id(hub).await?)]),
                },
            )
            .await?;
        Ok(v.sandbox_ids)
    }

    async fn find(&self, hub: &Hub, m: &Machine) -> Result<Option<String>> {
        let v: ListReply = self
            .call(
                hub,
                &Request::List {
                    tags: BTreeMap::from([
                        ("corra-hub".to_string(), super::hub_id(hub).await?),
                        ("corra-machine".to_string(), m.id.to_string()),
                    ]),
                },
            )
            .await?;
        Ok(v.sandbox_ids.into_iter().next())
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        let _: IgnoredAny = self
            .call(
                hub,
                &Request::Terminate {
                    sandbox_id: provider_ref.to_string(),
                },
            )
            .await?;
        Ok(())
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        let v: StatusReply = self
            .call(
                hub,
                &Request::Status {
                    sandbox_id: provider_ref.to_string(),
                },
            )
            .await?;
        Ok(match v.status.as_str() {
            "running" => ProviderStatus::Running,
            "asleep" => ProviderStatus::Stopped,
            _ => ProviderStatus::Gone,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        name: String,
        request: Option<Value>,
        response: Value,
    }

    fn check_reply<T: DeserializeOwned>(case: &Case) {
        if let Err(e) = reply::<T>(case.response.clone()) {
            panic!(
                "{}: the hub can't read the reply in contract.json: {e:#}",
                case.name
            );
        }
    }

    #[test]
    fn the_hub_speaks_the_modal_helpers_contract() {
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../../../helpers/modal/testdata/contract.json"
        ))
        .unwrap();
        for case in &cases {
            let Some(sent) = &case.request else {
                let err = reply::<IgnoredAny>(case.response.clone()).unwrap_err();
                let said = case.response["error"].as_str().unwrap();
                assert!(err.to_string().contains(said), "{}: {err}", case.name);
                continue;
            };
            let req: Request = serde_json::from_value(sent.clone()).unwrap_or_else(|e| {
                panic!(
                    "{}: the hub's Request can't hold contract.json's request: {e}",
                    case.name
                )
            });
            assert_eq!(
                &serde_json::to_value(&req).unwrap(),
                sent,
                "{}: the hub would send a different request than contract.json",
                case.name
            );
            match req {
                Request::BuildImage { .. } | Request::Snapshot { .. } => {
                    check_reply::<ImageReply>(case)
                }
                Request::Create { .. } => check_reply::<SandboxReply>(case),
                Request::List { .. } => check_reply::<ListReply>(case),
                Request::Status { .. } => check_reply::<StatusReply>(case),
                Request::Bill { .. } => check_reply::<BillReply>(case),
                Request::DeleteImage { .. } | Request::Terminate { .. } => {
                    check_reply::<IgnoredAny>(case)
                }
            }
        }
    }
}
