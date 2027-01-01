use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;

use crate::db::Db;
use crate::hub::{Background, Hub, hash_token, new_token};

fn idle_ms(minutes: u32) -> i64 {
    let minutes = std::env::var("CORRA_IDLE_MINUTES")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(i64::from(minutes));
    minutes * 60 * 1000
}
pub(crate) const LOST_AFTER_MS: i64 = 90 * 1000;
pub(crate) const DEAD_AFTER_MS: i64 = 10 * 60 * 1000;
const WAITING_IDLE_MS: i64 = 60 * 60 * 1000;
const COMPACT_IDLE_MS: i64 = 2 * 60 * 1000;
const MACHINE_GONE: &str = "The machine running this thread stopped and can't come back, so anything on it that wasn't pushed is gone. This thread carries on on a new machine.";
const TIME_UP: &str = "This temporary machine reached its time limit and was removed, with anything on it that wasn't pushed. This thread carries on on the project's machine.";

pub fn on_plan_login(me: std::sync::Weak<Hub>) {
    if let Some(hub) = me.upgrade() {
        hub.set_plan_on_login(move |agent| {
            let me = me.clone();
            tokio::spawn(async move {
                let Some(hub) = me.upgrade() else { return };
                crate::usage::login_changed(&hub, agent).await;
                crate::usage::poll(&hub, Some(agent), crate::usage::Why::Opened).await;
            });
        });
    }
}

pub async fn spawn(hub: Arc<Hub>) {
    on_plan_login(Arc::downgrade(&hub));
    if let Ok(machines) = hub.db().machines().await {
        for m in machines {
            if m.status == MachineStatus::Connected
                && let Err(e) = hub.offline_if_gone(m.id).await
            {
                tracing::warn!(machine = %m.name, "couldn't mark a machine offline: {e:#}");
            }
        }
    }
    let soon = Duration::from_secs(30);
    every(
        &hub,
        Duration::ZERO,
        Duration::from_secs(10),
        |hub| async move {
            fire_reminders(&hub).await;
            if let Err(e) = hub.end_due_access(now_ms()).await {
                tracing::warn!("ending access whose time is up failed: {e:#}");
            }
        },
    );
    every(
        &hub,
        Duration::ZERO,
        Duration::from_secs(10),
        |hub| async move {
            if let Err(e) = crate::ci::watch(&hub, now_ms()).await {
                tracing::warn!("looking at CI for waiting threads failed: {e:#}");
            }
            fire_reminders(&hub).await;
        },
    );
    watch_changes(&hub);
    tend_machines(&hub, soon);
    every(&hub, Duration::ZERO, soon, |hub| async move {
        if let Err(e) = crate::phone::reconcile(&hub).await {
            tracing::warn!("couldn't clean up a disabled phone: {e:#}");
        }
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        retry_sleep_cleanups(&hub).await;
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        crate::worktrees::tidy_soon(&hub, now_ms());
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        if let Err(e) = hub.settle_strays(now_ms()).await {
            tracing::warn!("settling stray threads failed: {e:#}");
        }
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        if let Err(e) = crate::schedule::continue_limited(&hub, now_ms()).await {
            tracing::warn!("continuing limited threads failed: {e:#}");
        }
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        if let Err(e) = crate::schedule::compact_idle(&hub, now_ms()).await {
            tracing::warn!("compacting idle threads failed: {e:#}");
        }
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        crate::usage::poll(&hub, None, crate::usage::Why::DuringTurns).await;
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        crate::github_auth::keep_fresh(&hub).await;
    });
    every(&hub, Duration::ZERO, soon, |hub| async move {
        hub.keep_sign_ins_fresh().await;
    });
    every(&hub, soon, soon, |hub| async move {
        hub.retry_updates(tokio::time::Instant::now());
    });
    once(&hub, soon, |hub| async move { hub.redeliver_left().await });
    every(&hub, soon, Duration::from_secs(30), |hub| async move {
        if let Err(e) = hub.tend_servers().await {
            tracing::warn!("couldn't look after the rented servers: {e:#}");
        }
    });
    every(&hub, soon, Duration::from_secs(3600), |hub| async move {
        crate::bills::read_new(&hub, now_ms()).await;
    });
    every(&hub, soon, Duration::from_secs(600), |hub| async move {
        orphans(&hub).await;
    });
    every(&hub, soon, Duration::from_secs(600), |hub| async move {
        let now = now_ms();
        if let Err(e) = hub.auto_settle(now).await {
            tracing::warn!("auto-settling idle threads failed: {e:#}");
        }
        if let Err(e) = hub.db().forget_stale_records(now).await {
            tracing::warn!("forgetting stale records failed: {e:#}");
        }
        hub.forget_deliveries_before(now - 24 * 3600 * 1000).await;
        if let Err(e) = empty_trash(&hub, now).await {
            tracing::warn!("couldn't empty the trash: {e:#}");
        }
        if let Err(e) = hub.tidy_search().await {
            tracing::warn!("couldn't clear deleted threads out of the search index: {e:#}");
        }
    });
    once(&hub, Duration::from_secs(5), |hub| async move {
        hub.keep_messages_indexed().await;
    });
    once(&hub, Duration::from_secs(30), |hub| async move {
        if let Err(e) = hub.pack_old_events().await {
            tracing::warn!("couldn't pack old events; the next start goes on: {e:#}");
        }
    });
    let moved = Arc::new(std::sync::atomic::AtomicBool::new(false));
    every(
        &hub,
        Duration::from_secs(15),
        Duration::from_secs(600),
        move |hub| {
            let moved = moved.clone();
            async move {
                if moved.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                match hub.move_old_data().await {
                    Ok(true) => moved.store(true, std::sync::atomic::Ordering::Relaxed),
                    Ok(false) => {}
                    Err(e) => tracing::warn!(
                        "couldn't move old files and images into the blob store: {e:#}"
                    ),
                }
            }
        },
    );
    every(&hub, soon, Duration::from_secs(600), |hub| async move {
        match hub.shrink_database().await {
            Ok(shrink) => shrink.report(),
            Err(e) => tracing::warn!("couldn't shrink the database file: {e:#}"),
        }
    });
    hourly(&hub, soon);
}

