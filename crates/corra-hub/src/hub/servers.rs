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

use super::rentals::Wanted;
use super::{Hub, Outbound, hash_token, new_token};
use crate::lifecycle::Tell;
use crate::providers::http::trying;
use crate::rent::{Host, Order, Returned, refused};

const CODE_FOR: Duration = Duration::from_secs(1800);
const JOINS_IN_MS: i64 = 15 * 60 * 1000;
const NAME_MAX: usize = 60;
const PREPARES_IN: Duration = Duration::from_secs(1200);
const STATE_IN: Duration = Duration::from_secs(60);
const LEAVES_IN: Duration = Duration::from_secs(300);
const FIRST_BOOT: &str = "#!/bin/sh
export HOME=/root DEBIAN_FRONTEND=noninteractive
command -v curl >/dev/null || {
  apt-get -o DPkg::Lock::Timeout=300 update -q
  apt-get -o DPkg::Lock::Timeout=300 install -yq --no-install-recommends curl ca-certificates
}
";
const LATE_FOR_MS: i64 = 3 * 86_400_000;
const UNSEEN_FOR_MS: i64 = 10 * 60_000;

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
    pub(super) renting: tokio::sync::Mutex<()>,
    pub(super) looked: Mutex<HashMap<ServerId, Instant>>,
}

#[derive(Clone)]
pub(super) struct Row {
    pub(super) server: Server,
    pub(super) rental: Option<String>,
    pub(super) leaving_at: Option<i64>,
    ordered_as: Option<String>,
    delivered: bool,
}

pub(super) struct Choice {
    pub(super) host: Host,
    pub(super) region: ServerRegion,
    pub(super) plan: ServerPlan,
}

const ROW: &str = "SELECT s.id, s.name, s.joined, s.created_at, s.facts, s.rented, s.rental, s.leaving_at, s.leaving_why, a.thread, a.ends_at, s.ordered_as, s.delivered
      FROM servers s LEFT JOIN agent_rentals a ON a.server = s.id";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let read = |text: Option<String>| text.and_then(|t| serde_json::from_str(&t).ok());
    let leaving_at: Option<i64> = r.get(7)?;
    let by_agent = match r.get::<_, Option<i64>>(10)? {
        Some(ends_at) => Some(AgentRental {
            thread: r.get::<_, Option<String>>(9)?.map(uuid),
            ends_at,
        }),
        None => None,
    };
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
            by_agent,
            leaving: leaving_at.is_some(),
            problem: r.get(8)?,
        },
        rental: r.get(6)?,
        leaving_at,
        ordered_as: r.get(11)?,
        delivered: r.get(12)?,
    })
}

