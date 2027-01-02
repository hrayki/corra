use std::ops::Range;

pub const RATE: usize = 16_000;
const FRAME: usize = RATE / 50;
const PAUSE: usize = 15;
const LONGEST: usize = 15 * 50;
const CUT_FROM: usize = 8 * 50;
const CUT_WIDTH: usize = 6;
const LEAST_SPEECH: usize = 6;
const PAD: usize = 12;
const BREATH: usize = 8;
const SURELY_SPEECH: f32 = 0.004;
const QUIETEST_SPEECH: f32 = 0.001;
const LIKE_A_VOICE: f32 = 0.7;
const AFTER_A_VOICE: usize = 12;
const RUMBLE_KEPT: f32 = 0.94;
const PITCH_LAGS: Range<usize> = 20..115;
const OVER_NOISE: f32 = 3.0;
const NOISE_RISES: f32 = 1.004;
const NOISE_AT_FIRST: f32 = 0.0015;

#[derive(Debug, Clone, Copy)]
struct Frame {
    loud: f32,
    speech: bool,
}

pub struct Voice {
    samples: Vec<i16>,
    frames: Vec<Frame>,
    start: u64,
    noise: f32,
    near_a_voice: usize,
    talked: u64,
}

struct Talking {
    first: usize,
    begin: usize,
    longest: usize,
    last: Option<usize>,
}

impl Voice {
    pub fn new(start: u64) -> Voice {
        Voice {
            samples: Vec::new(),
            frames: Vec::new(),
            start,
            noise: NOISE_AT_FIRST,
            near_a_voice: 0,
            talked: 0,
        }
    }

    pub fn end(&self) -> u64 {
        self.start + self.samples.len() as u64
    }

    pub fn hear(&mut self, from: u64, pcm: &[i16]) -> bool {
        if from > self.end() {
            return false;
        }
        let known = (self.end() - from) as usize;
        if known >= pcm.len() {
            return true;
        }
        self.samples.extend_from_slice(&pcm[known..]);
        while (self.frames.len() + 1) * FRAME <= self.samples.len() {
            let at = self.frames.len() * FRAME;
            let loud = loudness(&self.samples[at..at + FRAME]);
            self.noise = if loud < self.noise {
                loud.max(NOISE_AT_FIRST / 8.0)
            } else {
                self.noise * NOISE_RISES
            };
            let over = loud > (self.noise * OVER_NOISE).max(QUIETEST_SPEECH);
            let sound = at.saturating_sub(2 * FRAME)..at + FRAME;
            self.near_a_voice = if over && like_a_voice(&self.samples[sound]) {
                AFTER_A_VOICE + 1
            } else {
                self.near_a_voice.saturating_sub(1)
            };
            let speech = over && (loud > SURELY_SPEECH || self.near_a_voice > 0);
            self.frames.push(Frame { loud, speech });
            self.talked += u64::from(speech) * FRAME as u64;
        }
        true
    }

    pub fn talked_by(&self, sample: u64) -> u64 {
        let after = self.spoken(self.frame(sample)..self.frames.len());
        self.talked - (after * FRAME) as u64
    }

    fn frame(&self, sample: u64) -> usize {
        ((sample.saturating_sub(self.start)) as usize / FRAME).min(self.frames.len())
    }

    fn sample(&self, frame: usize) -> u64 {
        self.start + (frame * FRAME) as u64
    }

    fn spoken(&self, frames: Range<usize>) -> usize {
        self.frames[frames].iter().filter(|f| f.speech).count()
    }

    fn talking(&self, from: usize, ended: bool) -> Option<Talking> {
        let mut at = from;
        loop {
            let first = at + self.frames[at..].iter().position(|f| f.speech)?;
            let begin = first.saturating_sub(PAD).max(from);
            let longest = (begin + LONGEST).min(self.frames.len());
            let last = self.last_pause(first, longest, ended);
            match last {
                Some(last) if self.spoken(first..last + 1) < LEAST_SPEECH => at = last + 1,
                _ => {
                    return Some(Talking {
                        first,
                        begin,
                        longest,
                        last,
                    });
                }
            }
        }
    }

    pub fn next_phrase(&self, after: u64, ended: bool) -> Option<Range<u64>> {
        let Talking {
            begin,
            longest,
            last,
            ..
        } = self.talking(self.frame(after), ended)?;
        let Some(last) = last else {
            let full = self.frames.len() - begin >= LONGEST;
            return full.then(|| self.sample(begin)..self.sample(self.quietest(begin, longest)));
        };
        let end = (last + PAD).min(self.frames.len());
        let end = if end == self.frames.len() && ended {
            self.end()
        } else {
            self.sample(end)
        };
        Some(self.sample(begin)..end)
    }

    fn last_pause(&self, first: usize, longest: usize, ended: bool) -> Option<usize> {
        let (mut spoke, mut paused) = (first, None);
        for (i, frame) in self.frames.iter().enumerate().skip(first) {
            if frame.speech {
                if i >= longest {
                    return paused;
                }
                spoke = i;
            } else if i - spoke > PAUSE {
                paused = Some(spoke);
            }
        }
        if ended { Some(spoke) } else { paused }
    }