async fn fire_reminders(hub: &Arc<Hub>) {
    if let Err(e) = crate::reminders::fire_due(hub, now_ms()).await {
        tracing::warn!("firing reminders failed: {e:#}");
    }
}

fn watch_changes(hub: &Arc<Hub>) {
    every(
        hub,
        Duration::from_millis(250),
        Duration::from_millis(250),
        |hub| async move {
            if let Err(e) = hub.poll_changes().await {
                tracing::warn!("couldn't tell copy runners about changes: {e:#}");
            }
        },
    );
}

fn hourly(hub: &Arc<Hub>, soon: Duration) {
    every(hub, soon, Duration::from_secs(3600), |hub| async move {
        if let Err(e) = refresh_prices(&hub, now_ms()).await {
            tracing::warn!("couldn't refresh model prices from models.dev: {e:#}");
        }
    });
    every(hub, soon, Duration::from_secs(3600), |hub| async move {
        match hub.sweep_blobs(now_ms()).await {
            Ok(0) => {}
            Ok(n) => tracing::info!("deleted {n} blobs nothing has used for two days"),
            Err(e) => tracing::warn!("couldn't sweep unused blobs: {e:#}"),
        }
    });
    every(hub, soon, Duration::from_secs(3600), |hub| async move {
        match hub.pack_session_files(now_ms()).await {
            Ok(0) => {}
            Ok(n) => tracing::info!("packed {n} stretches of session files"),
            Err(e) => tracing::warn!("couldn't pack session files: {e:#}"),
        }
    });
}

async fn refresh_prices(hub: &Hub, now: i64) -> Result<()> {
    if hub.db().prices_due(now).await? {
        let listed =
            crate::model_prices::fetch(hub.http(), crate::model_prices::MODELS_DEV).await?;
        hub.db().save_prices(listed, now).await?;
    }
    Ok(())
}

fn every<F, Job>(hub: &Arc<Hub>, first: Duration, period: Duration, job: F)
where
    F: Fn(Arc<Hub>) -> Job + Send + 'static,
    Job: std::future::Future<Output = ()> + Send,
{
    let hub = hub.clone();
    let mut shutdown = hub.subscribe_shutdown();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + first, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = tick.tick() => {}
            }
            if *shutdown.borrow() {
                break;
            }
            job(hub.clone()).await;
        }
    });
}

fn once<F, Job>(hub: &Arc<Hub>, after: Duration, job: F)
where
    F: FnOnce(Arc<Hub>) -> Job + Send + 'static,
    Job: std::future::Future<Output = ()> + Send,
{
    let hub = hub.clone();
    let mut shutdown = hub.subscribe_shutdown();
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown.changed() => {}
            _ = tokio::time::sleep(after) => {
                if !*shutdown.borrow() {
                    job(hub).await;
                }
            }
        }
    });
}

async fn empty_trash(hub: &Arc<Hub>, now: i64) -> Result<()> {
    let swept: Option<i64> = hub
        .db()
        .read(move |c| c.query_row("SELECT retention_last FROM hub", [], |r| r.get(0)))
        .await?;
    if now - swept.unwrap_or(0) <= 86_400_000 {
        return Ok(());
    }
    let n = hub.sweep_hidden(now).await?;
    if n > 0 {
        tracing::info!("deleted {n} threads hidden longer than the retention setting");
    }
    hub.db()
        .write(move |c| c.execute("UPDATE hub SET retention_last = ?1", [now]))
        .await?;
    Ok(())
}

struct Round {
    threads: Vec<Thread>,
    projects: Vec<Project>,
    phone: Option<MachineId>,
}

impl Round {
    async fn begin(hub: &Hub) -> Result<(Round, Vec<Machine>)> {
        let round = Round {
            threads: hub.db().threads().await?,
            projects: hub.db().projects().await?,
            phone: hub.db().phone_machine().await.ok().flatten().map(|m| m.id),
        };
        Ok((round, hub.db().machines().await?))
    }
}

struct Tended(Arc<Mutex<HashSet<MachineId>>>, MachineId);

impl Tended {
    fn begin(all: &Arc<Mutex<HashSet<MachineId>>>, machine: MachineId) -> Option<Tended> {
        all.lock()
            .unwrap()
            .insert(machine)
            .then(|| Tended(all.clone(), machine))
    }
}

