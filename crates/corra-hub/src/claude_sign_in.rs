use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use corra_proto::*;
use tokio::time::Instant;

pub const TOKEN: &str = "claude.token";
pub const URL_WAIT: Duration = Duration::from_secs(75);
pub const TOKEN_WAIT: Duration = Duration::from_secs(100);
pub const STOP_WAIT: Duration = Duration::from_secs(5);
pub const UPDATE_WAIT: Duration = Duration::from_secs(3 * 60);
pub const LIFETIME: Duration = Duration::from_secs(15 * 60);
pub const GRACE: Duration = Duration::from_secs(5 * 60);
pub const KEEP_AWAKE: Duration = Duration::from_secs(30);
pub const TIMED_OUT: &str = "The sign-in timed out. Start it again.";

pub struct Candidate {
    pub machine: Machine,
    pub awake: bool,
    pub current: bool,
    pub cloud: bool,
}

pub enum Pick {
    Ready(Machine),
    Wake(Machine),
}

pub enum Unavailable {
    Updating { machine: MachineId, name: String },
    Nothing,
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Unavailable::Updating { name, .. } => {
                write!(f, "{name} is updating Corra's runner. Try again in a minute.")
            }
            Unavailable::Nothing => f.write_str(
                "No machine can run the sign-in: none with Claude Code is awake, and none can be woken. Paste a token instead.",
            ),
        }
    }
}

pub fn can_run(m: &Machine) -> bool {
    !m.ephemeral
        && m.status != MachineStatus::Destroyed
        && m.info.as_ref().is_some_and(|i| {
            i.agents
                .iter()
                .any(|a| a.kind == AgentKind::Claude && a.version.is_some())
        })
}

pub fn choose(candidates: Vec<Candidate>) -> Result<Pick, Unavailable> {
    let seen = |m: &Machine| m.last_seen.unwrap_or(m.created_at);
    let (awake, asleep): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|c| c.awake);
    let (current, old): (Vec<_>, Vec<_>) = awake.into_iter().partition(|c| c.current);
    if let Some(c) = current
        .into_iter()
        .max_by_key(|c| (c.cloud, seen(&c.machine)))
    {
        return Ok(Pick::Ready(c.machine));
    }
    let wakeable = asleep.into_iter().filter(|c| {
        c.cloud && c.machine.status == MachineStatus::Asleep && c.machine.project.is_some()
    });
    if let Some(c) = wakeable.max_by_key(|c| (c.current, seen(&c.machine))) {
        return Ok(Pick::Wake(c.machine));
    }
    Err(old
        .into_iter()
        .max_by_key(|c| seen(&c.machine))
        .map_or(Unavailable::Nothing, |c| Unavailable::Updating {
            machine: c.machine.id,
            name: c.machine.name,
        }))
}

#[derive(Default)]
pub struct ClaudeSignIns(Mutex<Now>);

struct Now {
    view: ClaudeSignIn,
    run: Option<Run>,
    apps: HashMap<String, usize>,
}

impl Default for Now {
    fn default() -> Self {
        Now {
            view: ClaudeSignIn::Idle { error: None },
            run: None,
            apps: HashMap::new(),
        }
    }
}

struct Run {
    id: String,
    machine: MachineId,
    owner: Option<String>,
    away_since: Option<Instant>,
    task: Option<tokio::task::AbortHandle>,
}

pub struct Ended {
    pub id: String,
    pub machine: MachineId,
}

impl Run {
    fn ended(self) -> Ended {
        if let Some(task) = self.task {
            task.abort();
        }
        Ended {
            id: self.id,
            machine: self.machine,
        }
    }
}

