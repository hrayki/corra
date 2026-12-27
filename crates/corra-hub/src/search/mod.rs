#![deny(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::string_slice,
    clippy::unreachable,
    clippy::unwrap_used
)]

mod ask;
pub mod index;
mod rank;
mod words;

use std::collections::HashMap;

use corra_core::events::event_at;
use corra_proto::app::{SearchHit, Speaker};
use corra_proto::{Event, Thread, ThreadId};
use rusqlite::{Connection, params};

use ask::{Asked, Grade, MOST_EDITS, Worth, asked};
use index::{Place, said};

const FEW: usize = 3;
const PER_THREAD: usize = 5;
const JUDGED_THREADS: usize = 40;
const MESSAGES: f32 = 50_000.0;
const ELSEWHERE: f32 = 0.35;
const TITLE: f32 = 0.6;
const OWN_WORDS: f32 = 1.2;
const FRESH: f32 = 0.35;
const FRESH_FOR_MS: f32 = 21.0 * 86_400_000.0;
const ENOUGH: f32 = 0.6;
const PAST_THE_END: i64 = u32::MAX as i64;

#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub query: String,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub said_by: Option<Speaker>,
    pub page: usize,
    pub per_page: usize,
    pub hits: usize,
    pub room: usize,
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundThread {
    pub thread: ThreadId,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoundThreads {
    pub threads: Vec<FoundThread>,
    pub pages: usize,
    pub indexed: Option<u8>,
}

struct Shelf<'a> {
    thread: &'a Thread,
    first: i64,
    end: i64,
    said_by: Option<Speaker>,
    title: Vec<Option<Grade>>,
}

impl Shelf<'_> {
    fn holds(&self, id: i64) -> bool {
        let who = Place::of(id).who;
        id >= self.first && id < self.end && self.said_by.is_none_or(|w| w == who)
    }
}

struct Candidate<'a> {
    row: i64,
    shelf: &'a Shelf<'a>,
    score: f32,
    covers: Vec<Option<Grade>>,
    ids: Vec<(f32, i64)>,
}

fn rarity(rows: usize) -> f32 {
    if rows == 0 {
        return 0.0;
    }
    (1.0 + MESSAGES / rows as f32).ln()
}

fn fresh(at: i64, now: i64) -> f32 {
    1.0 + FRESH * (-(now.saturating_sub(at).max(0) as f32) / FRESH_FOR_MS).exp2()
}

fn voice(who: Speaker) -> f32 {
    if who == Speaker::User { OWN_WORDS } else { 1.0 }
}

fn first_seq_at(c: &Connection, t: &Thread, ts: i64) -> rusqlite::Result<i64> {
    let mut at = c.prepare_cached(
        "SELECT seq, ts FROM events WHERE thread = ?1 AND seq >= ?2 ORDER BY seq LIMIT 1",
    )?;
    let id = t.id.to_string();
    let (mut low, mut high) = (0, t.last_seq + 1);
    while low < high {
        let mid = low + (high - low) / 2;
        let found = at
            .query_map(params![id, mid], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?
            .next()
            .transpose()?;
        match found {
            Some((seq, was)) if was < ts => low = seq + 1,
            _ => high = mid,
        }
    }
    Ok(low)
}

fn shelves<'a>(
    c: &Connection,
    among: &'a [Thread],
    ask: &Ask,
) -> rusqlite::Result<(HashMap<i64, Shelf<'a>>, Option<u8>)> {
    let threads: HashMap<String, &Thread> = among.iter().map(|t| (t.id.to_string(), t)).collect();
    let mut shelves = HashMap::with_capacity(threads.len());
    let (mut events, mut waiting) = (0, 0);
    let mut st = c.prepare_cached(
        "SELECT t.id, s.n, CASE WHEN s.n IS NULL THEN 0 ELSE s.indexed_to END
           FROM threads t LEFT JOIN search_threads s ON s.thread = t.id",
    )?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let Some(&thread) = threads.get(r.get_ref(0)?.as_str()?) else {
            continue;
        };
        let (row, indexed_to): (Option<i64>, Option<i64>) = (r.get(1)?, r.get(2)?);
        events += thread.last_seq;
        waiting += indexed_to.map_or(0, |to| (thread.last_seq - to.max(0)).max(0));
        let Some(row) = row else {
            continue;
        };
        let from = match ask.since {
            Some(ts) if thread.updated_at < ts => PAST_THE_END,
            Some(ts) => first_seq_at(c, thread, ts)?,
            None => 0,
        };
        let to = match ask.until {
            Some(ts) if thread.updated_at >= ts => first_seq_at(c, thread, ts)?,
            _ => PAST_THE_END,
        };
        shelves.insert(
            row,
            Shelf {
                thread,
                first: Place::first_id(row, from),
                end: Place::first_id(row, to),
                said_by: ask.said_by,
                title: vec![],
            },
        );
    }
    let indexed =
        (waiting > 0).then(|| (100 * (events - waiting).max(0) / events.max(1)).min(99) as u8);
    Ok((shelves, indexed))
}