impl Drop for Tended {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

fn tend_machines(hub: &Arc<Hub>, period: Duration) {
    let tended: Arc<Mutex<HashSet<MachineId>>> = Arc::default();
    every(hub, Duration::ZERO, period, move |hub| {
        let tended = tended.clone();
        async move {
            let (round, machines) = match Round::begin(&hub).await {
                Ok((round, machines)) => (Arc::new(round), machines),
                Err(e) => {
                    tracing::warn!("couldn't look over the machines: {e:#}");
                    return;
                }
            };
            for m in machines {
                let Some(held) = Tended::begin(&tended, m.id) else {
                    continue;
                };
                let (hub, round) = (hub.clone(), round.clone());
                tokio::spawn(async move {
                    let _held = held;
                    if let Err(e) = tend(&hub, &round, &m).await {
                        tracing::warn!(machine = %m.name, "couldn't look after a machine: {e:#}");
                    }
                });
            }
        }
    });
}

pub async fn sweep(hub: &Arc<Hub>) -> Result<()> {
    if let Err(e) = crate::phone::reconcile(hub).await {
        tracing::warn!("couldn't clean up a disabled phone: {e:#}");
    }
    retry_sleep_cleanups(hub).await;
    let (round, machines) = Round::begin(hub).await?;
    futures_util::future::join_all(machines.iter().map(|m| tend(hub, &round, m)))
        .await
        .into_iter()
        .collect()
}

async fn tend(hub: &Arc<Hub>, round: &Round, m: &Machine) -> Result<()> {
    let Round {
        threads,
        projects,
        phone,
    } = round;
    let now = now_ms();
    let idle_limit = idle_ms(hub.settings().idle_minutes);
    let Some(provider) = hub.providers().get(&m.provider) else {
        return Ok(());
    };
    if !provider.creates_machines() {
        if m.status == MachineStatus::Connected
            && !hub.runner_connected(m.id)
            && hub.offline_if_gone(m.id).await?
        {
            hub.publish_machine(m.id).await;
        }
        return Ok(());
    }
    if m.status == MachineStatus::Destroying {
        if let Err(e) = retire(hub, m.id, Tell::Nobody).await {
            tracing::warn!("couldn't retire a machine, will try again: {e:#}");
        }
        return Ok(());
    }
    if let Some(eph) = hub.ephemeral_info(m.id).await
        && !matches!(m.status, MachineStatus::Destroyed)
        && !hub.providers().is_starting(m.id)
    {
        let owner = match threads.iter().find(|t| t.id == eph.thread) {
            Some(t) => Some(t.clone()),
            None => hub.providers().reserved_for(hub, eph.thread).await?,
        };
        let done = owner.is_none_or(|t| {
            t.settled_at.is_some() || crate::hub::threads::in_trash_for_good(&t, now_ms())
        });
        let expired = !eph.live();
        if done && !expired && hub.holds_files(m).await {
            hub.nudge_update(m.id);
            hub.save_to_let_go(m.id).await;
            return Ok(());
        }
        if done || expired {
            tracing::info!(machine = %m.name, done, expired, "retiring temporary machine");
            if let Err(e) = retire(
                hub,
                m.id,
                match expired {
                    true => Tell::Everyone(TIME_UP),
                    false => Tell::Nobody,
                },
            )
            .await
            {
                tracing::warn!("couldn't retire a machine, will try again: {e:#}");
            }
            return Ok(());
        }
    }
    if unused_old(hub, m, projects).await? {
        if hub.holds_files(m).await {
            hub.nudge_update(m.id);
            hub.save_to_let_go(m.id).await;
        } else if let Err(e) = retire(hub, m.id, Tell::Nobody).await {
            tracing::warn!("couldn't retire a machine, will try again: {e:#}");
        }
        return Ok(());
    }
    let on_machine: Vec<&Thread> = threads.iter().filter(|t| t.machine == Some(m.id)).collect();
    let running = on_machine
        .iter()
        .any(|t| matches!(t.status, ThreadStatus::Running | ThreadStatus::Starting));
    let waiting = on_machine.iter().any(|t| t.status == ThreadStatus::Waiting);
    let watched_panel = *phone == Some(m.id) && hub.phone_panel_watched();
    if running {
        hub.touch_machine(m.id);
    }
    let held = *phone == Some(m.id) && crate::phone::held_by_thread(hub).await;
    let since = hub.db().machine_since(m.id).await?;
    let last = hub
        .last_activity(m.id)
        .unwrap_or(since.awake.unwrap_or(m.created_at));
    let compact_only = hub.awake_only_to_compact(m.id);
    let limit = if waiting {
        WAITING_IDLE_MS.max(idle_limit)
    } else if compact_only {
        COMPACT_IDLE_MS
    } else {
        idle_limit
    };
    match m.status {
        MachineStatus::Connected if !hub.runner_connected(m.id) => {
            if hub.offline_if_gone(m.id).await? {
                hub.publish_machine(m.id).await;
            }
        }
        MachineStatus::Connected => {
            learn_ref(hub, m).await;
            let awake = since.awake.unwrap_or(m.created_at);
            let age = Duration::from_millis((now - awake).max(0) as u64);
            let ends_within =
                |d: Duration| provider.max_lifetime().is_some_and(|max| age + d > max);
            if !held && !watched_panel && ends_within(Duration::from_secs(5 * 60)) {
                tracing::info!(machine = %m.name, "the machine's time is nearly up");
                if let Err(e) = rest(hub, m, Tell::Stopped("This machine reached its provider's time limit, so Corra put it to sleep. Send a message to wake it."), true).await {
                    tracing::warn!("couldn't put {} to sleep: {e:#}", m.name);
                }
            } else if !running
                && !held
                && !watched_panel
                && (now - last > limit || ends_within(Duration::from_secs(30 * 60)))
            {
                tracing::info!(machine = %m.name, "an idle machine goes to sleep");
                if let Err(e) = rest(hub, m, Tell::Stopped(if now - last > limit {
                    "A request waited too long for an answer, so Corra put the machine to sleep. Send a message to wake it."
                } else {
                    "This machine is near its provider's time limit, so Corra put it to sleep before you answered. Send a message to wake it."
                }), false).await {
                    tracing::warn!("couldn't put {} to sleep: {e:#}", m.name);
                }
            } else if hub.machine_recovered(m.id) {
                hub.publish_machine(m.id).await;
            }
        }
        MachineStatus::Offline => {
            if hub.providers().is_starting(m.id)
                || now - m.last_seen.unwrap_or(m.created_at) < LOST_AFTER_MS
            {
                return Ok(());
            }
            let gone = provider_gone(hub, provider.as_ref(), m).await?;
            if (gone || now - m.last_seen.unwrap_or(m.created_at) > DEAD_AFTER_MS)
                && !hub.providers().is_starting(m.id)
            {
                tracing::warn!(machine = %m.name, "a machine was lost");
                lost(hub, m).await;
            }
        }
        MachineStatus::Creating | MachineStatus::Failed => {
            if hub.providers().is_starting(m.id) {
                return Ok(());
            }
            let since = hub
                .db()
                .machine_since(m.id)
                .await?
                .starting
                .unwrap_or(m.created_at);
            let kept = m.status == MachineStatus::Failed && !hub.machine_gone(m).await?;
            if (kept || now - since > 15 * 60 * 1000) && !hub.runner_connected(m.id) {
                lost(hub, m).await;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) async fn provider_gone(
    hub: &Arc<Hub>,
    provider: &dyn crate::providers::Provider,
    m: &Machine,
) -> Result<bool> {
    Ok(match hub.db().machine_provider_ref(m.id).await? {
        Some(r) => match provider.status(hub, &r).await {
            Ok(crate::providers::ProviderStatus::Stopped) => {
                let _ = hub.db().set_machine_sleep_ref(m.id, Some(&r)).await;
                true
            }
            Ok(crate::providers::ProviderStatus::Gone) => true,
            _ => false,
        },
        None => true,
    })
}

async fn stop_sessions(hub: &Arc<Hub>, machine: MachineId) {
    if !hub.runner_connected(machine) {
        return;
    }
    let Ok(threads) = hub.db().threads_on_machine(machine).await else {
        return;
    };
    if threads.is_empty() {
        return;
    }
    futures_util::future::join_all(threads.iter().map(|t| hub.stop_session(machine, t.id))).await;
}

#[derive(Debug, Clone, Copy)]
pub enum Tell<'a> {
    Nobody,
    Stopped(&'a str),
    Everyone(&'a str),
}

async fn works(hub: &Hub, t: &Thread) -> Result<bool> {
    Ok(matches!(
        t.status,
        ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
    ) && !hub.start_pending(t).await?)
}

async fn working_on(hub: &Hub, machine: MachineId) -> Result<Vec<ThreadId>> {
    let mut working = vec![];
    for t in hub.db().threads_on_machine(machine).await? {
        if works(hub, &t).await? {
            working.push(t.id);
        }
    }
    Ok(working)
}

async fn settle_threads(hub: &Arc<Hub>, machine: MachineId, stopped: &[ThreadId], tell: Tell<'_>) {
    let threads = match hub.db().threads_on_machine(machine).await {
        Ok(threads) => threads,
        Err(e) => {
            tracing::warn!(%machine, "couldn't read the threads of a stopped machine, so they may still show as working: {e:#}");
            return;
        }
    };
    for t in threads {
        if let Err(e) = settle_thread(hub, &t, stopped.contains(&t.id), tell).await {
            tracing::warn!(thread = %t.id, "couldn't close the turn of a stopped machine: {e:#}");
        }
    }
}

async fn settle_stopped(hub: &Arc<Hub>, machine: MachineId, stopped: &[ThreadId], notice: &str) {
    for id in stopped {
        let t = match hub.db().thread(*id).await {
            Ok(Some(t)) if t.machine == Some(machine) => t,
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!(thread = %id, "couldn't read a thread whose agent was stopped: {e:#}");
                continue;
            }
        };
        if let Err(e) = settle_thread(hub, &t, true, Tell::Stopped(notice)).await {
            tracing::warn!(thread = %t.id, "couldn't close a stopped agent's turn: {e:#}");
        }
    }
}

async fn settle_thread(hub: &Arc<Hub>, t: &Thread, stopped: bool, tell: Tell<'_>) -> Result<()> {
    hub.background_gone(t.id).await;
    let works = works(hub, t).await?;
    let notice = match tell {
        Tell::Stopped(n) if works || stopped => Some(n),
        Tell::Everyone(n) if works || stopped || t.is_open() => Some(n),
        Tell::Nobody | Tell::Stopped(_) | Tell::Everyone(_) => None,
    };
    if let Some(n) = notice {
        hub.hub_notice(t.id, NoticeLevel::Warning, n).await;
    }
    if works {
        hub.close_open_turn(t.id).await?;
        hub.change_status_from(t.id, t.status, ThreadStatus::Idle)
            .await?;
    }
    Ok(())
}

async fn learn_ref(hub: &Arc<Hub>, m: &Machine) {
    if let Err(e) = hub.providers().learn_ref(hub, m).await {
        tracing::warn!(machine = %m.name, "couldn't ask the provider for a connected machine's id: {e:#}");
    }
}

async fn rest(hub: &Arc<Hub>, m: &Machine, tell: Tell<'_>, force: bool) -> Result<()> {
    let Some(provider) = hub.providers().get(&m.provider) else {
        return Ok(());
    };
    learn_ref(hub, m).await;
    let r = match how_to_rest(hub.db(), provider.sleeps(), m).await {
        Rest::Sleep(r) => r,
        Rest::Retire if !force && hub.holds_files(m).await => {
            hub.nudge_update(m.id);
            hub.save_to_let_go(m.id).await;
            return Ok(());
        }
        Rest::Retire => {
            if let Err(e) = retire(hub, m.id, tell).await {
                tracing::warn!("couldn't retire a machine, will try again: {e:#}");
            }
            return Ok(());
        }
        Rest::Stay => return Ok(()),
    };
    if !hub.begin_sleep(m.id) {
        return Ok(());
    }
    if !force && hub.busy_machine(m.id).await {
        tracing::info!(machine = %m.name, "a message came in, so the machine stays awake");
        hub.end_sleep(m.id).await;
        return Ok(());
    }
    hub.publish_machine(m.id).await;
    let result = sleep_now(hub, m, &provider, &r, tell).await;
    hub.end_sleep(m.id).await;
    if result.is_ok() {
        hub.redeliver_untaken(m.id).await;
    }
    result
}

enum Rest {
    Sleep(String),
    Retire,
    Stay,
}

async fn how_to_rest(db: &Db, sleeps: bool, m: &Machine) -> Rest {
    if !sleeps {
        return Rest::Retire;
    }
    match db.machine_provider_ref(m.id).await {
        Ok(Some(r)) => Rest::Sleep(r),
        Ok(None) => Rest::Retire,
        Err(e) => {
            tracing::warn!(machine = %m.name, "couldn't read the machine's provider id, so it stays as it is for now: {e:#}");
            Rest::Stay
        }
    }
}

async fn sleep_now(
    hub: &Arc<Hub>,
    m: &Machine,
    provider: &Arc<dyn crate::providers::Provider>,
    r: &str,
    tell: Tell<'_>,
) -> Result<()> {
    let working = working_on(hub, m.id).await?;
    if !working.is_empty()
        && let Err(e) = provider.status(hub, r).await
    {
        hub.machine_failed(m.id, MachineStep::Sleep, format!("{e:#}"));
        return Err(e);
    }
    stop_sessions(hub, m.id).await;
    let old = match put_to_sleep(hub, m, provider.as_ref(), r).await {
        Ok(old) => old,
        Err(_) if hub.removed(m.id).await => return Ok(()),
        Err(e) => {
            hub.machine_failed(m.id, MachineStep::Sleep, format!("{e:#}"));
            let why = format!(
                "Corra stopped the agent to put this machine to sleep, but that failed and the machine is still on: {e:#}. Corra tries again while nothing runs on it. Send a message to carry on."
            );
            settle_stopped(hub, m.id, &working, &why).await;
            return Err(e);
        }
    };
    hub.mark_asleep(m).await;
    if let Err(e) = hub.db().set_machine_awake(m.id, None).await {
        tracing::warn!(machine = %m.name, "couldn't clear when the machine woke: {e:#}");
    }
    hub.publish_machine(m.id).await;
    settle_threads(hub, m.id, &working, tell).await;
    hub.forget_activity(m.id);
    if let Some(old) = old {
        hub.drop_sleep(m, provider.as_ref(), &old).await;
    }
    Ok(())
}

async fn put_to_sleep(
    hub: &Hub,
    m: &Machine,
    provider: &dyn crate::providers::Provider,
    r: &str,
) -> Result<Option<String>> {
    let old = hub.db().machine_sleep_ref(m.id).await?;
    let new = provider.sleep(hub, r).await?;
    if old.as_deref() != Some(new.as_str()) {
        hub.record_sleep(m, provider, &new).await?;
    }
    let old = old.filter(|o| *o != new);
    if !provider.sleep_keeps_machine()
        && let Err(e) = provider.destroy(hub, r).await
    {
        if let Some(old) = &old {
            hub.drop_sleep(m, provider, old).await;
        }
        return Err(e);
    }
    Ok(old)
}

impl Hub {
    async fn removed(&self, machine: MachineId) -> bool {
        matches!(
            self.db().machine(machine).await,
            Ok(Some(Machine {
                status: MachineStatus::Destroying | MachineStatus::Destroyed,
                ..
            }))
        )
    }

    async fn record_sleep(
        &self,
        m: &Machine,
        provider: &dyn crate::providers::Provider,
        new: &str,
    ) -> Result<()> {
        let recorded = self.db().keep_machine_sleep(m.id, new).await;
        if matches!(recorded, Ok(true)) {
            return Ok(());
        }
        if !provider.sleep_keeps_machine() {
            self.drop_sleep(m, provider, new).await;
        }
        match recorded {
            Ok(_) => bail!("{} was removed while it went to sleep", m.name),
            Err(e) => Err(e.context("couldn't record where the machine sleeps")),
        }
    }

    async fn queue_sleep_cleanup(&self, m: &Machine, provider: &str, sleep_ref: &str) {
        if let Err(e) = self
            .db()
            .queue_sleep_cleanup(provider, sleep_ref, now_ms())
            .await
        {
            tracing::warn!(machine = %m.name, "couldn't queue the sleep {sleep_ref} for deletion: {e:#}");
        }
    }

    async fn drop_sleep(
        &self,
        m: &Machine,
        provider: &dyn crate::providers::Provider,
        sleep_ref: &str,
    ) {
        if let Err(e) = provider.forget(self, sleep_ref).await {
            tracing::warn!(machine = %m.name, "couldn't delete the sleep {sleep_ref}, will try again: {e:#}");
            self.queue_sleep_cleanup(m, provider.name(), sleep_ref)
                .await;
        } else if let Err(e) = self
            .db()
            .finish_sleep_cleanup(provider.name(), sleep_ref)
            .await
        {
            tracing::warn!(machine = %m.name, "couldn't clear the deleted sleep {sleep_ref}: {e:#}");
        }
    }

    async fn retire_provider(
        &self,
        provider: &dyn crate::providers::Provider,
        m: &Machine,
    ) -> Result<()> {
        self.db()
            .move_machine(m.id, MachineStatus::Destroying)
            .await?;
        self.publish_machine(m.id).await;
        if let Some(r) = self.db().machine_provider_ref(m.id).await? {
            if m.status != MachineStatus::Asleep {
                provider.destroy(self, &r).await?;
            }
            self.db().clear_machine_provider_ref(m.id).await?;
        }
        let Some(s) = self.db().machine_sleep_ref(m.id).await? else {
            return Ok(());
        };
        provider.forget(self, &s).await?;
        if let Err(e) = self.db().finish_sleep_cleanup(provider.name(), &s).await {
            tracing::warn!(machine = %m.name, "couldn't clear the deleted sleep {s}: {e:#}");
        }
        Ok(())
    }
}

async fn retry_sleep_cleanups(hub: &Arc<Hub>) {
    let Ok(pending) = hub.db().sleep_cleanups().await else {
        tracing::warn!("couldn't read sleeps left to delete");
        return;
    };
    let mut by_provider: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, sleep_ref) in pending {
        by_provider.entry(name).or_default().push(sleep_ref);
    }
    let cleanups = by_provider
        .into_iter()
        .map(|(name, left)| delete_left_sleeps(hub, name, left));
    futures_util::future::join_all(cleanups).await;
}

async fn delete_left_sleeps(hub: &Arc<Hub>, name: String, left: Vec<String>) {
    let Some(provider) = hub.providers().get(&name) else {
        return;
    };
    for sleep_ref in left {
        if let Err(e) = provider.forget(hub, &sleep_ref).await {
            tracing::warn!(provider = %name, sleep = %sleep_ref, "couldn't delete a left-behind sleep, will try again: {e:#}");
            continue;
        }
        if let Err(e) = hub.db().finish_sleep_cleanup(&name, &sleep_ref).await {
            tracing::warn!(provider = %name, sleep = %sleep_ref, "couldn't clear a deleted sleep: {e:#}");
        }
    }
}

async fn first_sleep(hub: &Arc<Hub>, m: &Machine) -> Result<Option<String>> {
    let slept = hub.db().machine_sleep_ref(m.id).await?;
    let (None, Some(_), Some(r)) = (&slept, &m.info, hub.db().machine_provider_ref(m.id).await?)
    else {
        return Ok(slept);
    };
    let Some(provider) = hub.providers().get(&m.provider).filter(|p| p.sleeps()) else {
        return Ok(None);
    };
    let new = if provider.sleep_keeps_machine() {
        r
    } else if provider.status(hub, &r).await? == crate::providers::ProviderStatus::Gone {
        return Ok(None);
    } else {
        provider.sleep(hub, &r).await?
    };
    hub.record_sleep(m, provider.as_ref(), &new).await?;
    Ok(Some(new))
}

pub(crate) async fn lost(hub: &Arc<Hub>, m: &Machine) -> bool {
    if !hub.begin_sleep(m.id) {
        return false;
    }
    if hub
        .db()
        .machine(m.id)
        .await
        .ok()
        .flatten()
        .is_some_and(|x| x.status == MachineStatus::Asleep)
    {
        hub.end_sleep(m.id).await;
        return true;
    }
    'done: {
        let sleep_ref = match first_sleep(hub, m).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(machine = %m.name, "couldn't put a lost machine to sleep, will try again: {e:#}");
                hub.machine_failed(m.id, MachineStep::Sleep, format!("{e:#}"));
                break 'done;
            }
        };
        if let Some(s) = &sleep_ref {
            let Some(provider) = hub.providers().get(&m.provider) else {
                hub.mark_asleep(m).await;
                hub.publish_machine(m.id).await;
                break 'done;
            };
            let runtime = hub
                .db()
                .machine_provider_ref(m.id)
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| s.clone());
            if provider.sleep_keeps_machine() {
                match provider.status(hub, &runtime).await {
                    Ok(crate::providers::ProviderStatus::Gone) => {
                        if let Err(e) = retire(hub, m.id, Tell::Everyone(MACHINE_GONE)).await {
                            tracing::warn!(machine = %m.name, "couldn't retire a lost machine: {e:#}");
                        }
                        break 'done;
                    }
                    Ok(crate::providers::ProviderStatus::Stopped) => {}
                    _ => match provider.sleep(hub, &runtime).await {
                        Ok(new) => {
                            if let Err(e) = hub.db().set_machine_sleep_ref(m.id, Some(&new)).await {
                                tracing::warn!(machine = %m.name, "couldn't record the lost machine's sleep: {e:#}");
                                break 'done;
                            }
                        }
                        Err(e) => {
                            tracing::warn!(machine = %m.name, "couldn't put a lost machine to sleep, will try again: {e:#}");
                            hub.machine_failed(m.id, MachineStep::Sleep, format!("{e:#}"));
                            break 'done;
                        }
                    },
                }
            } else if runtime != *s {
                if let Err(e) = provider.destroy(hub, &runtime).await {
                    tracing::warn!(machine = %m.name, "couldn't delete what was left of a lost machine, will try again: {e:#}");
                    break 'done;
                }
                if let Err(e) = hub.db().clear_machine_provider_ref(m.id).await {
                    tracing::warn!(machine = %m.name, "couldn't clear a lost machine's provider id: {e:#}");
                    break 'done;
                }
            }
            if let Err(e) = hub.db().set_machine_awake(m.id, None).await {
                tracing::warn!(machine = %m.name, "couldn't clear when the lost machine woke: {e:#}");
            }
            hub.mark_asleep(m).await;
            hub.publish_machine(m.id).await;
            settle_threads(
                hub,
                m.id,
                &[],
                Tell::Stopped(
                    "The machine running this thread stopped. Send a message to wake it as it was when it last slept.",
                ),
            ).await;
            hub.forget_activity(m.id);
            break 'done;
        }
        if let Err(e) = retire(hub, m.id, Tell::Everyone(MACHINE_GONE)).await {
            tracing::warn!("couldn't retire a machine, will try again: {e:#}");
        }
    }
    hub.end_sleep(m.id).await;
    if !hub.runner_connected(m.id) {
        let now = hub.db().machine(m.id).await.ok().flatten();
        if now.is_some_and(|m| m.status == MachineStatus::Offline) {
            hub.redeliver_untaken(m.id).await;
        } else {
            hub.redeliver_after_loss(m.id).await;
        }
    }
    true
}

