use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use axum::http::HeaderMap;
use corra_core::{Readable, uuid};
use corra_proto::app::HubToApp;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use tokio::sync::{mpsc, oneshot};

use super::{Hub, Outbound, hash_token, new_token};
use crate::rent::{Host, Order};

const CODE_FOR: Duration = Duration::from_secs(1800);
const JOINS_IN_MS: i64 = 15 * 60 * 1000;
const NAME_MAX: usize = 60;
const PREPARES_IN: Duration = Duration::from_secs(1200);
const STATE_IN: Duration = Duration::from_secs(60);
const LEAVES_IN: Duration = Duration::from_secs(300);

struct Code {
    made: Instant,
    server: Option<ServerId>,
}

struct Link {
    conn: u64,
    tx: mpsc::UnboundedSender<HubToServer>,
}

struct Asked {
    server: ServerId,
    answer: oneshot::Sender<Result<String, String>>,
}

#[derive(Default)]
pub struct ServerLinks {
    codes: Mutex<HashMap<String, Code>>,
    links: Mutex<HashMap<ServerId, Link>>,
    asked: Mutex<HashMap<u64, Asked>>,
}

struct Row {
    server: Server,
    rental: Option<String>,
}

const ROW: &str = "SELECT id, name, joined, created_at, facts, rented, rental FROM servers";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let read = |text: Option<String>| text.and_then(|t| serde_json::from_str(&t).ok());
    Ok(Row {
        server: Server {
            id: uuid(r.get(0)?),
            name: r.get(1)?,
            connected: false,
            joined: r.get(2)?,
            created_at: r.get(3)?,
            facts: read(r.get(4)?),
            rented: r
                .get::<_, Option<String>>(5)?
                .and_then(|t| serde_json::from_str(&t).ok()),
            problem: None,
        },
        rental: r.get(6)?,
    })
}

fn named(name: &str) -> Result<String> {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        bail!("give the server a name");
    }
    Ok(clean.chars().take(NAME_MAX).collect())
}

fn rental_name(name: &str) -> String {
    let clean: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let id = new_id().simple().to_string();
    let clean = clean.trim_matches('-');
    let clean = if clean.is_empty() { "server" } else { clean };
    format!(
        "corra-{}-{}",
        clean.chars().take(30).collect::<String>(),
        &id[26..]
    )
}

impl Hub {
    async fn server_rows(&self) -> Result<Vec<Row>> {
        self.db
            .read(|c| {
                c.prepare(&format!("{ROW} ORDER BY created_at, id"))?
                    .query_map([], row)?
                    .readable("the servers")
            })
            .await
    }

    async fn server_row(&self, id: ServerId) -> Result<Option<Row>> {
        self.db
            .read(move |c| {
                c.query_row(&format!("{ROW} WHERE id = ?1"), [id.to_string()], row)
                    .optional()
            })
            .await
    }

    pub async fn has_server(&self, id: ServerId) -> Result<bool> {
        Ok(self.server_row(id).await?.is_some())
    }

