use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_core::{Readable, uuid};
use corra_proto::*;
use futures_util::future::join_all;
use rusqlite::{Connection, OptionalExtension, params};

use super::Hub;
use super::servers::{Choice, named};
use crate::manage::when;
use crate::rent::Host;

pub const MOST_HOURS: u32 = 14 * 24;
const HOUR_MS: i64 = 3_600_000;
const JOINS_WITHIN_MS: i64 = 8 * 60_000;
const QUIET_FOR_MS: i64 = HOUR_MS;
const SOON_MS: i64 = 10 * 60_000;
const ORDERED_WITHIN_MS: i64 = 2 * 60_000;
const LOOK_AGAIN: Duration = Duration::from_secs(600);
const HOURS_A_MONTH: f64 = 672.0;
const TELL_IN_MS: i64 = 10_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Needs {
    pub cpus: u32,
    pub memory_gb: f64,
    pub disk_gb: u32,
}

#[derive(Debug, Clone)]
pub struct Wanted {
    pub needs: Needs,
    pub project: ProjectId,
    pub thread: Option<ThreadId>,
    pub ends_at: i64,
    pub tried: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Ordered,
    Ready,
    Ending,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Ordered => "ordered",
            Stage::Ready => "ready",
            Stage::Ending => "ending",
        }
    }

    fn parse(s: &str) -> Stage {
        match s {
            "ready" => Stage::Ready,
            "ending" => Stage::Ending,
            _ => Stage::Ordered,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rental {
    pub server: ServerId,
    pub wanted: Wanted,
    pub ordered_at: i64,
    pub stage: Stage,
    quiet_since: Option<i64>,
}

impl Wanted {
    pub(super) fn keep(&self, c: &Connection, server: ServerId, at: i64) -> Result<()> {
        c.execute(
            "INSERT INTO agent_rentals (server, project, thread, cpus, memory_gb, disk_gb, tried, ordered_at, ends_at, stage)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'ordered')",
            params![
                server.to_string(),
                self.project.to_string(),
                self.thread.map(|t| t.to_string()),
                self.needs.cpus,
                self.needs.memory_gb,
                self.needs.disk_gb,
                serde_json::to_string(&self.tried)?,
                at,
                self.ends_at,
            ],
        )?;
        Ok(())
    }
}

pub fn cost(hourly: f64, monthly: f64, hours: f64) -> f64 {
    let hours = hours.ceil().max(1.0);
    (hourly * hours).min(monthly * (hours / HOURS_A_MONTH).ceil())
}

fn hours_until(ends_at: i64, now: i64) -> f64 {
    (ends_at - now).max(0) as f64 / HOUR_MS as f64
}

fn money(amount: f64, currency: &str) -> String {
    match currency {
        "USD" => format!("${amount:.2}"),
        "EUR" => format!("€{amount:.2}"),
        other => format!("{amount:.2} {other}"),
    }
}

pub fn price(r: &Rented) -> String {
    let small = r.hourly < 0.1 && matches!(r.currency.as_str(), "USD" | "EUR");
    let hourly = match (small, r.currency.as_str()) {
        (true, "EUR") => format!("€{:.3}", r.hourly),
        (true, _) => format!("${:.3}", r.hourly),
        (false, currency) => money(r.hourly, currency),
    };
    format!("{hourly} an hour")
}

pub fn most(r: &Rented, from: i64, until: i64) -> String {
    let hours = hours_until(until, from);
    money(cost(r.hourly, r.monthly, hours), &r.currency)
}

fn cheapest(offers: Vec<(Host, ServerOffers)>, needs: &Needs, hours: f64) -> Option<(f64, Choice)> {
    offers
        .into_iter()
        .flat_map(|(host, o)| {
            let regions = o.regions;
            o.plans.into_iter().filter_map(move |plan| {
                let region = regions
                    .iter()
                    .find(|r| plan.regions.contains(&r.id))?
                    .clone();
                Some(Choice { host, region, plan })
            })
        })
        .filter(|c| {
            c.plan.cpus >= needs.cpus
                && c.plan.memory_gb + 0.5 >= needs.memory_gb
                && c.plan.disk_gb >= needs.disk_gb
        })
        .map(|c| (cost(c.plan.hourly, c.plan.monthly, hours), c))
        .min_by(|(a, x), (b, y)| {
            a.total_cmp(b)
                .then(y.plan.cpus.cmp(&x.plan.cpus))
                .then(y.plan.memory_gb.total_cmp(&x.plan.memory_gb))
        })
}

impl Hub {
    pub async fn can_rent(&self) -> bool {
        if self.settings().max_rented_servers == 0 {
            return false;
        }
        let saved = self.secrets().names().await.unwrap_or_default();
        Host::ALL.iter().any(|h| saved.iter().any(|s| s == h.key()))
    }

    pub async fn rentals(&self) -> Result<Vec<Rental>> {
        self.db
            .read(|c| {
                c.prepare(
                    "SELECT a.server, a.project, a.thread, a.cpus, a.memory_gb, a.disk_gb, a.tried, a.ordered_at, a.ends_at, a.stage, a.quiet_since
                       FROM agent_rentals a JOIN servers s ON s.id = a.server
                      WHERE s.leaving_at IS NULL ORDER BY a.ordered_at, a.server",
                )?
                .query_map([], |r| {
                    Ok(Rental {
                        server: uuid(r.get(0)?),
                        wanted: Wanted {
                            project: uuid(r.get(1)?),
                            thread: r.get::<_, Option<String>>(2)?.map(uuid),
                            needs: Needs {
                                cpus: r.get(3)?,
                                memory_gb: r.get(4)?,
                                disk_gb: r.get(5)?,
                            },
                            tried: serde_json::from_str(&r.get::<_, String>(6)?)
                                .unwrap_or_default(),
                            ends_at: r.get(8)?,
                        },
                        ordered_at: r.get(7)?,
                        stage: Stage::parse(&r.get::<_, String>(9)?),
                        quiet_since: r.get(10)?,
                    })
                })?
                .readable("the servers agents rent")
            })
            .await
    }

    async fn choose(&self, w: &Wanted) -> Result<Choice> {
        let saved = self.secrets().names().await?;
        let hosts: Vec<Host> = Host::ALL
            .into_iter()
            .filter(|h| saved.iter().any(|s| s == h.key()) && !w.tried.iter().any(|t| t == h.id()))
            .collect();
        let asked = join_all(hosts.iter().map(|h| async { (*h, h.offers(self).await) })).await;
        let (mut offers, mut problems) = (vec![], vec![]);
        for (host, answer) in asked {
            match answer {
                Ok(o) => offers.push((host, o)),
                Err(e) => problems.push(format!("{}: {e:#}", host.label())),
            }
        }
        let Needs {
            cpus,
            memory_gb,
            disk_gb,
        } = &w.needs;
        let hours = hours_until(w.ends_at, now_ms());
        let Some((costs, choice)) = cheapest(offers, &w.needs, hours) else {
            let why = match problems.as_slice() {
                [] => String::new(),
                all => format!(" ({})", all.join("; ")),
            };
            bail!(
                "nobody Corra can rent from has a server with {cpus} CPUs, {memory_gb} GB of memory and {disk_gb} GB of disk now{why}"
            );
        };
        let most = self.settings().max_rental_cost;
        if costs > f64::from(most) {
            bail!(
                "the cheapest one that fits costs {} for {} hours, over the {most} a rented server may cost; ask for less, or ask the user to raise it in Settings › Machines",
                money(costs, &choice.plan.currency),
                hours.ceil(),
            );
        }
        Ok(choice)
    }

    pub async fn rent_for_agent(&self, w: Wanted, name: &str) -> Result<Server> {
        let name = named(name)?;
        let _one = self.server_links.renting.lock().await;
        let most = self.settings().max_rented_servers;
        if most == 0 {
            bail!("the user turned renting servers off in Settings › Machines");
        }
        if self.rentals().await?.len() >= most as usize {
            bail!(
                "agents already rent {most} servers, the most the user allows at once; end one with servers.change, or ask the user to raise it in Settings › Machines"
            );
        }
        if self
            .servers()
            .await
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&name))
        {
            bail!("a server is already named {name}; give this one another name");
        }
        let id = self.order_cheapest(w, &name).await?;
        self.servers()
            .await
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow!("{name} was removed while it was being rented"))
    }

    async fn order_cheapest(&self, mut w: Wanted, name: &str) -> Result<ServerId> {
        let mut refused = vec![];
        loop {
            let choice = match self.choose(&w).await {
                Ok(c) => c,
                Err(e) if refused.is_empty() => return Err(e),
                Err(e) => bail!("{}; then {e:#}", refused.join("; ")),
            };
            w.tried.push(choice.host.id().into());
            match self.order_server(&choice, name, Some(&w)).await {
                Ok(id) => return Ok(id),
                Err(e) => refused.push(format!("{} refused: {e:#}", choice.host.label())),
            }
        }
    }

    pub async fn change_rental(&self, server: ServerId, hours: u32) -> Result<Server> {
        let s = self
            .servers()
            .await
            .into_iter()
            .find(|s| s.id == server)
            .ok_or_else(|| anyhow!("no such server"))?;
        let (Some(rented), Some(_)) = (&s.rented, &s.by_agent) else {
            bail!("{} isn't a server an agent rented", s.name);
        };
        let now = now_ms();
        let ends_at = now + i64::from(hours) * HOUR_MS;
        let whole = cost(
            rented.hourly,
            rented.monthly,
            hours_until(ends_at, s.created_at),
        );
        let most = self.settings().max_rental_cost;
        if whole > f64::from(most) {
            bail!(
                "that makes {} cost {} in all, over the {most} a rented server may cost; ask for less, or ask the user to raise it in Settings › Machines",
                s.name,
                money(whole, &rented.currency)
            );
        }
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE agent_rentals SET ends_at = ?2, quiet_since = NULL,
                            stage = CASE stage WHEN 'ending' THEN 'ready' ELSE stage END
                      WHERE server = ?1",
                    params![server.to_string(), ends_at],
                )?;
                c.execute(
                    "UPDATE machines SET expires_at = ?3
                      WHERE provider = ?2 AND kind = ?1 AND expires_at IS NOT NULL AND status <> 'destroyed'",
                    params![server.to_string(), SERVER_PROVIDER, ends_at],
                )
            })
            .await?;
        self.refresh_servers().await;
        self.servers()
            .await
            .into_iter()
            .find(|s| s.id == server)
            .ok_or_else(|| anyhow!("no such server"))
    }

    pub async fn end_rental(self: &Arc<Self>, server: ServerId) -> Result<()> {
        self.let_server_go(
            server,
            Some("The rented server this ran on was given back, so the agent stopped."),
        )
        .await
    }

    pub async fn rental_ends(&self, server: ServerId) -> Result<Option<i64>> {
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT a.ends_at FROM agent_rentals a JOIN servers s ON s.id = a.server
                      WHERE a.server = ?1 AND s.leaving_at IS NULL",
                    [server.to_string()],
                    |r| r.get(0),
                )
                .optional()
            })
            .await
    }

    pub async fn threads_on_server(&self, server: ServerId) -> Result<Vec<Thread>> {
        let mut out = vec![];
        for m in self.machines_on(server).await? {
            out.extend(self.db.threads_on_machine(m.id).await?);
        }
        out.retain(Thread::is_open);
        Ok(out)
    }

    pub async fn tend_servers(self: &Arc<Self>) -> Result<()> {
        for row in self.server_rows().await? {
            let server = &row.server;
            let Some(since) = row.leaving_at else {
                let lost = server.rented.is_some()
                    && row.rental.is_none()
                    && now_ms() - server.created_at > ORDERED_WITHIN_MS;
                if lost && let Err(e) = self.find_rental(&row).await {
                    tracing::warn!(server = %server.id, "couldn't look for a server whose order was cut short: {e:#}");
                }
                continue;
            };
            let looked = self
                .server_links
                .looked
                .lock()
                .unwrap()
                .get(&server.id)
                .copied();
            let due =
                now_ms() - since < SOON_MS || looked.is_none_or(|l| l.elapsed() >= LOOK_AGAIN);
            if due && let Err(e) = self.give_server_back(server.id).await {
                tracing::warn!(server = %server.id, "couldn't check on a server being given back: {e:#}");
            }
        }
        for r in self.rentals().await? {
            if let Err(e) = self.tend_rental(&r).await {
                tracing::warn!(server = %r.server, "couldn't look after a rented server: {e:#}");
            }
        }
        Ok(())
    }

    async fn tend_rental(self: &Arc<Self>, r: &Rental) -> Result<()> {
        let now = now_ms();
        let Some(s) = self.servers().await.into_iter().find(|s| s.id == r.server) else {
            return Ok(());
        };
        if now >= r.wanted.ends_at {
            let notice = "The rented server this ran on reached its end and was given back. The thread continues on the project's machine.";
            return self.let_server_go(r.server, Some(notice)).await;
        }
        match r.stage {
            Stage::Ordered if s.connected => self.rental_ready(r, &s).await,
            Stage::Ordered => self.rental_late(r, &s, now).await,
            Stage::Ready | Stage::Ending => {
                if self.threads_on_server(r.server).await?.is_empty() {
                    match r.quiet_since {
                        None => return self.set_quiet(r.server, Some(now)).await,
                        Some(at) if now - at >= QUIET_FOR_MS => {
                            tracing::info!(server = %r.server, "giving back a rented server nothing has used for an hour");
                            return self.let_server_go(r.server, None).await;
                        }
                        Some(_) => {}
                    }
                } else if r.quiet_since.is_some() {
                    self.set_quiet(r.server, None).await?;
                }
                let whole = r.wanted.ends_at - r.ordered_at;
                if r.stage == Stage::Ready && r.wanted.ends_at - now <= HOUR_MS.min(whole / 4) {
                    self.rental_ending(r, &s).await?;
                }
                Ok(())
            }
        }
    }

    async fn set_quiet(&self, server: ServerId, since: Option<i64>) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE agent_rentals SET quiet_since = ?2 WHERE server = ?1",
                    params![server.to_string(), since],
                )
            })
            .await?;
        Ok(())
    }

    async fn set_stage(&self, server: ServerId, stage: Stage) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE agent_rentals SET stage = ?2 WHERE server = ?1",
                    params![server.to_string(), stage.as_str()],
                )
            })
            .await?;
        Ok(())
    }

    async fn tell_renter(&self, r: &Rental, text: &str) {
        let Some(thread) = r.wanted.thread else {
            return;
        };
        let open = self.db.thread(thread).await.ok().flatten();
        if open.is_none_or(|t| !t.is_open()) {
            return;
        }
        let now = now_ms();
        if let Err(e) = crate::reminders::schedule(self, thread, now + TELL_IN_MS, text, now).await
        {
            tracing::warn!(%thread, "couldn't tell a thread about the server it rented: {e:#}");
        }
    }

    async fn rental_ready(&self, r: &Rental, s: &Server) -> Result<()> {
        self.set_stage(r.server, Stage::Ready).await?;
        if let (Some(host), Some(rental)) = (
            s.rented.as_ref().and_then(|x| Host::parse(&x.from).ok()),
            self.server_row(r.server).await?.and_then(|row| row.rental),
        ) && let Err(e) = host.joined(self, &rental).await
        {
            tracing::warn!(server = %r.server, "couldn't tidy up after a server joined: {e:#}");
        }
        let what = s.facts.as_ref().map_or_else(String::new, |f| {
            format!(
                " with {} CPUs, {} GB of memory and {} GB of disk",
                f.cpus,
                (f.memory_mb + 512) / 1024,
                f.disk_mb / 1024
            )
        });
        let at = s.rented.as_ref().map_or_else(String::new, |x| {
            format!(" It's from {} at {}.", x.label, price(x))
        });
        self.tell_renter(
            r,
            &format!(
                "The server {name} is ready{what}.{at} Start threads on it with threads.start: on \"{name}\", workspace fresh. Corra deletes it at {}, or an hour after the last open thread on it is settled.",
                when(r.wanted.ends_at),
                name = s.name,
            ),
        )
        .await;
        self.refresh_servers().await;
        Ok(())
    }

    async fn rental_late(self: &Arc<Self>, r: &Rental, s: &Server, now: i64) -> Result<()> {
        let label = s
            .rented
            .as_ref()
            .map_or("its company", |x| x.label.as_str());
        let host = s.rented.as_ref().and_then(|x| Host::parse(&x.from).ok());
        let rental = self.server_row(r.server).await?.and_then(|row| row.rental);
        let trouble = match (host, &rental) {
            (Some(h), Some(id)) => h.trouble(self, id).await.unwrap_or_else(|e| {
                tracing::warn!(server = %r.server, "couldn't ask {label} how an order is doing: {e:#}");
                None
            }),
            _ => None,
        };
        let why = match trouble {
            Some(t) => format!("{label} couldn't set it up ({t})"),
            None if now - r.ordered_at >= JOINS_WITHIN_MS => {
                format!("the one from {label} didn't start within 8 minutes")
            }
            None => return Ok(()),
        };
        tracing::warn!(server = %r.server, "a rented server didn't work out: {why}");
        let _one = self.server_links.renting.lock().await;
        self.let_server_go(r.server, None).await?;
        match self.order_cheapest(r.wanted.clone(), &s.name).await {
            Ok(id) => {
                tracing::info!(server = %id, "ordered {} again elsewhere", s.name);
                Ok(())
            }
            Err(e) => {
                self.tell_renter(
                    r,
                    &format!(
                        "Corra couldn't rent the server {}: {why}, and {e:#}. Nothing is left running. Carry on without it, or try again with other needs.",
                        s.name
                    ),
                )
                .await;
                Ok(())
            }
        }
    }

    async fn rental_ending(&self, r: &Rental, s: &Server) -> Result<()> {
        self.set_stage(r.server, Stage::Ending).await?;
        let threads = self.threads_on_server(r.server).await?;
        let mut at_risk = vec![];
        for t in &threads {
            if self.unpushed_by(t).await {
                at_risk.push(t);
            }
        }
        let ends = when(r.wanted.ends_at);
        let list = match at_risk.as_slice() {
            [] => "Nothing on it is left to push.".to_string(),
            some => format!(
                "These threads on it have work that isn't pushed, or that Corra couldn't check: {}.",
                some.iter()
                    .map(|t| format!("{} ({})", t.title, t.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        self.tell_renter(
            r,
            &format!(
                "Corra deletes the server {name} at {ends}, with everything on it. {list} Have it pushed before then, or keep the server longer with servers.change.",
                name = s.name
            ),
        )
        .await;
        for t in at_risk {
            self.warn_of_end(t, s).await;
        }
        Ok(())
    }

    async fn warn_of_end(&self, t: &Thread, s: &Server) {
        let text = format!(
            "{} is deleted within the hour, and work here isn't pushed.",
            s.name
        );
        self.hub_notice(t.id, NoticeLevel::Warning, text.clone())
            .await;
        if crate::notify::enabled(self, "needs") && !crate::notify::someone_looking(self) {
            let notice = crate::notify::Notice {
                kind: "needs",
                thread: t.id,
                title: t.title.clone(),
                body: text,
                resets_at: None,
            };
            crate::notify::deliver(self, &notice, None);
        }
    }

    async fn unpushed_by(&self, t: &Thread) -> bool {
        let Some(m) = t.machine.filter(|m| self.runner_connected(*m)) else {
            return true;
        };
        match self.unpushed_at(m, t.cwd.clone()).await {
            Ok(left) => !left.is_empty(),
            Err(e) => {
                tracing::warn!(thread = %t.id, "couldn't check a thread for unpushed work: {e:#}");
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(name: &str, cpus: u32, memory_gb: f64, monthly: f64, hourly: f64) -> ServerPlan {
        ServerPlan {
            id: name.into(),
            name: name.into(),
            cpus,
            memory_gb,
            disk_gb: 160,
            monthly,
            hourly,
            currency: "USD".into(),
            shared: true,
            regions: vec!["a".into()],
        }
    }

    #[test]
    fn the_cheapest_server_that_fits_wins_whoever_rents_it() {
        let offers = |plans| ServerOffers {
            regions: vec![ServerRegion {
                id: "a".into(),
                name: "A".into(),
            }],
            plans,
        };
        let all = || {
            vec![
                (
                    Host::Digitalocean,
                    offers(vec![
                        plan("small", 4, 8.0, 48.0, 0.0714),
                        plan("big", 8, 16.0, 96.0, 0.1429),
                    ]),
                ),
                (
                    Host::Hetzner,
                    offers(vec![plan("CPX42", 8, 16.0, 70.0, 0.1122)]),
                ),
            ]
        };
        let needs = |cpus| Needs {
            cpus,
            memory_gb: 8.0,
            disk_gb: 100,
        };
        let (costs, got) = cheapest(all(), &needs(8), 96.0).unwrap();
        assert_eq!(got.plan.name, "CPX42");
        assert!((costs - 10.7712).abs() < 1e-9);
        assert_eq!(
            cheapest(all(), &needs(2), 96.0).unwrap().1.plan.name,
            "small"
        );
        assert!(cheapest(all(), &needs(16), 96.0).is_none());
    }

    #[test]
    fn a_part_hour_counts_whole_and_a_month_caps_the_hours() {
        assert_eq!(cost(0.1, 60.0, 0.2), 0.1);
        assert_eq!(cost(0.1, 60.0, 10.5), 1.1);
        assert_eq!(cost(0.1, 60.0, 670.0), 60.0);
    }
}