pub async fn retire(hub: &Arc<Hub>, machine: MachineId, tell: Tell<'_>) -> Result<()> {
    let stopped = async {
        stop_sessions(hub, machine).await;
        Ok(())
    };
    retire_once(hub, machine, tell, stopped).await
}

async fn retire_once(
    hub: &Arc<Hub>,
    machine: MachineId,
    tell: Tell<'_>,
    stopped: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    let Some(_retiring) = hub.providers().begin_retiring(machine) else {
        return Ok(());
    };
    let m = hub
        .db()
        .machine(machine)
        .await?
        .ok_or_else(|| anyhow!("no such machine"))?;
    if m.status == MachineStatus::Destroyed {
        return Ok(());
    }
    let working = working_on(hub, machine).await?;
    stopped.await?;
    if let Some(provider) = hub
        .providers()
        .get(&m.provider)
        .filter(|p| p.creates_machines())
        && let Err(e) = hub.retire_provider(provider.as_ref(), &m).await
    {
        hub.machine_failed(machine, MachineStep::Delete, format!("{e:#}"));
        hub.publish_machine(machine).await;
        settle_threads(hub, machine, &working, tell).await;
        return Err(e);
    }
    hub.db()
        .retire_machine(machine, &hash_token(&new_token("removed")))
        .await?;
    hub.forget_setup_locks_for_machine(machine);
    hub.providers().forget_machine(machine);
    hub.close_tunnels(crate::tunnels::tunnels().forget_machine(machine));
    if let Err(e) = hub
        .secrets()
        .delete(&crate::keys::machine_token(machine))
        .await
    {
        tracing::warn!(machine = %m.name, "couldn't delete the machine's token: {e:#}");
    }
    hub.kick_removed();
    hub.publish_machine(machine).await;
    hub.give_back_waiting(machine, &m.name).await;
    settle_threads(hub, machine, &working, tell).await;
    hub.forget_activity(machine);
    if !hub.going_to_sleep(machine) {
        hub.redeliver_untaken(machine).await;
    }
    Ok(())
}

