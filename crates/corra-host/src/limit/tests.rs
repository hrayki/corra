use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::time::Duration;

use super::*;

struct Link {
    rtt: f64,
    bytes_per_sec: f64,
    throttles_above: usize,
    throttles_after: usize,
}

impl Link {
    fn new(rtt_ms: u64, mb_per_sec: f64) -> Link {
        Link {
            rtt: rtt_ms as f64 / 1000.0,
            bytes_per_sec: mb_per_sec * 1e6,
            throttles_above: usize::MAX,
            throttles_after: 0,
        }
    }
}

#[derive(Default)]
struct Run {
    secs: f64,
    moved: u64,
    asked: usize,
    throttled: usize,
    peak_in_flight: usize,
    peak_held: u64,
    allowed: Vec<usize>,
    latencies: Vec<f64>,
}

impl Run {
    fn mb_per_sec(&self) -> f64 {
        self.moved as f64 / self.secs / 1e6
    }

    fn settled(&self) -> usize {
        let mut late = self.allowed[self.allowed.len() / 2..].to_vec();
        late.sort_unstable();
        late[late.len() / 2]
    }

    fn median_latency(&self) -> f64 {
        let mut l = self.latencies[self.latencies.len() / 2..].to_vec();
        l.sort_by(f64::total_cmp);
        l[l.len() / 2]
    }
}

fn secs(d: f64) -> Duration {
    Duration::from_secs_f64(d)
}

fn simulate(
    link: &Link,
    mut limit: Limit,
    jobs: usize,
    size: impl Fn(usize) -> u64,
    strained: impl Fn(usize) -> bool,
) -> Run {
    let mut run = Run::default();
    let mut queue: BinaryHeap<Reverse<(u64, usize, u64)>> = BinaryHeap::new();
    let mut began = Vec::new();
    let mut outcomes = Vec::new();
    let (mut now, mut pipe_free) = (0.0_f64, 0.0_f64);
    let (mut left, mut in_flight, mut held) = (jobs, 0usize, 0u64);
    while left > 0 || in_flight > 0 {
        while left > 0 && limit.admits(in_flight, held, limit.charge(size(began.len()))) {
            let size = size(began.len());
            left -= 1;
            in_flight += 1;
            held += limit.charge(size);
            limit.started(in_flight);
            run.asked += 1;
            run.peak_in_flight = run.peak_in_flight.max(in_flight);
            run.peak_held = run.peak_held.max(held);
            let id = began.len();
            began.push(now);
            let (done, outcome) =
                if in_flight > link.throttles_above && run.asked > link.throttles_after {
                    (now + link.rtt, Outcome::Throttled)
                } else {
                    let from = pipe_free.max(now);
                    pipe_free = from + size as f64 / link.bytes_per_sec;
                    (pipe_free + link.rtt, Outcome::Done)
                };
            outcomes.push(outcome);
            queue.push(Reverse(((done * 1e9) as u64, id, size)));
        }
        let Reverse((done, id, bytes)) = queue.pop().unwrap();
        now = done as f64 / 1e9;
        let strain = strained(in_flight);
        in_flight -= 1;
        held -= limit.charge(bytes);
        let outcome = outcomes[id];
        match outcome {
            Outcome::Done => {
                run.moved += bytes;
                run.latencies.push(now - began[id]);
            }
            Outcome::Throttled => {
                run.throttled += 1;
                left += 1;
            }
            Outcome::Failed => left += 1,
        }
        limit.finished(
            Sample {
                began: secs(began[id]),
                ended: secs(now),
                bytes,
                outcome,
            },
            strain,
        );
        run.allowed.push(limit.allowed());
    }
    run.secs = now;
    run
}

const MIB: u64 = 1 << 20;

fn calm(_: usize) -> bool {
    false
}

#[test]
fn it_climbs_to_fill_a_fast_link_far_past_four_at_once() {
    let link = Link::new(200, 200.0);
    let run = simulate(&link, Limit::new(256, 32 * MIB), 20_000, |_| UNIT, calm);
    let four = simulate(&link, Limit::new(4, 32 * MIB), 20_000, |_| UNIT, calm);
    assert!(run.settled() >= 128, "settled on {}", run.settled());
    assert!(
        run.mb_per_sec() > 20.0 * four.mb_per_sec(),
        "{:.1} MB/s against {:.1} MB/s four at a time",
        run.mb_per_sec(),
        four.mb_per_sec()
    );
}

#[test]
fn it_settles_on_a_slow_link_without_queueing_behind_itself() {
    let link = Link::new(50, 1.0);
    let run = simulate(&link, Limit::new(256, 32 * MIB), 1_000, |_| UNIT, calm);
    let alone = 0.05 + UNIT as f64 / 1e6;
    assert!(run.settled() <= 4, "settled on {}", run.settled());
    assert!(run.mb_per_sec() > 0.8, "{:.2} MB/s", run.mb_per_sec());
    assert!(
        run.median_latency() < 2.5 * alone,
        "{:.3} s a request against {alone:.3} s alone",
        run.median_latency()
    );
}

#[test]
fn it_backs_off_when_the_bucket_starts_throttling() {
    let mut link = Link::new(100, 500.0);
    link.throttles_above = 16;
    link.throttles_after = 5_000;
    let run = simulate(&link, Limit::new(256, 32 * MIB), 30_000, |_| UNIT, calm);
    assert!(
        run.allowed[4_000] >= 64,
        "only {} before",
        run.allowed[4_000]
    );
    assert!(run.settled() <= 24, "settled on {}", run.settled());
    assert!(
        run.throttled * 3 < run.asked,
        "{} of {} requests throttled",
        run.throttled,
        run.asked
    );
}

#[test]
fn it_backs_off_when_the_host_struggles() {
    let link = Link::new(200, 200.0);
    let run = simulate(
        &link,
        Limit::new(256, 32 * MIB),
        20_000,
        |_| UNIT,
        |n| n > 8,
    );
    assert!(run.settled() <= 12, "settled on {}", run.settled());
}

#[test]
fn it_keeps_what_is_in_flight_within_the_memory_budget() {
    let link = Link::new(200, 200.0);
    let run = simulate(&link, Limit::new(256, 16 * MIB), 500, |_| 4 * MIB, calm);
    assert!(
        run.peak_held <= 16 * MIB,
        "held {} MiB",
        run.peak_held / MIB
    );
    assert_eq!(run.moved, 500 * 4 * MIB);
}

fn shuffled(i: usize, seed: u64) -> u64 {
    let mut z = (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ seed.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[test]
fn small_transfers_among_large_ones_dont_hold_it_back() {
    let link = Link::new(150, 100.0);
    let slowest = (0..40)
        .map(|seed| {
            let half = |i| {
                if shuffled(i, seed).is_multiple_of(2) {
                    20 << 10
                } else {
                    MIB
                }
            };
            simulate(&link, Limit::new(256, 512 * MIB), 1_000, half, calm).secs
        })
        .fold(0.0, f64::max);
    assert!(slowest < 10.0, "{slowest:.1} s at worst");
}

#[test]
fn it_climbs_for_requests_that_carry_nothing() {
    let link = Link::new(100, 100.0);
    let run = simulate(&link, Limit::new(256, 32 * MIB), 960, |_| 0, calm);
    assert!(run.secs < 4.0, "{:.1} s", run.secs);
}
