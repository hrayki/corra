use std::time::Duration;

pub const UNIT: u64 = 64 << 10;
const FLOOR: f64 = 2.0;
const TOLERANCE: f64 = 1.5;
const MIN_WINDOW: usize = 4;
const RISE: f64 = 1.02;
const PROBE_AFTER: usize = 8;
const SIZES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Throttled,
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub began: Duration,
    pub ended: Duration,
    pub bytes: u64,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Default)]
struct Tally {
    done: usize,
    units: f64,
    cost: f64,
}

#[derive(Default)]
struct Window {
    began: Duration,
    done: usize,
    sizes: [Tally; SIZES],
    peak: usize,
}

pub struct Limit {
    most: usize,
    budget: u64,
    limit: f64,
    best: [Option<f64>; SIZES],
    window: Window,
    last_rate: Option<f64>,
    flat: usize,
    cut_at: Option<Duration>,
}

fn size_of(bytes: u64) -> usize {
    (bytes.div_ceil(UNIT).max(1).ilog2() as usize).min(SIZES - 1)
}

impl Limit {
    pub fn new(most: usize, budget: u64) -> Limit {
        Limit {
            most: most.max(1),
            budget,
            limit: FLOOR.min(most.max(1) as f64),
            best: [None; SIZES],
            window: Window::default(),
            last_rate: None,
            flat: 0,
            cut_at: None,
        }
    }

    pub fn most(&self) -> usize {
        self.most
    }

    pub fn allowed(&self) -> usize {
        (self.limit as usize).clamp(1, self.most)
    }

    fn at_floor(&self) -> bool {
        self.limit <= FLOOR.min(self.most as f64)
    }

    pub fn charge(&self, bytes: u64) -> u64 {
        bytes.min(self.budget / 2)
    }

    pub fn admits(&self, in_flight: usize, held: u64, charge: u64) -> bool {
        in_flight < self.allowed() && held + charge <= self.budget
    }

    pub fn started(&mut self, in_flight: usize) {
        self.window.peak = self.window.peak.max(in_flight);
    }

    pub fn finished(&mut self, s: Sample, strained: bool) {
        let fresh = self.cut_at.is_none_or(|at| s.began > at);
        match s.outcome {
            Outcome::Throttled if fresh => return self.cut(s.ended, 0.5),
            Outcome::Failed if fresh => return self.cut(s.ended, 0.75),
            Outcome::Throttled | Outcome::Failed => return,
            Outcome::Done => {}
        }
        if strained && fresh {
            return self.cut(s.ended, 0.75);
        }
        let units = s.bytes.max(UNIT) as f64 / UNIT as f64;
        let w = &mut self.window;
        w.done += 1;
        let tally = &mut w.sizes[size_of(s.bytes)];
        tally.done += 1;
        tally.units += units;
        tally.cost += s.ended.saturating_sub(s.began).as_secs_f64() / units;
        if w.done >= self.allowed().max(MIN_WINDOW) {
            self.judge(s.ended);
        }
    }

    fn cut(&mut self, now: Duration, by: f64) {
        self.limit = (self.limit * by).max(FLOOR);
        self.cut_at = Some(now);
        self.last_rate = None;
        self.window = Window {
            began: now,
            ..Window::default()
        };
    }

    fn judge(&mut self, now: Duration) {
        let w = std::mem::replace(
            &mut self.window,
            Window {
                began: now,
                ..Window::default()
            },
        );
        let at_floor = self.at_floor();
        let (mut slowness, mut work) = (0.0, 0.0);
        for (tally, best) in w.sizes.iter().zip(&mut self.best) {
            if tally.done == 0 {
                continue;
            }
            let latency = tally.cost / tally.done as f64;
            let quickest = match *best {
                Some(b) if !at_floor => b.min(latency),
                _ => latency,
            };
            *best = Some(quickest);
            slowness += tally.done as f64 * latency / quickest.max(f64::MIN_POSITIVE);
            work += tally.units * quickest;
        }
        let gradient = (TOLERANCE * w.done as f64 / slowness).min(1.0);
        if gradient < 1.0 {
            self.limit = (self.limit * gradient.max(0.5)).max(FLOOR);
            self.cut_at = Some(now);
            self.last_rate = None;
            return;
        }
        let rate = work / now.saturating_sub(w.began).as_secs_f64().max(1e-6);
        let binding = w.peak >= self.allowed();
        let rose = self.last_rate.is_none_or(|r| rate > r * RISE);
        if binding && (rose || self.flat >= PROBE_AFTER) {
            self.limit = (self.limit + self.limit.sqrt().max(1.0)).min(self.most as f64);
            self.flat = 0;
        } else {
            self.flat += 1;
        }
        self.last_rate = Some(rate);
    }
}

#[cfg(test)]
mod tests;