    pub fn quiet_to(&self, after: u64) -> u64 {
        let from = self.frame(after);
        let talking = self.talking(from, false);
        let to = talking.map_or(self.frames.len(), |t| t.first);
        self.sample(to.saturating_sub(PAD).max(from))
    }

    fn quietest(&self, begin: usize, end: usize) -> usize {
        let from = begin + CUT_FROM;
        let at = self.frames[from..end]
            .windows(CUT_WIDTH)
            .map(|w| w.iter().map(|f| f.loud).sum::<f32>())
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(i, _)| i);
        from + at + CUT_WIDTH / 2
    }

    fn at(&self, sample: u64) -> usize {
        (sample.saturating_sub(self.start) as usize).min(self.samples.len())
    }

    fn without_silence(&self, range: Range<u64>) -> Vec<Range<usize>> {
        let mut kept = vec![];
        let mut from = self.at(range.start);
        let end = self.at(range.end);
        let mut quiet = 0;
        let first = self.frame(range.start);
        let frames = &self.frames[first..self.frame(range.end).max(first)];
        for (i, frame) in (first..).zip(frames) {
            if !frame.speech {
                quiet += 1;
                continue;
            }
            if quiet > 2 * BREATH {
                kept.push(from..((i - quiet + BREATH) * FRAME).max(from));
                from = (i - BREATH) * FRAME;
            }
            quiet = 0;
        }
        kept.push(from..end);
        kept
    }

    pub fn spoken_in(&self, range: Range<u64>) -> u64 {
        let kept = self.without_silence(range);
        kept.into_iter().map(|r| r.len() as u64).sum()
    }

    pub fn sound(&self, range: Range<u64>) -> Vec<i16> {
        let kept = self.without_silence(range);
        kept.into_iter()
            .flat_map(|r| &self.samples[r])
            .copied()
            .collect()
    }

    pub fn forget_before(&mut self, sample: u64) {
        let frames = self.frame(sample);
        self.frames.drain(..frames);
        self.samples.drain(..frames * FRAME);
        self.start += (frames * FRAME) as u64;
    }
}

fn loudness(frame: &[i16]) -> f32 {
    let sum: f64 = frame.iter().map(|s| f64::from(*s).powi(2)).sum();
    ((sum / frame.len() as f64).sqrt() / 32768.0) as f32
}