pub async fn retire_thread_ephemeral(hub: &Arc<Hub>, thread: ThreadId) {
    let mut ids: Vec<MachineId> = Vec::new();
    for m in hub.db().machines().await.unwrap_or_default() {
        if m.status != MachineStatus::Destroyed
            && !hub.holds_files(&m).await
            && hub
                .ephemeral_info(m.id)
                .await
                .is_some_and(|e| e.thread == thread)
        {
            ids.push(m.id);
        }
    }
    for id in ids {
        if let Err(e) = retire(hub, id, Tell::Nobody).await {
            tracing::warn!("couldn't retire a machine, will try again: {e:#}");
        }
    }
}

pub(crate) const REMOVAL_WAIT: Duration = Duration::from_secs(10);

pub async fn remove_paired(hub: &Arc<Hub>, machine: MachineId) -> Result<()> {
    let m = hub
        .db()
        .machine(machine)
        .await?
        .ok_or_else(|| anyhow!("no such machine"))?;
    if matches!(
        m.status,
        MachineStatus::Destroyed | MachineStatus::Destroying
    ) {
        anyhow::bail!("{} is already removed", m.name);
    }
    if !hub
        .providers()
        .get(&m.provider)
        .is_some_and(|p| !p.creates_machines())
    {
        anyhow::bail!("{} isn't a paired machine", m.name);
    }
    let cleared = async {
        let stopping = tokio::time::timeout(REMOVAL_WAIT, stop_sessions(hub, machine));
        let (gone, stopped) = tokio::join!(hub.computer_gone(machine), stopping);
        if stopped.is_err() {
            tracing::warn!(machine = %m.name, "a removed computer didn't say its agents stopped");
        }
        gone
    };
    retire_once(
        hub,
        machine,
        Tell::Stopped("Its machine was removed from Corra, so the agent stopped."),
        cleared,
    )
    .await?;
    hub.computer_gone(machine).await?;
    tracing::info!(machine = %m.name, "removed a paired machine");
    Ok(())
}