fn any_of(words: &[String]) -> Option<String> {
    let quoted: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
    (!quoted.is_empty()).then(|| quoted.join(" OR "))
}

fn matching(
    c: &Connection,
    wanted: Option<String>,
    shelves: &HashMap<i64, Shelf>,
) -> rusqlite::Result<Vec<i64>> {
    let Some(wanted) = wanted else {
        return Ok(vec![]);
    };
    let mut st = c.prepare_cached("SELECT rowid FROM search_words WHERE search_words MATCH ?1")?;
    let mut rows = st.query([wanted])?;
    let mut out = vec![];
    let mut shelf: Option<(i64, Option<&Shelf>)> = None;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let row = Place::of(id).row;
        let on = match shelf {
            Some((was, on)) if was == row => on,
            _ => {
                let on = shelves.get(&row);
                shelf = Some((row, on));
                on
            }
        };
        if on.is_some_and(|s| s.holds(id)) {
            out.push(id);
        }
    }
    Ok(out)
}

fn vocabulary(c: &Connection, start: &str, mut each: impl FnMut(&str)) -> rusqlite::Result<()> {
    let mut st =
        c.prepare_cached("SELECT term FROM search_vocab WHERE term >= ?1 AND term < ?2")?;
    let mut rows = st.query([start, &format!("{start}\u{10FFFF}")])?;
    while let Some(r) = rows.next()? {
        each(r.get_ref(0)?.as_str()?);
    }
    Ok(())
}

fn forms(c: &Connection, a: &Asked) -> rusqlite::Result<Vec<String>> {
    let mut forms = vec![];
    if let Some(start) = a.stem_start() {
        vocabulary(c, &start, |word| {
            if a.grade(word) == Some(Grade::Form) {
                forms.push(word.to_string());
            }
        })?;
    }
    Ok(forms)
}

fn meant(
    c: &Connection,
    a: &Asked,
    shelves: &HashMap<i64, Shelf>,
) -> rusqlite::Result<Vec<String>> {
    for start in a.first_letters() {
        let mut near: [Vec<String>; MOST_EDITS] = Default::default();
        vocabulary(c, &start, |word| {
            let edits = a.typos(word).and_then(|n| n.checked_sub(1));
            if let Some(words) = edits.and_then(|n| near.get_mut(n)) {
                words.push(word.to_string());
            }
        })?;
        for words in near {
            if !matching(c, any_of(&words), shelves)?.is_empty() {
                return Ok(words);
            }
        }
    }
    Ok(vec![])
}

struct Found {
    ids: Vec<(i64, Grade)>,
    worth: Worth,
}

