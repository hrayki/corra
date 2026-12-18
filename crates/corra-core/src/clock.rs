use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hlc {
    pub wall: i64,
    pub count: u32,
    pub node: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseHlcError(String);

impl fmt::Display for ParseHlcError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ParseHlcError {}

impl fmt::Display for Hlc {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:013}.{:06}.{}", self.wall, self.count, self.node)
    }
}

impl FromStr for Hlc {
    type Err = ParseHlcError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split('.');
        let wall = parts
            .next()
            .ok_or_else(|| ParseHlcError("missing wall time".into()))?;
        let count = parts
            .next()
            .ok_or_else(|| ParseHlcError("missing counter".into()))?;
        let node = parts
            .next()
            .ok_or_else(|| ParseHlcError("missing node".into()))?;
        if parts.next().is_some() {
            return Err(ParseHlcError("too many parts".into()));
        }
        if wall.len() != 13 || !wall.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ParseHlcError("malformed wall time".into()));
        }
        if count.len() != 6 || !count.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ParseHlcError("malformed counter".into()));
        }
        if node.is_empty() {
            return Err(ParseHlcError("missing node".into()));
        }
        let wall = wall
            .parse()
            .map_err(|_| ParseHlcError("malformed wall time".into()))?;
        let count = count
            .parse()
            .map_err(|_| ParseHlcError("malformed counter".into()))?;
        Ok(Hlc {
            wall,
            count,
            node: node.to_string(),
        })
    }
}

#[derive(Clone)]
pub struct Clock {
    node: String,
    last: Arc<Mutex<Option<Hlc>>>,
}

impl Clock {
    pub fn new(node: impl Into<String>) -> Self {
        Clock {
            node: node.into(),
            last: Arc::new(Mutex::new(None)),
        }
    }

    pub fn now(&self, wall_ms: i64) -> Hlc {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let next = match last.as_ref() {
            None => Hlc {
                wall: wall_ms,
                count: 0,
                node: self.node.clone(),
            },
            Some(prev) => {
                let wall = wall_ms.max(prev.wall);
                let (wall, count) = if wall == prev.wall {
                    match prev.count.checked_add(1) {
                        Some(count) => (wall, count),
                        None => (wall.saturating_add(1), 0),
                    }
                } else {
                    (wall, 0)
                };
                Hlc {
                    wall,
                    count,
                    node: self.node.clone(),
                }
            }
        };
        *last = Some(next.clone());
        next
    }

    pub fn admit(&self, remote: &Hlc, wall_ms: i64, max_ahead_ms: i64) -> Hlc {
        if remote.wall > wall_ms.saturating_add(max_ahead_ms) {
            return self.now(wall_ms);
        }
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let ahead = match last.as_ref() {
            Some(prev) => remote > prev,
            None => true,
        };
        if ahead {
            *last = Some(remote.clone());
        }
        remote.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_never_repeats_or_goes_back_when_the_wall_stalls_or_winds_back() {
        let clock = Clock::new("hub");
        let a = clock.now(1_000);
        let b = clock.now(1_000);
        let c = clock.now(900);
        let d = clock.now(1_200);
        assert_eq!(a.wall, 1_000);
        assert_eq!(a.count, 0);
        assert_eq!(b.wall, 1_000);
        assert_eq!(b.count, 1);
        assert_eq!(c.wall, 1_000);
        assert_eq!(c.count, 2);
        assert!(a < b && b < c && c < d);
        assert_eq!(d.count, 0);
        assert_eq!(a.node, "hub");
    }

    #[test]
    fn admit_clamps_a_fast_clock_and_keeps_one_within_the_limit() {
        let clock = Clock::new("hub");
        let far = Hlc {
            wall: 10_000,
            count: 0,
            node: "laptop".into(),
        };
        let clamped = clock.admit(&far, 1_000, 500);
        assert_eq!(clamped.node, "hub");
        assert_eq!(clamped.wall, 1_000);
        let within = Hlc {
            wall: 1_400,
            count: 3,
            node: "laptop".into(),
        };
        assert_eq!(clock.admit(&within, 1_000, 500), within);
        let later = clock.now(1_000);
        assert!(later > within);
        assert!(later > clamped);
    }

    #[test]
    fn the_string_form_round_trips_and_sorts_like_the_values() {
        let values = [
            Hlc {
                wall: 1,
                count: 0,
                node: "a".into(),
            },
            Hlc {
                wall: 1,
                count: 2,
                node: "a".into(),
            },
            Hlc {
                wall: 1,
                count: 2,
                node: "b".into(),
            },
            Hlc {
                wall: 12,
                count: 0,
                node: "a".into(),
            },
            Hlc {
                wall: 1_700_000_000_000,
                count: 42,
                node: "hub".into(),
            },
        ];
        let mut sorted = values.to_vec();
        sorted.sort();
        let strings: Vec<String> = sorted.iter().map(ToString::to_string).collect();
        let mut sorted_strings = strings.clone();
        sorted_strings.sort();
        assert_eq!(strings, sorted_strings);
        assert_eq!(sorted[0].to_string(), "0000000000001.000000.a");
        for value in values {
            let text = value.to_string();
            assert_eq!(text.parse::<Hlc>().unwrap(), value);
        }
        for bad in [
            "",
            "1.0.a",
            "0000000000001.00000.a",
            "0000000000001.000000",
            "0000000000001.000000.a.b",
            "00000000000x1.000000.a",
            "0000000000001.00000x.a",
            "0000000000001.000000.",
        ] {
            assert!(bad.parse::<Hlc>().is_err(), "{bad}");
        }
    }
}
