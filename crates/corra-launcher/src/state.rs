use std::time::{Duration, Instant};

pub const STALL: Duration = Duration::from_secs(120);
pub const UP_WITHIN: Duration = Duration::from_secs(180);
pub const CEILING: Duration = Duration::from_secs(30 * 60);
pub const STAY_UP: Duration = Duration::from_secs(60);

pub use corra_proto::HubFailure as Failure;
pub use corra_proto::launcher::State;

pub trait Transitions {
    fn start_with(&mut self, newest: &str);
    fn switch(&mut self, to: &str);
    fn confirm(&mut self, version: &str) -> bool;
    fn fail(&mut self, version: &str, reason: String, log: Vec<String>, at: i64) -> bool;
    fn refused(&mut self, version: &str, reason: String, log: Vec<String>, at: i64) -> bool;
    fn saw_schema(&mut self, version: &str, schema: i64);
    fn crosses_schema(&self, from: &str, to: &str) -> Option<(i64, i64)>;
    fn mark_signed(&mut self) -> bool;
    fn keep(&self) -> Vec<String>;
}

impl Transitions for State {
    fn start_with(&mut self, newest: &str) {
        if self.current.is_none() {
            self.current = Some(newest.to_string());
            self.previous = None;
            self.trial = true;
        }
    }

    fn switch(&mut self, to: &str) {
        let from = self.current.take();
        if !self.trial || self.previous.is_none() {
            self.previous = from;
        }
        self.current = Some(to.to_string());
        self.trial = true;
        if self.previous.as_deref() == Some(to) {
            self.previous = None;
        }
    }

    fn confirm(&mut self, version: &str) -> bool {
        if self.current.as_deref() != Some(version) || !self.trial {
            return false;
        }
        self.trial = false;
        self.failed = None;
        true
    }

    fn fail(&mut self, version: &str, reason: String, log: Vec<String>, at: i64) -> bool {
        if self.current.as_deref() != Some(version) || !self.trial {
            return false;
        }
        self.failed = Some(Failure {
            version: version.to_string(),
            reason,
            at,
            log,
            newer_database: false,
        });
        if let Some(p) = self.previous.take() {
            self.current = Some(p);
        }
        self.trial = false;
        true
    }

    fn refused(&mut self, version: &str, reason: String, log: Vec<String>, at: i64) -> bool {
        if self.current.as_deref() != Some(version) {
            return false;
        }
        let left = self
            .failed
            .as_ref()
            .filter(|f| !f.newer_database)
            .map(|f| f.version.clone());
        let back = if self.trial {
            self.previous.take()
        } else {
            left.or(self.previous.take())
        };
        self.failed = Some(Failure {
            version: version.to_string(),
            reason,
            at,
            log,
            newer_database: true,
        });
        self.trial = false;
        self.previous = None;
        match back.filter(|b| b != version) {
            Some(b) => {
                self.current = Some(b);
                true
            }
            None => false,
        }
    }

    fn saw_schema(&mut self, version: &str, schema: i64) {
        self.schemas.insert(version.to_string(), schema);
        let keep = self.keep();
        self.schemas.retain(|v, _| keep.contains(v));
    }

    fn crosses_schema(&self, from: &str, to: &str) -> Option<(i64, i64)> {
        match (self.schemas.get(to), self.schemas.get(from)) {
            (Some(&a), Some(&b)) if a < b => Some((a, b)),
            _ => None,
        }
    }

    fn mark_signed(&mut self) -> bool {
        if self.signed_only {
            return false;
        }
        self.signed_only = true;
        true
    }