    pub async fn servers(&self) -> Vec<Server> {
        let rows = self.server_rows().await.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the servers: {e:#}");
            vec![]
        });
        let now = now_ms();
        rows.into_iter()
            .map(|Row { server, .. }| {
                let connected = self.server_links.links.lock().unwrap().contains_key(&server.id);
                let late = !server.joined && now - server.created_at > JOINS_IN_MS;
                Server {
                    connected,
                    problem: late.then(|| {
                        "It hasn't connected since it was rented. Remove it, which also ends its bill, and rent another."
                            .into()
                    }),
                    ..server
                }
            })
            .collect()
    }

    pub(crate) async fn refresh_servers(&self) {
        let servers = self.servers().await;
        self.providers.offer_servers(&servers);
        self.publish(Outbound::All(HubToApp::Servers { servers }));
    }

    fn server_code(&self, server: Option<ServerId>) -> String {
        use rand::RngExt;
        const ALPHA: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789";
        let mut rng = rand::rng();
        let code: String = (0..24)
            .map(|_| ALPHA[rng.random_range(0..ALPHA.len())] as char)
            .collect();
        let mut codes = self.server_links.codes.lock().unwrap();
        codes.retain(|_, c| c.made.elapsed() < CODE_FOR);
        codes.insert(
            code.clone(),
            Code {
                made: Instant::now(),
                server,
            },
        );
        code
    }

    pub fn server_code_works(&self, code: &str) -> bool {
        let mut codes = self.server_links.codes.lock().unwrap();
        codes.retain(|_, c| c.made.elapsed() < CODE_FOR);
        codes.contains_key(code)
    }

    pub fn server_line(&self) -> ServerLine {
        let code = self.server_code(None);
        let hub = self.providers.hub_url.trim_end_matches('/');
        ServerLine {
            line: format!("curl -fsSL {hub}/server/{code} | sudo sh"),
            expires_in: CODE_FOR.as_secs(),
        }
    }

    pub async fn server_joins(&self, code: &str, name: Option<&str>) -> Result<Option<String>> {
        let taken = {
            let mut codes = self.server_links.codes.lock().unwrap();
            codes.retain(|_, c| c.made.elapsed() < CODE_FOR);
            codes.remove(code.trim())
        };
        let Some(code) = taken else {
            return Ok(None);
        };
        let token = new_token("cs");
        let hash = hash_token(&token);
        let joined = match code.server {
            Some(id) => {
                self.db
                    .write(move |c| {
                        c.execute(
                            "UPDATE servers SET token_hash = ?2, joined = 1 WHERE id = ?1",
                            params![id.to_string(), hash],
                        )
                    })
                    .await?
            }
            None => {
                let name = named(name.unwrap_or("server")).unwrap_or_else(|_| "server".into());
                self.db
                    .write(move |c| {
                        c.execute(
                            "INSERT INTO servers (id, name, token_hash, joined, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
                            params![new_id().to_string(), name, hash, now_ms()],
                        )
                    })
                    .await?
            }
        };
        self.refresh_servers().await;
        Ok((joined > 0).then_some(token))
    }

    pub async fn auth_server(&self, headers: &HeaderMap) -> Option<ServerId> {
        let token = headers
            .get("authorization")?
            .to_str()
            .ok()?
            .strip_prefix("Bearer cs_")?;
        let hash = hash_token(&format!("cs_{token}"));
        let found: Result<Option<String>> = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT id FROM servers WHERE token_hash = ?1",
                    [hash],
                    |r| r.get(0),
                )
                .optional()
            })
            .await;
        found.ok().flatten()?.parse().ok()
    }

    pub(crate) async fn server_connected(
        &self,
        server: ServerId,
        facts: ServerFacts,
    ) -> (u64, mpsc::UnboundedReceiver<HubToServer>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = self.next_id();
        self.server_links
            .links
            .lock()
            .unwrap()
            .insert(server, Link { conn, tx });
        self.drop_asked(server);
        self.server_facts(server, facts).await;
        (conn, rx)
    }

    pub(crate) async fn server_facts(&self, server: ServerId, facts: ServerFacts) {
        let text = serde_json::to_string(&facts).unwrap_or_default();
        let saved = self
            .db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET facts = ?2 WHERE id = ?1",
                    params![server.to_string(), text],
                )
            })
            .await;
        if let Err(e) = saved {
            tracing::warn!(%server, "couldn't save what the server said about itself: {e:#}");
        }
        self.refresh_servers().await;
    }

    fn drop_asked(&self, server: ServerId) {
        let mut asked = self.server_links.asked.lock().unwrap();
        let lost: Vec<u64> = asked
            .iter()
            .filter(|(_, a)| a.server == server)
            .map(|(id, _)| *id)
            .collect();
        for id in lost {
            if let Some(a) = asked.remove(&id)
                && a.answer
                    .send(Err(
                        "the server's connection was lost before it was done".into()
                    ))
                    .is_err()
            {
                tracing::debug!(%server, "nobody waited for the server's answer any more");
            }
        }
    }

    pub(crate) async fn server_left(&self, server: ServerId, conn: u64) {
        {
            let mut links = self.server_links.links.lock().unwrap();
            if links.get(&server).is_none_or(|l| l.conn != conn) {
                return;
            }
            links.remove(&server);
        }
        self.drop_asked(server);
        self.refresh_servers().await;
    }

    pub(crate) fn server_link_is(&self, server: ServerId, conn: u64) -> bool {
        self.server_links
            .links
            .lock()
            .unwrap()
            .get(&server)
            .is_some_and(|l| l.conn == conn)
    }

    pub(crate) fn server_answers(&self, server: ServerId, id: u64, answer: Result<String, String>) {
        let mut asked = self.server_links.asked.lock().unwrap();
        if asked.get(&id).is_none_or(|a| a.server != server) {
            return;
        }
        if let Some(a) = asked.remove(&id)
            && a.answer.send(answer).is_err()
        {
            tracing::debug!(%server, "nobody waited for the server's answer any more");
        }
    }

    pub async fn server_work(
        &self,
        server: ServerId,
        work: ServerWork,
        within: Duration,
    ) -> Result<String> {
        let id = self.next_id();
        let (answer, answered) = oneshot::channel();
        let link = {
            let links = self.server_links.links.lock().unwrap();
            links.get(&server).map(|l| l.tx.clone())
        };
        let Some(link) = link else {
            match self.server_row(server).await? {
                Some(row) => bail!(
                    "{} isn't connected; check that it's running",
                    row.server.name
                ),
                None => bail!(
                    "this project's server was removed from Corra; pick where it runs on the project's page"
                ),
            }
        };
        self.server_links
            .asked
            .lock()
            .unwrap()
            .insert(id, Asked { server, answer });
        let sent = link.send(HubToServer::Work { id, work });
        if sent.is_err() {
            self.server_links.asked.lock().unwrap().remove(&id);
            bail!("the server's connection was just lost");
        }
        match tokio::time::timeout(within, answered).await {
            Ok(Ok(Ok(out))) => Ok(out),
            Ok(Ok(Err(why))) => Err(anyhow!(why)),
            Ok(Err(_)) => bail!("the server's connection was lost before it was done"),
            Err(_) => {
                self.server_links.asked.lock().unwrap().remove(&id);
                bail!(
                    "the server didn't finish within {} seconds",
                    within.as_secs()
                )
            }
        }
    }

    async fn machines_on(&self, server: ServerId) -> Result<Vec<Machine>> {
        let (kind, mine) = (server.to_string(), format!("{server}/"));
        let mut out = vec![];
        for m in self.db.machines().await? {
            if m.provider != SERVER_PROVIDER || m.status == MachineStatus::Destroyed {
                continue;
            }
            let placed = self.db.machine_provider_ref(m.id).await?;
            if m.kind.as_deref() == Some(&kind) || placed.is_some_and(|r| r.starts_with(&mine)) {
                out.push(m);
            }
        }
        Ok(out)
    }

    pub(crate) async fn find_stopped_machines(self: &Arc<Self>, server: ServerId) {
        let machines = self.machines_on(server).await.unwrap_or_else(|e| {
            tracing::warn!(%server, "couldn't read a server's machines: {e:#}");
            vec![]
        });
        for m in machines {
            let up = matches!(m.status, MachineStatus::Connected | MachineStatus::Offline);
            if !up || self.runner_connected(m.id) {
                continue;
            }
            let state = ServerWork::State { machine: m.id };
            match self.server_work(server, state, STATE_IN).await {
                Ok(state) if state == "STOPPED" => {
                    crate::lifecycle::lost(self, &m).await;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(machine = %m.name, "couldn't ask a server about a machine: {e:#}");
                }
            }
        }
    }

    pub(crate) async fn prepare_server(&self, server: ServerId) {
        let base = crate::providers::server::base_system();
        let work = ServerWork::Prepare { base };
        if let Err(e) = self.server_work(server, work, PREPARES_IN).await {
            tracing::warn!(%server, "couldn't prepare a server ahead of its first machine: {e:#}");
        }
    }

    pub async fn rename_server(&self, server: ServerId, name: &str) -> Result<()> {
        let name = named(name)?;
        let changed = self
            .db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET name = ?2 WHERE id = ?1",
                    params![server.to_string(), name],
                )
            })
            .await?;
        if changed == 0 {
            bail!("no such server");
        }
        self.refresh_servers().await;
        Ok(())
    }

    pub async fn server_offers(&self, from: &str) -> Result<ServerOffers> {
        Host::parse(from)?.offers(self).await
    }

    pub async fn rent_server(
        &self,
        from: &str,
        region: String,
        plan: String,
        name: &str,
    ) -> Result<Server> {
        let host = Host::parse(from)?;
        let name = named(name)?;
        let offers = host.offers(self).await?;
        let offer = offers
            .plans
            .iter()
            .find(|p| p.id == plan && p.regions.contains(&region))
            .ok_or_else(|| anyhow!("{} doesn't offer {plan} there now", host.label()))?;
        let rented = Rented {
            from: host.id().into(),
            label: host.label().into(),
            region: offers
                .regions
                .iter()
                .find(|r| r.id == region)
                .map_or(region.clone(), |r| r.name.clone()),
            plan: plan.clone(),
            monthly: offer.monthly,
            currency: offer.currency.clone(),
        };
        let id = new_id();
        let (at, shown, text) = (now_ms(), name.clone(), serde_json::to_string(&rented)?);
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT INTO servers (id, name, joined, created_at, rented) VALUES (?1, ?2, 0, ?3, ?4)",
                    params![id.to_string(), shown, at, text],
                )
            })
            .await?;
        let hub = self.providers.hub_url.trim_end_matches('/');
        let code = self.server_code(Some(id));
        let order = Order {
            name: rental_name(&name),
            region,
            plan,
            boot: format!(
                "#!/bin/sh\ncurl -fsSL --retry 10 --retry-all-errors {hub}/server/{code} | sh\n"
            ),
        };
        let rental = match host.rent(self, &order).await {
            Ok(rental) => rental,
            Err(e) => {
                self.forget_server(id).await?;
                return Err(e);
            }
        };
        tracing::info!(server = %id, %rental, "rented a server from {}", host.label());
        if let Some(hub) = self.me() {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(JOINS_IN_MS as u64 + 1000)).await;
                hub.refresh_servers().await;
            });
        }
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET rental = ?2 WHERE id = ?1",
                    params![id.to_string(), rental],
                )
            })
            .await?;
        self.refresh_servers().await;
        Ok(Server {
            id,
            name,
            connected: false,
            joined: false,
            created_at: at,
            facts: None,
            rented: Some(rented),
            problem: None,
        })
    }

    async fn forget_server(&self, id: ServerId) -> Result<()> {
        self.db
            .write(move |c| c.execute("DELETE FROM servers WHERE id = ?1", [id.to_string()]))
            .await?;
        self.server_links.links.lock().unwrap().remove(&id);
        self.drop_asked(id);
        Ok(())
    }

    pub async fn remove_server(self: &Arc<Self>, id: ServerId) -> Result<()> {
        let Some(Row { server, rental }) = self.server_row(id).await? else {
            bail!("no such server");
        };
        let machines = self.machines_on(id).await?;
        for m in &machines {
            if self.agent_works_on(m.id).await {
                bail!("an agent is working on {}; stop it first", server.name);
            }
        }
        match (&server.rented, rental) {
            (Some(r), Some(rental)) => Host::parse(&r.from)?.give_back(self, &rental).await?,
            (Some(r), None) => bail!(
                "Corra doesn't know which {} server this is. Delete it in {}'s own console first.",
                r.label,
                r.label
            ),
            (None, _) => {
                let connected = self.server_links.links.lock().unwrap().contains_key(&id);
                if connected {
                    self.server_work(id, ServerWork::Leave, LEAVES_IN).await?;
                }
            }
        }
        self.forget_server(id).await?;
        for m in machines {
            if let Err(e) = crate::lifecycle::delete_machine(self, m.id).await {
                tracing::warn!(machine = %m.name, "couldn't mark a removed server's machine as gone: {e:#}");
            }
        }
        self.refresh_servers().await;
        Ok(())
    }

    pub fn rent_api(&self, host: Host) -> String {
        let (var, usual) = match host {
            Host::Digitalocean => ("CORRA_DIGITALOCEAN_API", "https://api.digitalocean.com/v2"),
            Host::Hetzner => ("CORRA_HETZNER_API", "https://api.hetzner.cloud/v1"),
        };
        std::env::var(var)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| usual.into())
    }
}
