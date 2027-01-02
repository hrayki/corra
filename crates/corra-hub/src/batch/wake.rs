use corra_proto::ThreadId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
    Failed,
    Deleted,
    Away,
}

impl Outcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Outcome::Done => "done",
            Outcome::Stopped => "stopped",
            Outcome::Failed => "failed",
            Outcome::Deleted => "deleted",
            Outcome::Away => "away",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "done" => Some(Outcome::Done),
            "stopped" => Some(Outcome::Stopped),
            "failed" => Some(Outcome::Failed),
            "deleted" => Some(Outcome::Deleted),
            "away" => Some(Outcome::Away),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Started,
    Finished(Outcome),
    StopFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub thread: ThreadId,
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeUp {
    Finished,
    FailedEarly,
    AllDone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub outcome: Option<Outcome>,
    pub own_batch: bool,
    pub wake: Option<WakeUp>,
}

pub fn step(batch: &[Member], thread: ThreadId, change: Change) -> Option<Step> {
    let me = batch.iter().find(|m| m.thread == thread)?;
    let reported = batch.iter().all(|m| m.outcome.is_some());
    match change {
        Change::Started => Some(Step {
            outcome: None,
            own_batch: reported && batch.len() > 1,
            wake: None,
        }),
        Change::StopFailed => (me.outcome == Some(Outcome::Stopped)).then_some(Step {
            outcome: None,
            own_batch: false,
            wake: None,
        }),
        Change::Finished(_) if me.outcome.is_some() => None,
        Change::Finished(outcome) => {
            let rest_done = batch
                .iter()
                .filter(|m| m.thread != thread)
                .all(|m| m.outcome.is_some());
            let wake = if rest_done && batch.len() == 1 {
                Some(WakeUp::Finished)
            } else if rest_done {
                Some(WakeUp::AllDone)
            } else if outcome == Outcome::Failed {
                Some(WakeUp::FailedEarly)
            } else {
                None
            };
            Some(Step {
                outcome: Some(outcome),
                own_batch: false,
                wake,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::new_id;

    #[test]
    fn a_thread_retried_after_an_early_error_keeps_the_batch_waiting_for_it() {
        let mut members = [new_id(), new_id()].map(|thread| Member {
            thread,
            outcome: None,
        });
        let mut woke = vec![];
        for (i, change) in [
            (0, Change::Finished(Outcome::Failed)),
            (0, Change::Started),
            (1, Change::Finished(Outcome::Done)),
            (0, Change::Finished(Outcome::Done)),
        ] {
            let s = step(&members, members[i].thread, change).unwrap();
            members[i].outcome = s.outcome;
            woke.push(s.wake);
        }
        assert_eq!(
            woke,
            [Some(WakeUp::FailedEarly), None, None, Some(WakeUp::AllDone)]
        );
    }
}