pub async fn sleep_machine(hub: &Arc<Hub>, machine: MachineId, notice: &str) -> Result<()> {
    let m = hub
        .db()
        .machine(machine)
        .await?
        .ok_or_else(|| anyhow!("no such machine"))?;
    if matches!(
        m.status,
        MachineStatus::Destroyed | MachineStatus::Destroying
    ) {
        bail!("{} is already removed", m.name);
    }
    if m.status == MachineStatus::Asleep {
        return Ok(());
    }
    let provider = hub
        .providers()
        .get(&m.provider)
        .ok_or_else(|| anyhow!("unknown provider {}", m.provider))?;
    if !provider.creates_machines() || !provider.sleeps() {
        bail!(
            "{} machines can't be put to sleep",
            provider.describe().label
        );
    }
    rest(hub, &m, Tell::Stopped(notice), true).await
}

pub async fn sleep_project(hub: &Arc<Hub>, project: ProjectId) -> Result<()> {
    let m = hub
        .db()
        .machines()
        .await?
        .into_iter()
        .filter(|m| {
            m.project == Some(project) && !m.ephemeral && m.status == MachineStatus::Connected
        })
        .max_by_key(|m| m.created_at)
        .ok_or_else(|| anyhow!("this project has no awake machine"))?;
    let provider = hub
        .providers()
        .get(&m.provider)
        .ok_or_else(|| anyhow!("unknown provider {}", m.provider))?;
    if !provider.creates_machines() || !provider.sleeps() {
        anyhow::bail!(
            "{} machines can't be put to sleep",
            provider.describe().label
        );
    }
    hub.set_project_stage(
        project,
        Some("Saving disk & putting machine to sleep…".into()),
    )
    .await;
    let result = rest(
        hub,
        &m,
        Tell::Stopped("The machine was put to sleep. Send a message or press Wake to resume."),
        true,
    )
    .await;
    hub.set_project_stage(project, None).await;
    result
}