    fn keep(&self) -> Vec<String> {
        self.current
            .iter()
            .chain(self.previous.iter())
            .cloned()
            .collect()
    }
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Wait,
    Good,
    Bad(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Health {
    pub version: Option<String>,
    pub schema: Option<i64>,
    pub step: Option<String>,
    pub progress: Option<u64>,
}

pub struct Run {
    started: Instant,
    up: Option<Instant>,
    answered_as: Option<String>,
    step: Option<String>,
    progress: Option<u64>,
    moved: Instant,
}

impl Run {
    pub fn new(now: Instant) -> Run {
        Run {
            started: now,
            up: None,
            answered_as: None,
            step: None,
            progress: None,
            moved: now,
        }
    }

    pub fn is_up(&self) -> bool {
        self.up.is_some()
    }

    pub fn up_for(&self, now: Instant) -> Duration {
        self.up.map(|u| now.duration_since(u)).unwrap_or_default()
    }

    pub fn saw(&mut self, now: Instant, me: &str, h: &Health) -> bool {
        if h.version.as_deref() == Some(me) {
            self.up = Some(now);
            return true;
        }
        self.answered_as = Some(h.version.clone().unwrap_or_default());
        self.step = h.step.clone();
        if h.progress.is_some() && h.progress != self.progress {
            self.progress = h.progress;
            self.moved = now;
        }
        false
    }

    pub fn judge(&self, now: Instant) -> Verdict {
        match self.up {
            Some(u) if now.duration_since(u) >= STAY_UP => return Verdict::Good,
            Some(_) => return Verdict::Wait,
            None => {}
        }
        if now.duration_since(self.started) >= CEILING {
            return Verdict::Bad(format!(
                "it was still starting after {} minutes",
                CEILING.as_secs() / 60
            ));
        }
        let (since, window) = match self.progress {
            Some(_) => (self.moved, STALL),
            None => (self.started, UP_WITHIN),
        };
        if now.duration_since(since) < window {
            return Verdict::Wait;
        }
        let secs = window.as_secs();
        Verdict::Bad(match (self.answered_as.as_deref(), self.step.as_deref()) {
            (None, _) => format!("it didn't answer /healthz for {secs} seconds"),
            (Some(""), Some(step)) => {
                format!("it made no progress for {secs} seconds while {step}")
            }
            (Some(""), None) => format!(
                "it was still starting, or waiting for the storage lease, after {secs} seconds"
            ),
            (Some(v), _) => {
                format!("it answered /healthz as version {v}, not as itself, for {secs} seconds")
            }
        })
    }

    pub fn exited(&self, now: Instant, how: &str) -> String {
        match self.up {
            None => format!(
                "it {how} after {} seconds, before it answered /healthz",
                now.duration_since(self.started).as_secs()
            ),
            Some(u) => format!(
                "it {how} {} seconds after it started answering",
                now.duration_since(u).as_secs()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(current: &str, previous: Option<&str>, trial: bool) -> State {
        State {
            current: Some(current.into()),
            previous: previous.map(Into::into),
            trial,
            ..State::default()
        }
    }

    #[test]
    fn a_first_start_takes_the_newest_on_trial() {
        let mut s = State::default();
        s.start_with("2026.11.26-1200-aaaaaaa");
        assert_eq!(s, st("2026.11.26-1200-aaaaaaa", None, true));
        s.start_with("2026.11.27-1200-bbbbbbb");
        assert_eq!(s.current.as_deref(), Some("2026.11.26-1200-aaaaaaa"));
    }

    #[test]
    fn an_update_remembers_the_version_it_replaced() {
        let mut s = st("a", None, false);
        s.switch("b");
        assert_eq!(s, st("b", Some("a"), true));
        assert!(s.confirm("b"));
        assert_eq!(s, st("b", Some("a"), false));
    }

    #[test]
    fn switching_again_mid_trial_keeps_the_last_good_version() {
        let mut s = st("a", None, false);
        s.switch("b");
        s.switch("c");
        assert_eq!(s, st("c", Some("a"), true));
        s.switch("a");
        assert_eq!(s, st("a", None, true));
    }

    #[test]
    fn a_failed_trial_goes_back_and_says_why() {
        let mut s = st("b", Some("a"), true);
        assert!(s.fail("b", "it exited".into(), vec!["boom".into()], 7));
        assert_eq!(s.current.as_deref(), Some("a"));
        assert_eq!(s.previous, None);
        assert!(!s.trial);
        let f = s.failed.clone().unwrap();
        assert_eq!(
            (f.version.as_str(), f.reason.as_str(), f.at),
            ("b", "it exited", 7)
        );
        assert_eq!(f.log, vec!["boom".to_string()]);
        assert!(!s.fail("a", "again".into(), vec![], 8));
        assert_eq!(s.current.as_deref(), Some("a"));
    }

    #[test]
    fn a_failed_first_version_stays_with_nothing_to_go_back_to() {
        let mut s = st("a", None, true);
        assert!(s.fail("a", "it exited".into(), vec![], 1));
        assert_eq!(s.current.as_deref(), Some("a"));
        assert!(!s.trial);
        assert!(s.failed.is_some());
    }

    #[test]
    fn only_the_version_on_trial_is_confirmed_or_failed() {
        let mut s = st("b", Some("a"), true);
        assert!(!s.confirm("a"));
        assert!(!s.fail("a", "x".into(), vec![], 1));
        assert_eq!(s, st("b", Some("a"), true));
    }

    #[test]
    fn a_confirmed_update_clears_the_old_failure() {
        let mut s = st("a", None, false);
        s.failed = Some(Failure {
            version: "b".into(),
            reason: "x".into(),
            at: 1,
            log: vec![],
            newer_database: false,
        });
        s.switch("c");
        assert!(s.failed.is_some());
        s.confirm("c");
        assert_eq!(s.failed, None);
    }

    #[test]
    fn an_update_during_the_first_trial_can_still_go_back() {
        let mut s = State::default();
        s.start_with("a");
        s.switch("b");
        assert_eq!(s, st("b", Some("a"), true));
        assert!(s.fail("b", "it exited".into(), vec![], 1));
        assert_eq!(s.current.as_deref(), Some("a"));
    }

    #[test]
    fn a_rollback_the_database_refuses_returns_to_the_newer_version() {
        let mut s = st("b", Some("a"), false);
        s.switch("a");
        assert_eq!(s, st("a", Some("b"), true));
        assert!(s.refused("a", "newer database".into(), vec![], 1));
        assert_eq!(
            (s.current.as_deref(), s.previous.as_deref(), s.trial),
            (Some("b"), None, false)
        );
        let f = s.failed.clone().unwrap();
        assert!(f.newer_database && f.version == "a");
    }

    #[test]
    fn an_old_version_left_after_a_failed_update_returns_to_the_update() {
        let mut s = st("b", Some("a"), true);
        assert!(s.fail(
            "b",
            "it exited 30 seconds after it started answering".into(),
            vec![],
            1
        ));
        assert_eq!(s.current.as_deref(), Some("a"));
        assert!(s.refused("a", "newer database".into(), vec![], 2));
        assert_eq!((s.current.as_deref(), s.trial), (Some("b"), false));
        assert!(!s.refused("b", "newer database".into(), vec![], 3));
        assert_eq!(s.current.as_deref(), Some("b"));
        assert!(!s.refused("b", "newer database".into(), vec![], 4));
        assert_eq!(s.current.as_deref(), Some("b"));
    }

    #[test]
    fn a_rollback_across_a_schema_change_is_known_before_it_is_tried() {
        let mut s = st("a", None, false);
        s.saw_schema("a", 13);
        s.switch("b");
        s.saw_schema("b", 14);
        s.confirm("b");
        assert_eq!(s.crosses_schema("b", "a"), Some((13, 14)));
        assert_eq!(s.crosses_schema("a", "b"), None);
        assert_eq!(s.crosses_schema("b", "unknown"), None);
        s.switch("c");
        s.saw_schema("c", 14);
        s.confirm("c");
        assert_eq!(s.schemas.keys().collect::<Vec<_>>(), vec!["b", "c"]);
        assert_eq!(s.crosses_schema("c", "b"), None);
    }

    #[test]
    fn old_or_partial_state_files_still_load() {
        let s: State = serde_json::from_str("{}").unwrap();
        assert_eq!(s, State::default());
        let s: State = serde_json::from_str(r#"{"current":"a","extra":1}"#).unwrap();
        assert_eq!(s.current.as_deref(), Some("a"));
    }

    #[test]
    fn the_rollback_rule() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut r = Run::new(t0);
        assert_eq!(r.judge(at(10)), Verdict::Wait);
        assert!(matches!(r.judge(t0 + UP_WITHIN), Verdict::Bad(m) if m.contains("didn't answer")));
        r.saw(at(1), "me", &Health::default());
        assert!(matches!(r.judge(t0 + UP_WITHIN), Verdict::Bad(m) if m.contains("still starting")));
        r.saw(
            at(2),
            "me",
            &Health {
                version: Some("other".into()),
                ..Health::default()
            },
        );
        assert!(
            matches!(r.judge(t0 + UP_WITHIN), Verdict::Bad(m) if m.contains("as version other"))
        );
        assert!(r.saw(
            at(20),
            "me",
            &Health {
                version: Some("me".into()),
                ..Health::default()
            }
        ));
        assert_eq!(r.judge(at(70)), Verdict::Wait);
        assert_eq!(r.judge(at(20) + STAY_UP), Verdict::Good);
        let why = r.exited(at(50), "exited with status 1");
        assert_eq!(
            why,
            "it exited with status 1 30 seconds after it started answering"
        );
        let early = Run::new(t0).exited(at(2), "was killed by signal 9");
        assert!(early.contains("before it answered"));
    }

    fn starting(step: &str, progress: u64) -> Health {
        Health {
            step: Some(step.into()),
            progress: Some(progress),
            ..Health::default()
        }
    }

    #[test]
    fn a_hub_that_keeps_reporting_progress_is_kept_past_the_old_three_minutes() {
        let t0 = Instant::now();
        let mut r = Run::new(t0);
        for s in (0..=600).step_by(10) {
            let now = t0 + Duration::from_secs(s);
            r.saw(now, "me", &starting("opening the database", s));
            assert_eq!(r.judge(now + STALL - Duration::from_secs(1)), Verdict::Wait);
        }
        let ready = t0 + Duration::from_secs(605);
        assert!(r.saw(
            ready,
            "me",
            &Health {
                version: Some("me".into()),
                ..Health::default()
            }
        ));
        assert_eq!(r.judge(ready + STAY_UP), Verdict::Good);
    }

    #[test]
    fn a_hub_that_stops_reporting_progress_is_rolled_back() {
        let t0 = Instant::now();
        let mut r = Run::new(t0);
        for s in 0..=40 {
            r.saw(
                t0 + Duration::from_secs(s),
                "me",
                &starting("opening the database", s / 10),
            );
        }
        let last_move = t0 + Duration::from_secs(40);
        assert_eq!(
            r.judge(last_move + STALL - Duration::from_secs(1)),
            Verdict::Wait
        );
        assert!(matches!(
            r.judge(last_move + STALL),
            Verdict::Bad(m) if m == "it made no progress for 120 seconds while opening the database"
        ));
    }

    #[test]
    fn a_hub_that_reports_no_progress_still_gets_three_minutes() {
        let t0 = Instant::now();
        let mut r = Run::new(t0);
        r.saw(t0, "me", &Health::default());
        assert_eq!(r.judge(t0 + Duration::from_secs(170)), Verdict::Wait);
        assert!(matches!(
            r.judge(t0 + UP_WITHIN),
            Verdict::Bad(m) if m.contains("180 seconds")
        ));
    }

    #[test]
    fn a_hub_that_never_finishes_starting_is_rolled_back_however_it_moves() {
        let t0 = Instant::now();
        let mut r = Run::new(t0);
        let mut s = 0;
        while Duration::from_secs(s) < CEILING {
            r.saw(
                t0 + Duration::from_secs(s),
                "me",
                &starting("opening the database", s),
            );
            assert_eq!(r.judge(t0 + Duration::from_secs(s)), Verdict::Wait);
            s += 10;
        }
        assert!(matches!(
            r.judge(t0 + CEILING),
            Verdict::Bad(m) if m == "it was still starting after 30 minutes"
        ));
    }
}