fn like_a_voice(sound: &[i16]) -> bool {
    let mut sound: Vec<f32> = sound.iter().map(|s| f32::from(*s)).collect();
    for _ in 0..3 {
        let (mut before, mut kept) = (sound[0], 0.0);
        for s in &mut sound {
            kept = RUMBLE_KEPT * kept + *s - before;
            before = std::mem::replace(s, kept);
        }
    }
    let halved: Vec<f32> = sound.as_chunks().0.iter().map(|[a, b]| a + b).collect();
    let heard = &halved[halved.len().saturating_sub(FRAME)..];
    let energy = |of: &[f32]| of.iter().map(|s| s * s).sum::<f32>();
    PITCH_LAGS.take_while(|lag| *lag < heard.len()).any(|lag| {
        let (early, late) = (&heard[..heard.len() - lag], &heard[lag..]);
        let same: f32 = early.iter().zip(late).map(|(a, b)| a * b).sum();
        same > LIKE_A_VOICE * (energy(early) * energy(late)).sqrt()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32, level: f32) -> Vec<i16> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| ((i as f32 * 0.09).sin() * level * 32767.0) as i16)
            .collect()
    }

    fn noise(seconds: f32, level: f32) -> Vec<i16> {
        let mut x = 7u32;
        (0..(seconds * RATE as f32) as usize)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((x >> 16) as f32 / 32768.0 - 1.0) * level * 32767.0
            })
            .map(|v| v as i16)
            .collect()
    }

    fn seconds(r: &Range<u64>) -> (f32, f32) {
        (r.start as f32 / RATE as f32, r.end as f32 / RATE as f32)
    }

    #[test]
    fn a_phrase_ends_at_a_pause_and_the_next_one_starts_after_it() {
        let mut v = Voice::new(0);
        let said = [
            noise(1.0, 0.001),
            tone(2.0, 0.2),
            noise(0.2, 0.001),
            tone(1.0, 0.2),
            noise(0.2, 0.001),
        ]
        .concat();
        assert!(v.hear(0, &said));
        assert_eq!(v.next_phrase(0, false), None);
        assert!(v.hear(v.end(), &noise(0.3, 0.001)));
        let first = v.next_phrase(0, false).unwrap();
        let (from, to) = seconds(&first);
        assert!(
            (0.7..1.0).contains(&from) && (4.3..4.7).contains(&to),
            "{from} {to}"
        );
        assert_eq!(v.next_phrase(first.end, false), None);
        assert!(v.hear(v.end(), &tone(0.5, 0.2)));
        assert_eq!(v.next_phrase(first.end, false), None);
        let last = v.next_phrase(first.end, true).unwrap();
        assert_eq!(last.end, v.end());
        assert!(last.start >= first.end);
    }

    #[test]
    fn a_pause_is_found_when_talking_went_on_after_it() {
        let mut v = Voice::new(0);
        let said = [tone(2.0, 0.2), noise(0.8, 0.001), tone(1.0, 0.2)].concat();
        assert!(v.hear(0, &said));
        let (a, b) = seconds(&v.next_phrase(0, false).unwrap());
        assert!(a < 0.1 && (2.0..2.4).contains(&b), "{a} {b}");
    }

    #[test]
    fn a_steady_hum_is_no_speech_and_talking_over_it_is() {
        let mut v = Voice::new(0);
        assert!(v.hear(0, &noise(20.0, 0.02)));
        let from = (18 * RATE) as u64;
        assert_eq!(v.next_phrase(from, true), None);
        assert!(v.hear(v.end(), &tone(1.0, 0.3)));
        assert!(v.hear(v.end(), &noise(1.0, 0.02)));
        let (a, b) = seconds(&v.next_phrase(from, false).unwrap());
        assert!(
            (19.6..20.1).contains(&a) && (20.9..21.4).contains(&b),
            "{a} {b}"
        );
    }

    #[test]
    fn talking_without_a_pause_is_cut_where_it_is_quietest() {
        let mut v = Voice::new(0);
        assert!(v.hear(
            0,
            &[tone(11.0, 0.3), tone(0.15, 0.02), tone(4.5, 0.3)].concat()
        ));
        let (a, b) = seconds(&v.next_phrase(0, false).unwrap());
        assert!(a < 0.1 && (10.95..11.2).contains(&b), "{a} {b}");
    }

    #[test]
    fn a_click_before_a_long_silence_never_swallows_what_is_said_after_it() {
        let click = || tone(0.05, 0.2);
        let quiet = |s| noise(s, 0.001);
        for before in [
            vec![click(), quiet(20.0)],
            vec![click(), quiet(9.0), tone(0.02, 0.2), quiet(9.0)],
            vec![click(), quiet(1.0)],
        ] {
            for ended in [false, true] {
                let mut v = Voice::new(0);
                assert!(v.hear(0, &before.concat()));
                assert_eq!(v.next_phrase(0, ended), None);
                assert!(v.end() - v.quiet_to(0) < ((PAD + 1) * FRAME) as u64);
                let from = v.end();
                assert!(v.hear(v.end(), &[tone(2.0, 0.2), quiet(1.0)].concat()));
                let said = v.next_phrase(0, ended).unwrap();
                let (a, b) = (from as f32 / RATE as f32, seconds(&said).1);
                assert!(said.start <= from && (a + 2.0..a + 2.4).contains(&b), "{b}");
            }
        }
    }

    #[test]
    fn audio_sent_twice_counts_once_and_a_gap_is_refused() {
        let mut v = Voice::new(1000);
        let said = tone(1.0, 0.2);
        assert!(v.hear(1000, &said));
        assert!(v.hear(1000, &said));
        assert_eq!(v.end(), 1000 + said.len() as u64);
        assert!(v.hear(9000, &said));
        assert_eq!(v.end(), 9000 + said.len() as u64);
        assert!(!v.hear(v.end() + 1, &said));
        let end = v.end();
        v.forget_before(20_000);
        assert_eq!(v.end(), end);
        assert_eq!(v.sound(20_000..end).len(), (end - 20_000) as usize);
    }

    #[test]
    fn a_long_silence_is_left_out_of_the_sound_and_no_speech_is() {
        let mut v = Voice::new(500);
        let (a, b) = (tone(1.0, 0.2), tone(2.0, 0.3));
        let said = [a.clone(), noise(10.0, 0.001), b.clone(), noise(0.2, 0.001)].concat();
        assert!(v.hear(500, &said));
        let sound = v.sound(500..v.end());
        let left = sound.len() as f32 / RATE as f32 - 3.2;
        assert!((0.3..0.4).contains(&left), "{left}");
        assert!(sound.starts_with(&a));
        assert!(sound.windows(b.len()).any(|w| w == b));
        assert_eq!(v.spoken_in(500..v.end()), sound.len() as u64);
    }

    fn typing(seconds: f32, level: f32) -> Vec<i16> {
        [noise(0.03, level), noise(0.09, 0.0002)]
            .concat()
            .repeat((seconds / 0.12) as usize)
    }

    #[test]
    fn quiet_speech_is_heard_and_typing_as_loud_is_not() {
        let mut v = Voice::new(0);
        let said = tone(2.0, 0.003);
        assert!(v.hear(0, &[typing(5.0, 0.005), said.clone()].concat()));
        assert!(v.hear(v.end(), &typing(20.0, 0.005)));
        let phrase = v.next_phrase(0, false).unwrap();
        let (a, b) = seconds(&phrase);
        assert!(
            (4.5..5.0).contains(&a) && (7.0..7.4).contains(&b),
            "{a} {b}"
        );
        let sound = v.sound(phrase.clone());
        assert!(sound.windows(said.len()).any(|w| w == said));
        assert_eq!(v.next_phrase(phrase.end, true), None);
    }
}