impl ClaudeSignIns {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.0.lock().unwrap()
    }

    pub fn view(&self) -> ClaudeSignIn {
        self.now().view.clone()
    }

    pub fn failed(&self, error: String) -> ClaudeSignIn {
        let view = ClaudeSignIn::Idle { error: Some(error) };
        self.now().view = view.clone();
        view
    }

    pub fn begin(
        &self,
        id: &str,
        machine: MachineId,
        asleep: bool,
        owner: Option<String>,
    ) -> (ClaudeSignIn, Option<Ended>) {
        let view = if asleep {
            ClaudeSignIn::Waking { machine }
        } else {
            ClaudeSignIn::Starting { machine }
        };
        let mut now = self.now();
        let away = owner
            .as_ref()
            .is_some_and(|o| now.apps.get(o).is_none_or(|n| *n == 0));
        now.view = view.clone();
        let replaced = now.run.replace(Run {
            id: id.to_string(),
            machine,
            owner,
            away_since: away.then(Instant::now),
            task: None,
        });
        (view, replaced.map(Run::ended))
    }

    pub fn runs_in(&self, id: &str, task: tokio::task::AbortHandle) {
        let mut now = self.now();
        match now.run.as_mut().filter(|r| r.id == id) {
            Some(run) => run.task = Some(task),
            None => task.abort(),
        }
    }

    pub fn current(&self, id: &str) -> bool {
        self.now().run.as_ref().is_some_and(|r| r.id == id)
    }

    pub fn advance(&self, id: &str, view: &ClaudeSignIn) -> bool {
        let mut now = self.now();
        if !now.run.as_ref().is_some_and(|r| r.id == id) {
            return false;
        }
        if matches!(view, ClaudeSignIn::Idle { .. }) {
            now.run = None;
        }
        now.view = view.clone();
        true
    }

    pub fn waiting(&self) -> Option<(String, MachineId)> {
        let now = self.now();
        match (&now.view, &now.run) {
            (ClaudeSignIn::Waiting { .. }, Some(run)) => Some((run.id.clone(), run.machine)),
            _ => None,
        }
    }

    pub fn end(&self, id: Option<&str>, error: Option<&str>) -> Option<Ended> {
        let mut now = self.now();
        if id.is_some_and(|id| !now.run.as_ref().is_some_and(|r| r.id == id)) {
            return None;
        }
        let run = now.run.take()?;
        now.view = ClaudeSignIn::Idle {
            error: error.map(String::from),
        };
        Some(run.ended())
    }

    pub fn joined(&self, app: &str) {
        let mut now = self.now();
        *now.apps.entry(app.to_string()).or_default() += 1;
        if let Some(run) = now.run.as_mut().filter(|r| r.owner.as_deref() == Some(app)) {
            run.away_since = None;
        }
    }

    pub fn left(&self, app: &str) {
        let mut now = self.now();
        if let Some(n) = now.apps.get_mut(app)
            && *n > 1
        {
            *n -= 1;
            return;
        }
        now.apps.remove(app);
        if let Some(run) = now.run.as_mut().filter(|r| r.owner.as_deref() == Some(app)) {
            run.away_since = Some(Instant::now());
        }
    }

    pub fn abandoned(&self, id: &str) -> bool {
        self.now()
            .run
            .as_ref()
            .is_some_and(|r| r.id == id && r.away_since.is_some_and(|t| t.elapsed() >= GRACE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(name: &str, last_seen: i64) -> Machine {
        serde_json::from_value(serde_json::json!({
            "id": new_id(), "name": name, "provider": "modal", "project": new_id(), "size": "",
            "status": "connected", "created_at": 0, "last_seen": last_seen, "update_pending": false,
            "sleeping": false, "ephemeral": false, "use_hub_logins": true, "apply_setup": true,
        }))
        .unwrap()
    }

    fn picked(candidates: Vec<Candidate>) -> String {
        match choose(candidates) {
            Ok(Pick::Ready(m)) => format!("run on {}", m.name),
            Ok(Pick::Wake(m)) => format!("wake {}", m.name),
            Err(e) => e.to_string(),
        }
    }

    fn awake(name: &str, seen: i64, current: bool) -> Candidate {
        Candidate {
            machine: machine(name, seen),
            awake: true,
            current,
            cloud: true,
        }
    }

    fn asleep(name: &str, seen: i64) -> Candidate {
        let mut machine = machine(name, seen);
        machine.status = MachineStatus::Asleep;
        Candidate {
            machine,
            awake: false,
            current: true,
            cloud: true,
        }
    }

    #[test]
    fn a_runner_on_the_old_build_is_passed_over_for_a_current_or_a_sleeping_one() {
        assert_eq!(
            picked(vec![awake("busy", 9, false), awake("api", 1, true)]),
            "run on api"
        );
        assert_eq!(
            picked(vec![awake("busy", 9, false), asleep("docs", 1)]),
            "wake docs"
        );
        assert_eq!(
            picked(vec![awake("busy", 9, false)]),
            "busy is updating Corra's runner. Try again in a minute."
        );
        assert!(picked(vec![]).starts_with("No machine can run the sign-in"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_in_outlives_its_app_dropping_away_for_less_than_the_grace() {
        let s = ClaudeSignIns::default();
        let m = new_id();
        s.joined("phone");
        s.joined("phone");
        s.begin("one", m, false, Some("phone".into()));
        s.left("phone");
        tokio::time::advance(GRACE * 2).await;
        assert!(
            !s.abandoned("one"),
            "another socket of the same app is still there"
        );
        s.left("phone");
        tokio::time::advance(GRACE / 2).await;
        s.joined("phone");
        tokio::time::advance(GRACE).await;
        assert!(!s.abandoned("one"), "the app came back in time");
        s.left("phone");
        tokio::time::advance(GRACE).await;
        assert!(s.abandoned("one"));
        assert!(s.end(Some("one"), Some(TIMED_OUT)).is_some());
        assert!(matches!(s.view(), ClaudeSignIn::Idle { error: Some(e) } if e == TIMED_OUT));
    }

    #[test]
    fn a_second_start_hands_back_the_first_run_to_stop() {
        let s = ClaudeSignIns::default();
        let (m1, m2) = (new_id(), new_id());
        assert!(s.begin("one", m1, false, None).1.is_none());
        let (_, replaced) = s.begin("two", m2, false, None);
        assert!(matches!(replaced, Some(Ended { id, machine }) if id == "one" && machine == m1));
        assert!(!s.current("one") && s.current("two"));
        assert!(
            s.end(Some("one"), None).is_none(),
            "a late timer for the first run ends nothing"
        );
        assert!(s.current("two"));
    }
}
