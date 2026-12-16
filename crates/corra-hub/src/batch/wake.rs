use corra_proto::ThreadId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
    Failed,
    Deleted,
}

impl Outcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Outcome::Done => "done",
            Outcome::Stopped => "stopped",
            Outcome::Failed => "failed",
            Outcome::Deleted => "deleted",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "done" => Some(Outcome::Done),
            "stopped" => Some(Outcome::Stopped),
            "failed" => Some(Outcome::Failed),
            "deleted" => Some(Outcome::Deleted),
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

    struct Batch {
        members: Vec<Member>,
        batch_of: Vec<usize>,
        woke: Vec<(usize, WakeUp)>,
    }

    impl Batch {
        fn new(n: usize) -> Self {
            Batch {
                members: (0..n)
                    .map(|_| Member {
                        thread: new_id(),
                        outcome: None,
                    })
                    .collect(),
                batch_of: vec![0; n],
                woke: vec![],
            }
        }

        fn apply(&mut self, i: usize, change: Change) -> Option<Step> {
            let mine: Vec<Member> = (0..self.members.len())
                .filter(|&j| self.batch_of[j] == self.batch_of[i])
                .map(|j| self.members[j].clone())
                .collect();
            let s = step(&mine, self.members[i].thread, change)?;
            self.members[i].outcome = s.outcome;
            if let Some(w) = s.wake {
                self.woke.push((i, w));
            }
            if s.own_batch {
                self.batch_of[i] = self.batch_of.iter().max().unwrap() + 1;
            }
            Some(s)
        }
    }

    #[test]
    fn a_batch_wakes_once_when_its_last_thread_ends() {
        let mut b = Batch::new(3);
        b.apply(0, Change::Started);
        b.apply(2, Change::Finished(Outcome::Done));
        b.apply(0, Change::Finished(Outcome::Stopped));
        assert!(b.woke.is_empty());
        b.apply(1, Change::Finished(Outcome::Done));
        assert_eq!(b.woke, [(1, WakeUp::AllDone)]);
        assert_eq!(b.apply(1, Change::Finished(Outcome::Done)), None);
        assert_eq!(b.woke.len(), 1);
    }

    #[test]
    fn an_error_wakes_early_and_the_batch_still_wakes_when_it_ends() {
        let mut b = Batch::new(3);
        b.apply(1, Change::Finished(Outcome::Failed));
        assert_eq!(b.woke, [(1, WakeUp::FailedEarly)]);
        b.apply(0, Change::Finished(Outcome::Done));
        b.apply(2, Change::Finished(Outcome::Failed));
        assert_eq!(b.woke, [(1, WakeUp::FailedEarly), (2, WakeUp::AllDone)]);
    }

    #[test]
    fn a_thread_retried_after_an_early_error_keeps_the_batch_waiting_for_it() {
        let mut b = Batch::new(2);
        b.apply(0, Change::Finished(Outcome::Failed));
        b.apply(0, Change::Started);
        b.apply(1, Change::Finished(Outcome::Done));
        assert_eq!(b.woke, [(0, WakeUp::FailedEarly)]);
        b.apply(0, Change::Finished(Outcome::Done));
        assert_eq!(b.woke, [(0, WakeUp::FailedEarly), (0, WakeUp::AllDone)]);
    }

    #[test]
    fn a_thread_that_starts_again_after_its_batch_reported_reports_on_its_own() {
        let mut b = Batch::new(2);
        b.apply(0, Change::Finished(Outcome::Done));
        b.apply(1, Change::Finished(Outcome::Done));
        let s = b.apply(1, Change::Started).unwrap();
        assert!(s.own_batch);
        b.apply(1, Change::Finished(Outcome::Done));
        assert_eq!(b.woke, [(1, WakeUp::AllDone), (1, WakeUp::Finished)]);
    }

    #[test]
    fn a_thread_its_waiter_stopped_is_already_finished_when_its_turn_ends() {
        let mut b = Batch::new(2);
        b.members[0].outcome = Some(Outcome::Stopped);
        assert_eq!(b.apply(0, Change::Finished(Outcome::Stopped)), None);
        b.apply(1, Change::Finished(Outcome::Done));
        assert_eq!(b.woke, [(1, WakeUp::AllDone)]);
    }

    #[test]
    fn a_thread_outside_the_batch_changes_nothing() {
        let b = Batch::new(2);
        assert_eq!(
            step(&b.members, new_id(), Change::Finished(Outcome::Done)),
            None
        );
    }
}