pub async fn delete_machine(hub: &Arc<Hub>, machine: MachineId) -> Result<()> {
    let m = hub
        .db()
        .machine(machine)
        .await?
        .ok_or_else(|| anyhow!("no such machine"))?;
    if m.status == MachineStatus::Destroyed {
        anyhow::bail!("{} is already removed", m.name);
    }
    if hub
        .providers()
        .get(&m.provider)
        .is_some_and(|p| !p.creates_machines())
    {
        anyhow::bail!("{} is a paired machine; remove it instead", m.name);
    }
    retire(hub, machine, Tell::Nobody).await
}

pub async fn delete_once_saved(hub: &Arc<Hub>, machine: MachineId) -> Result<Vec<Thread>> {
    if let Some(m) = hub.db().machine(machine).await? {
        let unsaved = hub.save_what_isnt(&m).await?;
        if !unsaved.is_empty() {
            return Ok(unsaved);
        }
    }
    delete_machine(hub, machine).await?;
    Ok(vec![])
}

async fn made_for(hub: &Hub, project: ProjectId) -> Result<Vec<Machine>> {
    let mut machines = hub.db().machines().await?;
    machines.retain(|m| {
        m.project == Some(project)
            && !m.ephemeral
            && hub
                .providers()
                .get(&m.provider)
                .is_some_and(|p| p.creates_machines())
    });
    Ok(machines)
}

