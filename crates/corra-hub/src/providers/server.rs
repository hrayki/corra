use std::sync::RwLock;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use corra_proto::*;

use super::{
    BASE_DOCKERFILE, CreateRequest, Credential, Description, Provider, ProviderStatus, tell_stage,
};
use crate::hub::{Hub, hash_token};
use crate::rent;

const MAKING_FOR: Duration = Duration::from_secs(1200);
const ANSWER_IN: Duration = Duration::from_secs(120);

#[derive(Default)]
pub struct Servers {
    kinds: RwLock<Vec<KindInfo>>,
}

impl Servers {
    pub fn offer(&self, servers: &[Server]) {
        *self.kinds.write().unwrap() = servers
            .iter()
            .filter(|s| s.joined && !s.leaving && s.by_agent.is_none())
            .map(|s| KindInfo {
                name: s.id.to_string(),
                label: s.name.clone(),
                about: about(s),
                limits: None,
                sleeps: "Files and running programs stay when it sleeps. Programs stop if the server restarts.".into(),
                max_hours: None,
            })
            .collect();
    }
}

fn about(s: &Server) -> String {
    match &s.facts {
        Some(f) => format!(
            "{} CPUs, {} GB of memory and {} GB of disk, shared by the projects on it.",
            f.cpus,
            (f.memory_mb + 512) / 1024,
            f.disk_mb / 1024
        ),
        None => "Shared by the projects on it.".into(),
    }
}

fn reference(server: ServerId, machine: MachineId) -> String {
    format!("{server}/{machine}")
}

fn parts(provider_ref: &str) -> Result<(ServerId, MachineId)> {
    let (server, machine) = provider_ref
        .split_once('/')
        .ok_or_else(|| anyhow!("{provider_ref} isn't a machine on a server"))?;
    Ok((server.parse()?, machine.parse()?))
}

fn hostname(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(60)
        .collect();
    match clean.trim_matches('-') {
        "" => "corra".into(),
        s => s.into(),
    }
}

const MASKED: &[&str] = &[
    "apt-daily.timer",
    "apt-daily-upgrade.timer",
    "systemd-networkd.service",
    "systemd-networkd.socket",
    "systemd-networkd-wait-online.service",
    "systemd-resolved.service",
    "systemd-timesyncd.service",
    "systemd-udevd.service",
    "systemd-modules-load.service",
    "sys-kernel-config.mount",
    "sys-kernel-debug.mount",
];

pub fn base_system() -> BaseSystem {
    let lines = |word: &str| -> Vec<&str> {
        BASE_DOCKERFILE
            .lines()
            .filter_map(|l| l.strip_prefix(word))
            .collect()
    };
    let mut script = format!(
        "set -euo pipefail\nexport {}\ncd /root\napt-get update -q\napt-get install -yq --no-install-recommends systemd systemd-sysv dbus iproute2 iputils-ping\n",
        lines("ENV ").join(" ")
    );
    for run in lines("RUN ") {
        script.push_str(&format!("(\n{run}\n)\n"));
    }
    script.push_str(&format!(
        "cat >/etc/systemd/system/corra-runner.service <<'CORRA_UNIT'\n{}CORRA_UNIT\nmkdir -p /etc/systemd/system/multi-user.target.wants\nln -sf ../corra-runner.service /etc/systemd/system/multi-user.target.wants/\nfor unit in {}; do ln -sf /dev/null \"/etc/systemd/system/$unit\"; done\n",
        super::runner_unit(),
        MASKED.join(" ")
    ));
    BaseSystem {
        key: hash_token(&script)[..32].to_string(),
        script,
    }
}

impl Servers {
    async fn start(&self, hub: &Hub, server: ServerId, req: CreateRequest) -> Result<String> {
        let machine = req.machine;
        hub.server_work(
            server,
            ServerWork::Start {
                machine,
                env: req.env,
            },
            ANSWER_IN,
        )
        .await?;
        Ok(reference(server, machine))
    }
}