pub(super) fn named(name: &str) -> Result<String> {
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
    pub(super) async fn server_rows(&self) -> Result<Vec<Row>> {
        self.db
            .read(|c| {
                c.prepare(&format!("{ROW} ORDER BY s.created_at, s.id"))?
                    .query_map([], row)?
                    .readable("the servers")
            })
            .await
    }

    pub(super) async fn server_row(&self, id: ServerId) -> Result<Option<Row>> {
        self.db
            .read(move |c| {
                c.query_row(&format!("{ROW} WHERE s.id = ?1"), [id.to_string()], row)
                    .optional()
            })
            .await
    }

    pub async fn has_server(&self, id: ServerId) -> Result<bool> {
        Ok(self
            .server_row(id)
            .await?
            .is_some_and(|r| r.leaving_at.is_none()))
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
                let late = !server.joined
                    && !server.leaving
                    && server.by_agent.is_none()
                    && now - server.created_at > JOINS_IN_MS;
                let problem = server.problem.clone().or_else(|| {
                    late.then(|| {
                        "It hasn't connected since it was rented. Remove it, which also ends its bill, and rent another."
                            .into()
                    })
                });
                Server {
                    connected: connected && !server.leaving,
                    problem,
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

    pub async fn server_code_works(&self, code: &str) -> bool {
        let known = {
            let mut codes = self.server_links.codes.lock().unwrap();
            codes.retain(|_, c| c.made.elapsed() < CODE_FOR);
            codes.contains_key(code)
        };
        known
            || self
                .rented_with(code)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!("couldn't look up a rented server's code: {e:#}");
                    None
                })
                .is_some()
    }

    async fn rented_with(&self, code: &str) -> Result<Option<ServerId>> {
        let hash = hash_token(code.trim());
        let since = now_ms() - CODE_FOR.as_millis() as i64;
        let found: Option<String> = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT id FROM servers WHERE code_hash = ?1 AND joined = 0 AND leaving_at IS NULL AND created_at > ?2",
                    params![hash, since],
                    |r| r.get(0),
                )
                .optional()
            })
            .await?;
        found.map(|id| Ok(id.parse()?)).transpose()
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
        let server = match taken {
            Some(code) => code.server,
            None => match self.rented_with(code).await? {
                Some(id) => Some(id),
                None => return Ok(None),
            },
        };
        let token = new_token("cs");
        let hash = hash_token(&token);
        let joined = match server {
            Some(id) => {
                self.db
                    .write(move |c| {
                        c.execute(
                            "UPDATE servers SET token_hash = ?2, joined = 1, code_hash = NULL WHERE id = ?1 AND leaving_at IS NULL",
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

    pub(super) async fn machines_on(&self, server: ServerId) -> Result<Vec<Machine>> {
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
        let plan = offers
            .plans
            .into_iter()
            .find(|p| p.id == plan && p.regions.contains(&region))
            .ok_or_else(|| anyhow!("{} doesn't offer that size there now", host.label()))?;
        let region = offers
            .regions
            .into_iter()
            .find(|r| r.id == region)
            .unwrap_or_else(|| ServerRegion {
                name: region.clone(),
                id: region,
            });
        let choice = Choice { host, region, plan };
        let id = self.order_server(&choice, &name, None).await?;
        if let Some(hub) = self.me() {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(JOINS_IN_MS as u64 + 1000)).await;
                hub.refresh_servers().await;
            });
        }
        self.servers()
            .await
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow!("{name} was removed while it was being rented"))
    }

    pub(super) async fn order_server(
        &self,
        choice: &Choice,
        name: &str,
        wanted: Option<&Wanted>,
    ) -> Result<ServerId> {
        let Choice { host, region, plan } = choice;
        let rented = Rented {
            from: host.id().into(),
            label: host.label().into(),
            region: region.name.clone(),
            plan: plan.name.clone(),
            monthly: plan.monthly,
            hourly: plan.hourly,
            currency: plan.currency.clone(),
        };
        let id = new_id();
        let hub = self.providers.hub_url.trim_end_matches('/');
        let code = self.server_code(Some(id));
        let order = Order {
            name: rental_name(name),
            region: region.id.clone(),
            plan: plan.id.clone(),
            boot: format!(
                "{}curl -fsSL --retry 10 --retry-all-errors {hub}/server/{code} | sh\n",
                FIRST_BOOT
            ),
        };
        let (at, shown, text) = (now_ms(), name.to_string(), serde_json::to_string(&rented)?);
        let (wanted, ordered_as, code) = (wanted.cloned(), order.name.clone(), hash_token(&code));
        self.db
            .write(move |c| -> Result<()> {
                c.execute(
                    "INSERT INTO servers (id, name, joined, created_at, rented, ordered_as, code_hash) VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                    params![id.to_string(), shown, at, text, ordered_as, code],
                )?;
                if let Some(w) = wanted {
                    w.keep(c, id, at)?;
                }
                Ok(())
            })
            .await?;
        let rental = match host.rent(self, &order).await {
            Ok(rental) => rental,
            Err(e) if refused(&e) => {
                self.forget_server(id).await?;
                return Err(e);
            }
            Err(e) => {
                tracing::warn!(server = %id, "{} may have made a server, so Corra looks for it: {e:#}", host.label());
                self.let_go_unseen(id).await?;
                return Err(e.context(format!(
                    "it isn't clear whether {} made the server; Corra looks for it and deletes it",
                    host.label()
                )));
            }
        };
        tracing::info!(server = %id, %rental, "rented a server from {}", host.label());
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET rental = ?2 WHERE id = ?1",
                    params![id.to_string(), rental],
                )
            })
            .await?;
        self.refresh_servers().await;
        Ok(id)
    }

    async fn let_go_unseen(&self, id: ServerId) -> Result<()> {
        let now = now_ms();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET leaving_at = ?2 WHERE id = ?1 AND leaving_at IS NULL",
                    params![id.to_string(), now],
                )
            })
            .await?;
        self.refresh_servers().await;
        Ok(())
    }

    pub(super) async fn find_rental(&self, row: &Row) -> Result<Option<String>> {
        let (Some(r), Some(name)) = (&row.server.rented, &row.ordered_as) else {
            return Ok(None);
        };
        let Some(rental) = Host::parse(&r.from)?.find(self, name).await? else {
            return Ok(None);
        };
        let (id, found) = (row.server.id, rental.clone());
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET rental = ?2 WHERE id = ?1",
                    params![id.to_string(), found],
                )
            })
            .await?;
        Ok(Some(rental))
    }

    async fn forget_server(&self, id: ServerId) -> Result<()> {
        self.db
            .write(move |c| c.execute("DELETE FROM servers WHERE id = ?1", [id.to_string()]))
            .await?;
        self.server_links.links.lock().unwrap().remove(&id);
        self.server_links.looked.lock().unwrap().remove(&id);
        self.drop_asked(id);
        Ok(())
    }

    pub async fn remove_server(self: &Arc<Self>, id: ServerId, forget: bool) -> Result<()> {
        let Some(row) = self.server_row(id).await? else {
            bail!("no such server");
        };
        if row.leaving_at.is_some() {
            if !forget {
                return self.give_server_back(id).await;
            }
            self.forget_server(id).await?;
            self.refresh_servers().await;
            return Ok(());
        }
        for m in &self.machines_on(id).await? {
            if self.agent_works_on(m.id).await {
                bail!("an agent is working on {}; stop it first", row.server.name);
            }
        }
        match &row.server.rented {
            Some(_) => self.let_server_go(id, Tell::Nobody).await,
            None => {
                let connected = self.server_links.links.lock().unwrap().contains_key(&id);
                if connected {
                    self.server_work(id, ServerWork::Leave, LEAVES_IN).await?;
                }
                let machines = self.machines_on(id).await?;
                self.forget_server(id).await?;
                self.retire_all(machines, Tell::Nobody).await;
                self.refresh_servers().await;
                Ok(())
            }
        }
    }

    async fn retire_all(self: &Arc<Self>, machines: Vec<Machine>, tell: Tell<'_>) {
        for m in machines {
            if let Err(e) = crate::lifecycle::retire(self, m.id, tell).await {
                tracing::warn!(machine = %m.name, "couldn't mark a removed server's machine as gone: {e:#}");
            }
        }
    }

    pub(super) async fn let_server_go(
        self: &Arc<Self>,
        id: ServerId,
        tell: Tell<'_>,
    ) -> Result<()> {
        let machines = self.machines_on(id).await?;
        let now = now_ms();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET leaving_at = ?2, leaving_why = NULL WHERE id = ?1 AND leaving_at IS NULL",
                    params![id.to_string(), now],
                )
            })
            .await?;
        self.retire_all(machines, tell).await;
        self.refresh_servers().await;
        self.give_server_back(id).await
    }

    pub(super) async fn check_rented(&self, name: &str, value: &str) -> Result<()> {
        let Some(host) = Host::ALL.into_iter().find(|h| h.key() == name) else {
            return Ok(());
        };
        let gone = async |rental: &str| matches!(host.has(self, rental).await, Ok(false));
        let mut lost = vec![];
        for row in self.server_rows().await? {
            let theirs = row
                .server
                .rented
                .as_ref()
                .is_some_and(|r| r.from == host.id());
            let Some(rental) = row.rental.as_deref().filter(|_| theirs) else {
                continue;
            };
            if trying(name, Some(value.trim()), gone(rental)).await && !gone(rental).await {
                lost.push(row.server.name);
            }
        }
        if lost.is_empty() {
            return Ok(());
        }
        bail!(
            "That's another {} account: it doesn't have {}, which Corra rented with another key. Delete {} in Corra with that key first, or it keeps costing money.",
            host.label(),
            lost.join(", "),
            if lost.len() == 1 { "it" } else { "them" },
        )
    }

    pub(super) async fn give_server_back(&self, id: ServerId) -> Result<()> {
        let Some(row) = self.server_row(id).await? else {
            return Ok(());
        };
        let (Some(r), Some(since)) = (&row.server.rented, row.leaving_at) else {
            return Ok(());
        };
        self.server_links
            .looked
            .lock()
            .unwrap()
            .insert(id, Instant::now());
        let answer = match &row.rental {
            Some(rental) => Host::parse(&r.from)?.give_back(self, rental).await,
            None => match self.find_rental(&row).await {
                Ok(Some(rental)) => Host::parse(&r.from)?.give_back(self, &rental).await,
                Ok(None) if row.ordered_as.is_none() => {
                    let unknown = format!(
                        "Corra doesn't know which {} server this is, so it can't delete it. Delete it in {}'s own console, then forget it here.",
                        r.label, r.label
                    );
                    return self.note_leaving(id, unknown, false).await;
                }
                Ok(None) if now_ms() - since > UNSEEN_FOR_MS => Ok(Returned::Gone),
                Ok(None) => Ok(Returned::NotYet(format!(
                    "{} doesn't show it, so it may never have been made",
                    r.label
                ))),
                Err(e) => Err(e),
            },
        };
        let seen = row.server.joined || row.delivered;
        let there = matches!(answer, Ok(Returned::StillThere(_)));
        let answer = match answer {
            Ok(Returned::NotYet(_)) if seen => Ok(Returned::Gone),
            other => other,
        };
        let why = match answer {
            Ok(Returned::Gone) => {
                tracing::info!(server = %id, "{} deleted a server", r.label);
                self.forget_server(id).await?;
                self.refresh_servers().await;
                return Ok(());
            }
            Ok(Returned::NotYet(_)) if now_ms() - since > LATE_FOR_MS => {
                tracing::warn!(server = %id, "{} never delivered a server, so Corra stops looking for it", r.label);
                self.forget_server(id).await?;
                self.refresh_servers().await;
                return Ok(());
            }
            Ok(Returned::NotYet(why)) => {
                format!("{why}. Corra deletes it as soon as it can.")
            }
            Ok(Returned::StillThere(why)) => {
                format!("{why}. Corra keeps asking until it's gone.")
            }
            Err(e) => format!(
                "Corra couldn't delete it at {} and keeps trying: {e:#}",
                r.label
            ),
        };
        self.note_leaving(id, why, there).await
    }

    async fn note_leaving(&self, id: ServerId, why: String, there: bool) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE servers SET leaving_why = ?2, delivered = delivered OR ?3 WHERE id = ?1",
                    params![id.to_string(), why, there],
                )
            })
            .await?;
        self.refresh_servers().await;
        Ok(())
    }

    pub fn rent_api(&self, host: Host) -> String {
        let (var, usual) = match host {
            Host::Advin => (
                "CORRA_ADVIN_API",
                "https://console.advinservers.com/api/v1/client",
            ),
            Host::Digitalocean => ("CORRA_DIGITALOCEAN_API", "https://api.digitalocean.com/v2"),
            Host::Hetzner => ("CORRA_HETZNER_API", "https://api.hetzner.cloud/v1"),
        };
        std::env::var(var)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| usual.into())
    }
}