fn look_up(
    c: &Connection,
    a: &mut Asked,
    shelves: &HashMap<i64, Shelf>,
) -> rusqlite::Result<Found> {
    let mut ids: HashMap<i64, Grade> = HashMap::new();
    let mut worth = Worth::default();
    let mut add = |grade: Grade, wanted: Option<String>| -> rusqlite::Result<usize> {
        for id in matching(c, wanted, shelves)? {
            ids.entry(id).or_insert(grade);
        }
        worth.set(grade, grade.weight() * rarity(ids.len()));
        Ok(ids.len())
    };
    add(Grade::Same, any_of(&a.same()))?;
    add(Grade::Form, any_of(&forms(c, a)?))?;
    if add(Grade::Start, a.begins())? < FEW {
        a.meant = meant(c, a, shelves)?;
        add(Grade::Typo, any_of(&a.meant))?;
    }
    let mut ids: Vec<(i64, Grade)> = ids.into_iter().collect();
    ids.sort_unstable_by_key(|i| i.0);
    Ok(Found { ids, worth })
}

fn candidates<'a>(
    found: &[Found],
    shelves: &'a HashMap<i64, Shelf<'a>>,
    ask: &Ask,
) -> Vec<Candidate<'a>> {
    let kept = if ask.hits > PER_THREAD {
        ask.hits * 2
    } else {
        PER_THREAD
    };
    let mut heads = vec![0; found.len()];
    let mut out: Vec<Candidate> = vec![];
    let worth: Vec<Worth> = found.iter().map(|f| f.worth).collect();
    let mut covers = vec![None; found.len()];
    loop {
        let next = found
            .iter()
            .zip(&heads)
            .filter_map(|(f, h)| f.ids.get(*h))
            .map(|i| i.0)
            .min();
        let Some(id) = next else { break };
        covers.fill(None);
        for ((f, head), cover) in found.iter().zip(&mut heads).zip(&mut covers) {
            if let Some((_, grade)) = f.ids.get(*head).filter(|i| i.0 == id) {
                *cover = Some(*grade);
                *head += 1;
            }
        }
        let place = Place::of(id);
        let score = value(&covers, &worth) * voice(place.who);
        if out.last().is_none_or(|c| c.row != place.row) {
            let Some(shelf) = shelves.get(&place.row) else {
                continue;
            };
            out.push(Candidate {
                row: place.row,
                shelf,
                score: 0.0,
                covers: vec![None; found.len()],
                ids: Vec::with_capacity(PER_THREAD + 1),
            });
        }
        let Some(of) = out.last_mut() else { break };
        for (best, this) in of.covers.iter_mut().zip(&covers) {
            *best = (*best).max(*this);
        }
        let full = of.ids.get(kept - 1);
        if full.is_none_or(|least| least.0 <= score) {
            let at = of.ids.partition_point(|i| i.0 > score);
            of.ids.insert(at, (score, id));
            of.ids.truncate(kept);
        }
    }
    for one in &mut out {
        let best = one.ids.first().map_or(0.0, |i| i.0);
        one.score = whole_thread(best, &one.covers, &one.shelf.title, &worth)
            * fresh(one.shelf.thread.updated_at, ask.now);
    }
    out
}

fn value(covers: &[Option<Grade>], worth: &[Worth]) -> f32 {
    covers
        .iter()
        .zip(worth)
        .filter_map(|(grade, worth)| grade.map(|g| worth.of(g)))
        .sum()
}

fn whole_thread(
    best: f32,
    covers: &[Option<Grade>],
    title: &[Option<Grade>],
    worth: &[Worth],
) -> f32 {
    let all: f32 = covers
        .iter()
        .zip(title)
        .zip(worth)
        .map(|((said, title), worth)| {
            let said = said.map_or(0.0, |g| worth.of(g));
            said.max(title.map_or(0.0, |g| worth.of(g) * TITLE))
        })
        .sum();
    best + ELSEWHERE * (all - best).max(0.0)
}

fn covered(one: &Candidate, common: &[f32]) -> f32 {
    one.covers
        .iter()
        .zip(&one.shelf.title)
        .zip(common)
        .filter_map(|((said, title), common)| (*said).max(*title).map(|g| g.weight() * common))
        .sum()
}

fn item_of(event: &Event) -> Option<String> {
    if let Event::TurnStarted { turn, .. } = event {
        Some(format!("{turn}:input"))
    } else if let Event::ItemCompleted { item, .. } = event {
        Some(item.id.clone())
    } else {
        None
    }
}

