use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_core::{Readable, uuid};
use corra_proto::*;
use futures_util::future::join_all;
use rusqlite::{Connection, OptionalExtension, params};

use super::Hub;
use super::servers::{Choice, Row, named};
use crate::lifecycle::Tell;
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
            "INSERT INTO agent_rentals (server, project, thread, cpus, memory_gb, disk_gb, ordered_at, ends_at, stage)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'ordered')",
            params![
                server.to_string(),
                self.project.to_string(),
                self.thread.map(|t| t.to_string()),
                self.needs.cpus,
                self.needs.memory_gb,
                self.needs.disk_gb,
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

fn hourly(amount: f64, currency: &str) -> String {
    let shown = match currency {
        "USD" if amount < 0.1 => format!("${amount:.3}"),
        "EUR" if amount < 0.1 => format!("€{amount:.3}"),
        _ => money(amount, currency),
    };
    format!("{shown} an hour")
}

pub fn price(r: &Rented) -> String {
    hourly(r.hourly, &r.currency)
}

pub fn most(r: &Rented, from: i64, until: i64) -> String {
    let hours = hours_until(until, from);
    money(cost(r.hourly, r.monthly, hours), &r.currency)
}

struct Offer {
    cost: f64,
    choice: Choice,
}

impl Offer {
    fn line(&self, hours: f64) -> String {
        let Choice { host, plan, .. } = &self.choice;
        format!(
            "{} has {} CPUs, {} GB of memory and {} GB of disk at {}, {} for {} hours",
            host.label(),
            plan.cpus,
            plan.memory_gb.round(),
            plan.disk_gb,
            hourly(plan.hourly, &plan.currency),
            money(self.cost, &plan.currency),
            hours.ceil(),
        )
    }
}

fn cheapest(host: Host, offers: ServerOffers, needs: &Needs, hours: f64) -> Option<Offer> {
    let ServerOffers { regions, plans } = offers;
    plans
        .into_iter()
        .filter(|p| {
            p.cpus >= needs.cpus
                && p.memory_gb + 0.5 >= needs.memory_gb
                && p.disk_gb >= needs.disk_gb
        })
        .filter_map(|plan| {
            let region = regions
                .iter()
                .find(|r| plan.regions.contains(&r.id))?
                .clone();
            Some(Offer {
                cost: cost(plan.hourly, plan.monthly, hours),
                choice: Choice { host, region, plan },
            })
        })
        .min_by(|a, b| {
            let (x, y) = (&a.choice.plan, &b.choice.plan);
            a.cost
                .total_cmp(&b.cost)
                .then(y.cpus.cmp(&x.cpus))
                .then(y.memory_gb.total_cmp(&x.memory_gb))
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
                    "SELECT a.server, a.project, a.thread, a.cpus, a.memory_gb, a.disk_gb, a.ordered_at, a.ends_at, a.stage, a.quiet_since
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
                            ends_at: r.get(7)?,
                        },
                        ordered_at: r.get(6)?,
                        stage: Stage::parse(&r.get::<_, String>(8)?),
                        quiet_since: r.get(9)?,
                    })
                })?
                .readable("the servers agents rent")
            })
            .await
    }

    async fn cheapest_of_each(
        &self,
        needs: &Needs,
        hours: f64,
    ) -> Result<(Vec<Offer>, Vec<String>)> {
        let saved = self.secrets().names().await?;
        let hosts = Host::ALL
            .into_iter()
            .filter(|h| saved.iter().any(|s| s == h.key()));
        let asked = join_all(hosts.map(|h| async move { (h, h.offers(self).await) })).await;
        let (mut found, mut problems) = (vec![], vec![]);
        for (host, answer) in asked {
            match answer {
                Ok(o) => found.extend(cheapest(host, o, needs, hours)),
                Err(e) => problems.push(format!("{}: {e:#}", host.label())),
            }
        }
        found.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        Ok((found, problems))
    }

    async fn choose(&self, w: &Wanted, from: Option<Host>) -> Result<Choice> {
        let hours = hours_until(w.ends_at, now_ms());
        let (found, problems) = self.cheapest_of_each(&w.needs, hours).await?;
        let Some(offer) = found
            .into_iter()
            .find(|o| from.is_none_or(|h| h == o.choice.host))
        else {
            let Needs {
                cpus,
                memory_gb,
                disk_gb,
            } = &w.needs;
            let who = from.map_or("nobody Corra can rent from", Host::label);
            let why = match problems.as_slice() {
                [] => String::new(),
                all => format!(" ({})", all.join("; ")),
            };
            bail!(
                "{who} has no server with {cpus} CPUs, {memory_gb} GB of memory and {disk_gb} GB of disk now{why}"
            );
        };
        let most = self.settings().max_rental_cost;
        if offer.cost > f64::from(most) {
            bail!(
                "the cheapest one that fits costs {} for {} hours, over the {most} a rented server may cost; ask for less, or ask the user to raise it in Settings › Machines",
                money(offer.cost, &offer.choice.plan.currency),
                hours.ceil(),
            );
        }
        Ok(offer.choice)
    }

    async fn instead(&self, w: &Wanted) -> String {
        let hours = hours_until(w.ends_at, now_ms());
        let found = match self.cheapest_of_each(&w.needs, hours).await {
            Ok((found, _)) => found,
            Err(e) => {
                tracing::warn!("couldn't look for other servers to rent: {e:#}");
                vec![]
            }
        };
        if found.is_empty() {
            return "Nobody has one that fits right now.".into();
        }
        let list: Vec<String> = found.iter().map(|o| o.line(hours)).collect();
        format!("What fits now: {}.", list.join("; "))
    }

    pub async fn rent_for_agent(
        &self,
        w: Wanted,
        from: Option<Host>,
        name: &str,
    ) -> Result<Server> {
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
            .any(|s| !s.leaving && s.name.eq_ignore_ascii_case(&name))
        {
            bail!("a server is already named {name}; give this one another name");
        }
        let choice = self.choose(&w, from).await?;
        let id = match self.order_server(&choice, &name, Some(&w)).await {
            Ok(id) => id,
            Err(e) => bail!(
                "{} didn't take the order: {e:#}. {}",
                choice.host.label(),
                self.instead(&w).await
            ),
        };
        self.servers()
            .await
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow!("{name} was removed while it was being rented"))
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
            Tell::Stopped("The rented server this ran on was given back, so the agent stopped."),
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
        let mut by_host: BTreeMap<String, Vec<Row>> = BTreeMap::new();
        for row in self.server_rows().await? {
            if let Some(rented) = &row.server.rented {
                by_host.entry(rented.from.clone()).or_default().push(row);
            }
        }
        join_all(by_host.into_values().map(|rows| self.tend_orders(rows))).await;
        let rentals = self.rentals().await?;
        join_all(rentals.iter().map(|r| async move {
            if let Err(e) = self.tend_rental(r).await {
                tracing::warn!(server = %r.server, "couldn't look after a rented server: {e:#}");
            }
        }))
        .await;
        Ok(())
    }

    async fn tend_orders(self: &Arc<Self>, rows: Vec<Row>) {
        for row in rows {
            let server = &row.server;
            let Some(since) = row.leaving_at else {
                let lost = row.rental.is_none() && now_ms() - server.created_at > ORDERED_WITHIN_MS;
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
    }

    async fn tend_rental(self: &Arc<Self>, r: &Rental) -> Result<()> {
        let now = now_ms();
        let Some(s) = self.servers().await.into_iter().find(|s| s.id == r.server) else {
            return Ok(());
        };
        if now >= r.wanted.ends_at {
            let notice = "The rented server this ran on reached its end and was given back. The thread continues on the project's machine.";
            return self.let_server_go(r.server, Tell::Everyone(notice)).await;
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
                            return self.let_server_go(r.server, Tell::Nobody).await;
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
        self.let_server_go(r.server, Tell::Nobody).await?;
        self.tell_renter(
            r,
            &format!(
                "The server {} isn't coming: {why}. Corra deletes it if it still turns up, and has ordered nothing else. {} Decide what's best for the work: servers.rent again, with from to pick the company, or carry on without it.",
                s.name,
                self.instead(&r.wanted).await
            ),
        )
        .await;
        Ok(())
    }

    async fn rental_ending(&self, r: &Rental, s: &Server) -> Result<()> {
        let threads = self.threads_on_server(r.server).await?;
        let mut at_risk = vec![];
        for t in &threads {
            if self.unpushed_by(t).await {
                at_risk.push(t);
            }
        }
        let ends = when(r.wanted.ends_at);
        let named: Vec<(&str, ThreadId)> =
            at_risk.iter().map(|t| (t.title.as_str(), t.id)).collect();
        let list = match named.as_slice() {
            [] => "Nothing on it is left to push.".to_string(),
            some => format!(
                "These threads on it have work that isn't pushed, or that Corra couldn't check: {}.",
                named_threads(some)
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
        self.set_stage(r.server, Stage::Ending).await?;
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

const NAMED: usize = 5;

fn named_threads(threads: &[(&str, ThreadId)]) -> String {
    let mut named: Vec<String> = threads
        .iter()
        .take(NAMED)
        .map(|(title, id)| {
            let title: String = title.chars().take(50).collect();
            format!("{title} ({id})")
        })
        .collect();
    if threads.len() > NAMED {
        named.push(format!("and {} more", threads.len() - NAMED));
    }
    named.join(", ")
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
    fn a_warning_about_many_threads_fits_in_one_message() {
        let title = "é".repeat(300);
        let told = named_threads(&vec![(title.as_str(), ThreadId::nil()); 40]);
        assert!(told.ends_with("and 35 more"));
        assert!(told.chars().count() < 600);
    }

    #[test]
    fn the_cheapest_server_that_fits_wins() {
        let offers = || ServerOffers {
            regions: vec![ServerRegion {
                id: "a".into(),
                name: "A".into(),
            }],
            plans: vec![
                plan("small", 4, 8.0, 48.0, 0.0714),
                plan("dear", 8, 16.0, 112.0, 0.1667),
                plan("big", 8, 16.0, 70.0, 0.1122),
            ],
        };
        let needs = |cpus| Needs {
            cpus,
            memory_gb: 8.0,
            disk_gb: 100,
        };
        let pick = |cpus| cheapest(Host::Hetzner, offers(), &needs(cpus), 96.0);
        let got = pick(8).unwrap();
        assert_eq!(got.choice.plan.name, "big");
        assert!((got.cost - 10.7712).abs() < 1e-9);
        assert_eq!(pick(2).unwrap().choice.plan.name, "small");
        assert!(pick(16).is_none());
    }

    #[test]
    fn a_part_hour_counts_whole_and_a_month_caps_the_hours() {
        assert_eq!(cost(0.1, 60.0, 0.2), 0.1);
        assert_eq!(cost(0.1, 60.0, 10.5), 1.1);
        assert_eq!(cost(0.1, 60.0, 670.0), 60.0);
    }
}