#[async_trait]
impl Provider for Servers {
    fn name(&self) -> &'static str {
        SERVER_PROVIDER
    }

    fn describe(&self) -> Description {
        Description {
            label: "Your servers",
            about: "A server of your own, split into a separate machine for each project. Add one under Settings › Machines.",
            keys_url: None,
            credentials: &[
                Credential {
                    name: rent::ADVIN_KEY,
                    label: "Advin Servers key",
                    hint: "Only to rent servers from here. A team key that may view servers and manage scripts, purchases and billing, for a team billed by the hour.",
                    optional: true,
                    check: None,
                },
                Credential {
                    name: rent::DIGITALOCEAN_KEY,
                    label: "DigitalOcean key",
                    hint: "Only to rent servers from here. Needs to read and write Droplets, tags and SSH keys, and to read regions and sizes.",
                    optional: true,
                    check: None,
                },
                Credential {
                    name: rent::HETZNER_KEY,
                    label: "Hetzner key",
                    hint: "Only to rent servers from here. A read and write token of a Hetzner Cloud project.",
                    optional: true,
                    check: None,
                },
            ],
            kinds: self.kinds.read().unwrap().clone(),
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        true
    }

    fn ready(&self) -> bool {
        !self.kinds.read().unwrap().is_empty()
    }

    async fn verify(&self, hub: &Hub, name: &str, value: &str) -> Result<()> {
        match rent::Host::ALL.into_iter().find(|h| h.key() == name) {
            Some(host) => host.verify(hub, value).await,
            None => Ok(()),
        }
    }

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let Ok(server) = req.kind.parse::<ServerId>() else {
            bail!("add a server under Settings › Machines, then pick it on the project's page");
        };
        let make = ServerWork::Make {
            machine: req.machine,
            hostname: hostname(&req.name),
            base: base_system(),
        };
        hub.server_work(server, make, MAKING_FOR).await?;
        tell_stage(hub, req.machine, "Starting the machine…").await;
        self.start(hub, server, req).await
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn sleep_keeps_machine(&self) -> bool {
        true
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        let (server, machine) = parts(provider_ref)?;
        hub.server_work(server, ServerWork::Pause { machine }, ANSWER_IN)
            .await?;
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        let (server, _) = parts(sleep_ref)?;
        match self.start(hub, server, req).await {
            Err(e) if e.to_string() == MACHINE_UNKNOWN => {
                Err(super::MachineGone("its server no longer has this machine".into()).into())
            }
            started => started,
        }
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn find(&self, hub: &Hub, m: &Machine) -> Result<Option<String>> {
        let Some(server) = m.kind.as_deref().and_then(|k| k.parse().ok()) else {
            return Ok(None);
        };
        let made = reference(server, m.id);
        Ok(match self.status(hub, &made).await? {
            ProviderStatus::Gone => None,
            ProviderStatus::Running | ProviderStatus::Stopped => Some(made),
        })
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        let (server, machine) = parts(provider_ref)?;
        if !hub.has_server(server).await? {
            return Ok(());
        }
        hub.server_work(server, ServerWork::Delete { machine }, ANSWER_IN)
            .await
            .map(drop)
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        let (server, machine) = parts(provider_ref)?;
        if !hub.has_server(server).await? {
            return Ok(ProviderStatus::Gone);
        }
        match hub
            .server_work(server, ServerWork::State { machine }, ANSWER_IN)
            .await
        {
            Ok(s) if s == "RUNNING" => Ok(ProviderStatus::Running),
            Ok(_) => Ok(ProviderStatus::Stopped),
            Err(e) if e.to_string() == MACHINE_UNKNOWN => Ok(ProviderStatus::Gone),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostname_is_always_one_the_server_takes() {
        assert_eq!(hostname("corra-my_app (2)"), "corra-my-app--2");
        assert_eq!(hostname("прог"), "corra");
        assert_eq!(hostname(&"a".repeat(90)).len(), 60);
    }
}