struct Read {
    score: f32,
    item: Option<String>,
    hit: SearchHit,
}

fn agent_since(c: &Connection, thread: ThreadId) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COALESCE((SELECT since FROM agent_epochs WHERE thread = ?1), 0)",
        [thread.to_string()],
        |r| r.get(0),
    )
}

fn read(
    c: &Connection,
    thread: &Thread,
    id: i64,
    asked: &[Asked],
    worth: &[Worth],
    ask: &Ask,
) -> rusqlite::Result<Option<Read>> {
    let place = Place::of(id);
    let Some(stored) = event_at(c, thread.id, place.seq)? else {
        return Ok(None);
    };
    let Some((_, text)) = said(&stored.event) else {
        return Ok(None);
    };
    let Some(judged) = rank::judge(&text, asked, worth) else {
        return Ok(None);
    };
    Ok(Some(Read {
        score: judged.score * voice(place.who) * fresh(stored.ts, ask.now),
        item: item_of(&stored.event),
        hit: SearchHit {
            seq: place.seq,
            ts: stored.ts,
            who: place.who,
            agent: (place.seq > agent_since(c, thread.id)?).then_some(thread.agent),
            context: rank::context(&text, &judged, ask.room),
        },
    }))
}

fn open(
    c: &Connection,
    one: &Candidate,
    asked: &[Asked],
    worth: &[Worth],
    ask: &Ask,
) -> rusqlite::Result<Option<(f32, FoundThread)>> {
    let mut reads: Vec<Read> = vec![];
    for (_, id) in &one.ids {
        let Some(new) = read(c, one.shelf.thread, *id, asked, worth, ask)? else {
            continue;
        };
        match reads
            .iter_mut()
            .find(|r| r.item.is_some() && r.item == new.item)
        {
            Some(same) if same.hit.seq < new.hit.seq => *same = new,
            Some(_) => {}
            None => reads.push(new),
        }
    }
    reads.sort_by(|a, b| b.score.total_cmp(&a.score));
    reads.truncate(ask.hits);
    let Some(best) = reads.first().map(|r| r.score) else {
        return Ok(None);
    };
    Ok(Some((
        whole_thread(best, &one.covers, &one.shelf.title, worth),
        FoundThread {
            thread: one.shelf.thread.id,
            hits: reads.into_iter().map(|r| r.hit).collect(),
        },
    )))
}

pub fn search(c: &Connection, among: &[Thread], ask: &Ask) -> rusqlite::Result<FoundThreads> {
    let (mut shelves, indexed) = shelves(c, among, ask)?;
    let mut asked = asked(&ask.query);
    let mut found = vec![];
    for a in &mut asked {
        found.push(look_up(c, a, &shelves)?);
    }
    let worth: Vec<Worth> = found.iter().map(|f| f.worth).collect();
    let common: Vec<f32> = found.iter().map(|f| rarity(f.ids.len())).collect();
    for shelf in shelves.values_mut() {
        shelf.title = rank::covers(&shelf.thread.title, &asked);
    }
    let mut ranked = candidates(&found, &shelves, ask);
    let covered = |one: &Candidate| covered(one, &common);
    let most = ranked.iter().map(covered).fold(0.0, f32::max);
    ranked.retain(|one| covered(one) >= most * ENOUGH);
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.row.cmp(&a.row)));
    let per_page = ask.per_page.max(1);
    let pages = ranked.len().div_ceil(per_page);
    let start = ask.page.saturating_sub(1).saturating_mul(per_page);
    let block = start / JUDGED_THREADS * JUDGED_THREADS;
    let mut opened = vec![];
    for one in ranked.iter().skip(block).take(JUDGED_THREADS) {
        opened.extend(open(c, one, &asked, &worth, ask)?);
    }
    opened.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(FoundThreads {
        threads: opened
            .into_iter()
            .skip(start - block)
            .take(per_page)
            .map(|o| o.1)
            .collect(),
        pages,
        indexed,
    })
}