pub async fn reset_project(
    hub: &Arc<Hub>,
    project: ProjectId,
    anyway: bool,
) -> Result<Vec<Thread>> {
    let machines = made_for(hub, project).await?;
    let mut unsaved = vec![];
    if !anyway {
        for m in &machines {
            unsaved.extend(hub.save_what_isnt(m).await?);
        }
    }
    if unsaved.is_empty() {
        for m in machines {
            delete_machine(hub, m.id).await?;
        }
    }
    Ok(unsaved)
}

pub async fn delete_with_project(hub: &Arc<Hub>, project: ProjectId) -> Result<()> {
    for m in made_for(hub, project).await? {
        hub.db()
            .move_machine(m.id, MachineStatus::Destroying)
            .await?;
        hub.publish_machine(m.id).await;
        let working = working_on(hub, m.id).await?;
        stop_sessions(hub, m.id).await;
        settle_threads(hub, m.id, &working, Tell::Nobody).await;
        let hub = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = retire(&hub, m.id, Tell::Nobody).await {
                tracing::warn!(machine = %m.name, "couldn't delete a deleted project's machine yet, will try again: {e:#}");
            }
        });
    }
    Ok(())
}

async fn known_refs(hub: &Hub, machines: &[&Machine]) -> Result<HashSet<String>> {
    let mut known = HashSet::new();
    for m in machines {
        if m.status == MachineStatus::Destroyed {
            continue;
        }
        if let Some(r) = hub.db().machine_provider_ref(m.id).await? {
            known.insert(r);
        }
        if let Some(s) = hub.db().machine_sleep_ref(m.id).await? {
            known.insert(s);
        }
    }
    Ok(known)
}

fn cleanup_blocked(hub: &Hub, mine: &[&Machine]) -> bool {
    mine.iter().any(|m| m.status == MachineStatus::Creating)
        || mine.iter().any(|m| {
            m.status != MachineStatus::Destroyed
                && (hub.providers().is_starting(m.id) || hub.going_to_sleep(m.id))
        })
}

async fn known_refs_or_none(hub: &Hub, name: &str, mine: &[&Machine]) -> Option<HashSet<String>> {
    match known_refs(hub, mine).await {
        Ok(known) => Some(known),
        Err(e) => {
            tracing::warn!(
                provider = name,
                "couldn't tell which machines are known, so none will be stopped: {e:#}"
            );
            None
        }
    }
}

async fn unknown_connected(hub: &Hub, mine: &[&Machine]) -> bool {
    for m in mine.iter().filter(|m| hub.runner_connected(m.id)) {
        let known = hub.db().machine_provider_ref(m.id).await;
        if !matches!(known, Ok(Some(_))) {
            tracing::warn!(machine = %m.name, "a connected machine isn't known by its provider's id, so none will be stopped");
            return true;
        }
    }
    false
}

pub async fn orphans(hub: &Arc<Hub>) {
    let names = hub.providers().names();
    futures_util::future::join_all(names.into_iter().map(|name| orphans_at(hub, name))).await;
}

async fn orphans_at(hub: &Arc<Hub>, name: &'static str) {
    let Some(provider) = hub.providers().get(name).filter(|p| p.creates_machines()) else {
        return;
    };
    let Ok(running) = provider.running(hub).await else {
        return;
    };
    let Ok(machines) = hub.db().machines().await else {
        return;
    };
    let mine: Vec<&Machine> = machines.iter().filter(|m| m.provider == name).collect();
    if cleanup_blocked(hub, &mine) {
        return;
    }
    if unknown_connected(hub, &mine).await {
        return;
    }
    let Some(known) = known_refs_or_none(hub, name, &mine).await else {
        return;
    };
    for r in running.into_iter().filter(|r| !known.contains(r)) {
        tracing::warn!(provider = name, machine = %r, "stopping a machine Corra had lost track of");
        if let Err(e) = provider.destroy(hub, &r).await {
            tracing::warn!(provider = name, machine = %r, "couldn't stop it: {e:#}");
        }
    }
}

async fn unused_old(hub: &Hub, m: &Machine, projects: &[Project]) -> Result<bool> {
    let old = !m.ephemeral
        && !matches!(
            m.status,
            MachineStatus::Destroyed | MachineStatus::Destroying
        )
        && hub
            .providers()
            .get(&m.provider)
            .is_some_and(|x| x.creates_machines())
        && m.project
            .and_then(|id| projects.iter().find(|p| p.id == id))
            .is_some_and(|p| !hub.providers().ours(p, m));
    if !old || hub.agent_works_on(m.id).await {
        return Ok(false);
    }
    let mut open = hub.db().threads_on_machine(m.id).await?;
    open.retain(Thread::is_open);
    if open.is_empty() {
        return Ok(true);
    }
    if !hub.db().machine_replaced(m.id).await? {
        return Ok(false);
    }
    let saved = hub.db().sessions_saved_since_their_turn(m.id).await?;
    Ok(open.iter().all(|t| {
        t.status != ThreadStatus::Waiting
            && hub.background(t.id) == Background::default()
            && (t.session_id.is_none() || saved.contains(&t.id))
    }))
}

pub async fn retire_replaced(hub: &Arc<Hub>, project: ProjectId) {
    let (Ok(machines), Ok(projects)) = (hub.db().machines().await, hub.db().projects().await)
    else {
        return;
    };
    for m in machines {
        if m.project != Some(project)
            || !unused_old(hub, &m, &projects).await.unwrap_or(false)
            || hub.holds_files(&m).await
        {
            continue;
        }
        let hub = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = retire(&hub, m.id, Tell::Nobody).await {
                tracing::warn!(machine = %m.name, "couldn't retire an old machine: {e:#}");
            }
        });
    }
}
