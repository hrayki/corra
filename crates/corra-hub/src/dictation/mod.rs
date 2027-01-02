mod engine;
mod english;
mod messages;
mod model;
mod names;
mod own;
mod sentence;
mod sound;
mod tidy;
mod voice;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use corra_core::find::typed;
use corra_proto::app::{Dictated, DictatedAudio, HubToApp, Speech, SpeechModel, SpeechSize};
use corra_proto::runner::RunnerRequest;
use corra_proto::{InputPart, MachineId, Project, ProjectId, ThreadId};
use futures_util::future::BoxFuture;
use tokio::sync::{mpsc, oneshot};

use crate::hub::{Hub, HubRef, Outbound};
use engine::{Engine, Heard, Program};
use model::Models;
pub use model::{Kind, LARGE, NANO, QWEN};
use names::Names;
use own::{Ear, Fixed, learn, put_back};
use sentence::{Over, Sentence};
use voice::{RATE, Voice};

const LONGEST_PIECE: usize = 60 * RATE;
const LEFT_ALONE: Duration = Duration::from_secs(120);
const STILL_HEARING: Duration = Duration::from_secs(10);
const HEARD_AGAIN: f32 = 2.5;
const LONGEST_AGAIN: f32 = 20.0;
const QUIET_FOR: u64 = 3 * RATE as u64;
const THINKING_FOR: u64 = 5 * 60 * RATE as u64;
const WORDLESS: u64 = 20 * RATE as u64;
const KEPT_NAMES: usize = 3;
const LEARN_AGAIN: Duration = Duration::from_secs(10 * 60);
const SENT_WITHIN: Duration = Duration::from_secs(60 * 60);

struct Piece {
    from: u64,
    pcm: Vec<i16>,
    last: bool,
    taken: oneshot::Sender<bool>,
}

struct Line {
    pieces: mpsc::UnboundedSender<Piece>,
    task: tokio::task::AbortHandle,
}

type Talks = Mutex<HashMap<(String, String), Line>>;

pub struct Dictation {
    dir: PathBuf,
    memory: u64,
    models: Arc<Models>,
    engine: Arc<Engine>,
    talks: Talks,
    names: Mutex<Vec<(ProjectId, Arc<Names>)>>,
    ear: Mutex<(Option<Instant>, Arc<Ear>)>,
    fixed: Mutex<Vec<(String, Instant, Vec<Fixed>)>>,
}

impl Dictation {
    pub fn new(data: &Path, host: corra_host::Host) -> Dictation {
        let dir = data.join("speech");
        let program = Program::new(&dir);
        Dictation::with(Models::new(dir.clone()), program, dir, host)
    }

    pub fn at(
        dir: PathBuf,
        host: corra_host::Host,
        program: PathBuf,
        source: String,
        kinds: [Kind; 3],
    ) -> Dictation {
        let models = Models::at(Some(source), dir.clone(), kinds);
        Dictation::with(models, Program::At(program), dir, host)
    }

    fn with(models: Models, program: Program, dir: PathBuf, host: corra_host::Host) -> Dictation {
        Dictation {
            dir,
            memory: host.memory,
            models: Arc::new(models),
            engine: Arc::new(Engine::new(program, host.cores)),
            talks: Mutex::default(),
            names: Mutex::default(),
            ear: Mutex::default(),
            fixed: Mutex::default(),
        }
    }

    fn fits(&self, model: SpeechModel) -> bool {
        self.memory >= self.models.kind(model).memory
    }

    fn cannot(&self) -> Option<String> {
        self.engine.missing().or_else(|| {
            (!self.fits(SpeechModel::Nano))
                .then(|| "this server has too little memory for dictation".into())
        })
    }

    fn names_of(&self, project: Option<ProjectId>) -> Option<Arc<Names>> {
        let names = self.names.lock().unwrap();
        names
            .iter()
            .find(|(p, _)| Some(*p) == project)
            .map(|(_, n)| n.clone())
    }

    fn keep_names(&self, project: ProjectId, names: Names) {
        let mut kept = self.names.lock().unwrap();
        kept.retain(|(p, _)| *p != project);
        kept.insert(0, (project, Arc::new(names)));
        kept.truncate(KEPT_NAMES);
    }

    fn ear(&self) -> Arc<Ear> {
        self.ear.lock().unwrap().1.clone()
    }

    fn learned_lately(&self) -> bool {
        let at = self.ear.lock().unwrap().0;
        at.is_some_and(|at| at.elapsed() < LEARN_AGAIN)
    }

    fn keep_fixed(&self, session: &str, fixed: HashSet<Fixed>) {
        let mut kept = self.fixed.lock().unwrap();
        kept.retain(|(_, at, _)| at.elapsed() < SENT_WITHIN);
        if !fixed.is_empty() {
            let fixed = fixed.into_iter().collect();
            kept.push((session.to_string(), Instant::now(), fixed));
        }
    }

    fn put_back_in(&self, session: &str, text: &str) -> Vec<Fixed> {
        let mut kept = self.fixed.lock().unwrap();
        let mine = kept.extract_if(.., |(s, _, _)| s == session);
        mine.flat_map(|(_, _, fixed)| put_back(text, &fixed))
            .collect()
    }

    pub fn speech(&self, wanted: SpeechModel) -> Speech {
        Speech {
            ready: self.models.ready(wanted).map(|(m, _)| m),
            getting: self.models.getting(),
            error: self.models.error(),
            cannot: self.cannot(),
            sizes: SpeechModel::ALL
                .into_iter()
                .map(|model| SpeechSize {
                    model,
                    size: self.models.kind(model).size,
                    fits: self.fits(model),
                })
                .collect(),
        }
    }
}

fn spaced(before: &str, after: &str) -> String {
    use tidy::unspaced;
    match (before.chars().last(), after.chars().next()) {
        (Some(a), Some(b)) if !unspaced(a) && !unspaced(b) => format!(" {after}"),
        _ => after.to_string(),
    }
}

impl Hub {
    pub(crate) fn speech(&self) -> Speech {
        self.dictation().speech(self.settings().speech_model)
    }

    pub(crate) fn publish_speech(&self) {
        let speech = self.speech();
        self.publish(Outbound::All(HubToApp::Speech { speech }));
    }

    pub(crate) fn get_speech_model(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        let wanted = self.settings().speech_model;
        self.dictation().models.get(self.http(), wanted, move || {
            if let Some(hub) = me.upgrade() {
                hub.publish_speech();
            }
        });
        self.publish_speech();
    }

    async fn project_names(&self, project: ProjectId) -> Vec<String> {
        let projects = self.projects().await.unwrap_or_default();
        let (mine, others): (Vec<Project>, Vec<Project>) =
            projects.into_iter().partition(|p| p.id == project);
        mine.into_iter()
            .chain(others)
            .flat_map(|p| {
                let repos = p.repos.into_iter().map(|r| r.name);
                std::iter::once(p.name).chain(repos).collect::<Vec<_>>()
            })
            .collect()
    }

    pub async fn learn_words(&self) -> Result<()> {
        let projects = self.projects().await?;
        let names = projects.into_iter().flat_map(|p| {
            let repos = p.repos.into_iter().map(|r| r.name);
            std::iter::once(p.name).chain(repos).collect::<Vec<_>>()
        });
        let (messages, left) = self.db().read(messages::read).await?;
        let names = names.collect();
        let ear = tokio::task::spawn_blocking(move || {
            Ear::new(learn(&messages.typed, &messages.said), names, left)
        });
        *self.dictation().ear.lock().unwrap() = (Some(Instant::now()), Arc::new(ear.await?));
        Ok(())
    }

    async fn gather_names(
        self: &Arc<Self>,
        project: ProjectId,
        place: Option<(MachineId, String)>,
    ) -> Result<()> {
        let kept = self.dictation().dir.join("names").join(project.to_string());
        let own = self.project_names(project).await;
        let known = self.dictation().names_of(Some(project)).is_some();
        if !known {
            let old = tokio::fs::read_to_string(&kept).await.unwrap_or_default();
            let all = own.iter().map(String::as_str).chain(old.lines());
            self.dictation().keep_names(project, Names::new(all));
        }
        let Some((machine, cwd)) = place.filter(|(m, _)| self.runner_connected(*m)) else {
            return Ok(());
        };
        let answer = self
            .runner_request(machine, RunnerRequest::Names { cwd })
            .await?;
        let found: Vec<String> = serde_json::from_value(answer["names"].clone())?;
        let all = own.iter().chain(&found);
        self.dictation().keep_names(project, Names::new(all));
        let folder = kept.parent().context("the names have a folder")?;
        tokio::fs::create_dir_all(folder).await?;
        tokio::fs::write(&kept, found.join("\n")).await?;
        Ok(())
    }
}

async fn place_of(
    hub: &HubRef,
    thread: Option<ThreadId>,
    project: Option<ProjectId>,
) -> Result<Option<(ProjectId, Option<(MachineId, String)>)>> {
    if let Some(thread) = thread
        && let Some(t) = hub.db().thread(thread).await?
    {
        return Ok(Some((t.project, t.machine.map(|m| (m, t.cwd)))));
    }
    let Some(project) = project else {
        return Ok(None);
    };
    let Some(p) = hub.db().project(project).await? else {
        return Ok(None);
    };
    let at = p.default_machine.map(|m| (m, Hub::project_cwd(&p)));
    Ok(Some((project, at)))
}

pub async fn prepare(
    hub: &HubRef,
    thread: Option<ThreadId>,
    project: Option<ProjectId>,
) -> Result<Speech> {
    if let Some(why) = hub.dictation().cannot() {
        bail!(why);
    }
    let wanted = hub.settings().speech_model;
    let ready = hub.dictation().models.ready(wanted);
    if ready.as_ref().is_none_or(|(model, _)| *model != wanted) {
        hub.get_speech_model();
    }
    if let Some((_, model)) = ready {
        let engine = hub.dictation().engine.clone();
        tokio::spawn(async move {
            if let Err(e) = engine.warm(&model).await {
                tracing::warn!("couldn't open the speech model: {e:#}");
            }
        });
    }
    if !hub.dictation().learned_lately() {
        let hub = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = hub.learn_words().await {
                tracing::warn!("couldn't learn the words you use for dictation: {e:#}");
            }
        });
    }
    if let Some((project, place)) = place_of(hub, thread, project).await? {
        let hub = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = hub.gather_names(project, place).await {
                tracing::info!("couldn't read a project's names for dictation: {e:#}");
            }
        });
    }
    Ok(hub.speech())
}

pub fn carry_on(hub: &HubRef) {
    let wanted = hub.settings().speech_model;
    if hub.dictation().cannot().is_none() && hub.dictation().models.begun(wanted) {
        hub.get_speech_model();
    }
}

fn samples(pcm: &str) -> Result<Vec<i16>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(pcm)
        .context("the audio isn't base64")?;
    if bytes.len() % 2 != 0 || bytes.len() / 2 > LONGEST_PIECE {
        bail!("the audio isn't 16-bit samples of at most a minute");
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect())
}

pub async fn dictate(hub: &HubRef, session: &str, audio: DictatedAudio) -> Result<()> {
    let pcm = samples(&audio.pcm)?;
    let wanted = hub.settings().speech_model;
    if hub.dictation().models.ready(wanted).is_none() {
        bail!("the speech model isn't on the server yet");
    }
    let project = place_of(hub, audio.thread, audio.project)
        .await?
        .map(|(project, _)| project);
    let (taken, answer) = oneshot::channel();
    let piece = Piece {
        from: audio.from,
        pcm,
        last: audio.last,
        taken,
    };
    let key = (session.to_string(), audio.dictation);
    {
        let dictation = hub.dictation();
        let mut talks = dictation.talks.lock().unwrap();
        talks.retain(|_, l| !l.pieces.is_closed());
        let line = talks.entry(key.clone()).or_insert_with(|| {
            let (pieces, rx) = mpsc::unbounded_channel();
            let talk = Talk::new(hub.clone(), key, project, piece.from);
            Line {
                pieces,
                task: tokio::spawn(talk.run(rx)).abort_handle(),
            }
        });
        if line.pieces.send(piece).is_err() {
            bail!("that dictation has ended");
        }
    }
    if !answer
        .await
        .map_err(|_| anyhow!("that dictation has ended"))?
    {
        bail!("some of the audio didn't arrive");
    }
    Ok(())
}

pub async fn sent(hub: &HubRef, session: &str, input: &[InputPart]) {
    if !input.contains(&InputPart::Dictated) {
        return;
    }
    let dictation = hub.dictation();
    let back = dictation.put_back_in(session, &typed(input));
    if back.is_empty() {
        return;
    }
    let kept = hub.db().write(move |c| messages::leave(c, &back)).await;
    if let Err(e) = kept {
        tracing::warn!("couldn't keep that a dictated word was changed back: {e:#}");
    }
    dictation.ear.lock().unwrap().0 = None;
}

pub fn cancel(hub: &HubRef, session: &str, dictation: String) {
    let key = (session.to_string(), dictation);
    let line = hub.dictation().talks.lock().unwrap().remove(&key);
    if let Some(line) = line {
        line.task.abort();
    }
}

struct Talk {
    hub: HubRef,
    session: String,
    project: Option<ProjectId>,
    voice: Voice,
    ended: bool,
    open: Option<u64>,
    sentence: Sentence,
    heard_to: u64,
    written_at: u64,
    told: Dictated,
    fixed: HashSet<Fixed>,
}

enum Next {
    Hear(Range<u64>),
    Wait,
    Done,
}

type Hearing = BoxFuture<'static, (Range<u64>, Result<Heard>)>;

impl Talk {
    fn new(
        hub: HubRef,
        (session, dictation): (String, String),
        project: Option<ProjectId>,
        start: u64,
    ) -> Talk {
        Talk {
            hub,
            session,
            project,
            voice: Voice::new(start),
            ended: false,
            open: None,
            sentence: Sentence::default(),
            heard_to: start,
            written_at: 0,
            told: Dictated {
                dictation,
                start,
                settled: String::new(),
                settled_to: start,
                rest: String::new(),
                hearing: false,
                wordless: false,
                done: false,
                error: None,
            },
            fixed: HashSet::new(),
        }
    }

    fn tell(&self) {
        self.hub.publish(Outbound::Session(
            self.session.clone(),
            HubToApp::Dictated(self.told.clone()),
        ));
    }

    fn settle(&mut self, to: u64) {
        let rest = std::mem::take(&mut self.told.rest);
        self.told.settled.push_str(&rest);
        self.told.settled_to = to;
        self.open = None;
        self.sentence.clear();
        self.heard_to = to;
        self.voice.forget_before(to);
    }

    fn settle_part(&mut self, over: Over) {
        let text = spaced(&self.told.settled, &over.text);
        self.told.settled.push_str(&text);
        self.told.settled_to = over.to;
        self.open = Some(over.to);
        self.voice.forget_before(over.to);
        self.show_rest();
    }

    fn show_rest(&mut self) {
        self.told.rest = spaced(&self.told.settled, self.sentence.text());
    }

    fn make_room(&mut self, end: u64) {
        let most = self.again_within();
        while let Some(start) = self.open
            && self.voice.spoken_in(start..end) > most
        {
            let fits = |from| self.voice.spoken_in(from..end) <= most;
            match self.sentence.shorten(fits) {
                Some(over) => self.settle_part(over),
                None => self.settle(self.heard_to),
            }
        }
    }

    fn again_within(&self) -> u64 {
        let seconds = (self.hub.dictation().engine.speed() * HEARD_AGAIN).min(LONGEST_AGAIN);
        (seconds * RATE as f32) as u64
    }

    fn next(&mut self) -> Next {
        if let Some(phrase) = self.voice.next_phrase(self.heard_to, self.ended) {
            self.make_room(phrase.end);
            return Next::Hear(self.open.unwrap_or(phrase.start)..phrase.end);
        }
        if self.ended {
            self.settle(self.voice.end());
            return Next::Done;
        }
        let quiet = self.voice.quiet_to(self.heard_to);
        let patience = if self.open.is_some() {
            THINKING_FOR
        } else {
            QUIET_FOR
        };
        if quiet >= self.heard_to + patience {
            self.settle(quiet);
            self.tell();
        }
        Next::Wait
    }

    fn hear(&self, range: Range<u64>) -> Hearing {
        let hub = self.hub.clone();
        let sound = self.voice.sound(range.clone());
        Box::pin(async move {
            let settings = hub.settings();
            let said = match hub.dictation().models.ready(settings.speech_model) {
                Some((_, model)) => {
                    let engine = hub.dictation().engine.clone();
                    let ear = hub.dictation().ear();
                    engine
                        .hear(model, sound, settings.speech_language, ear)
                        .await
                }
                None => Err(anyhow!("the speech model isn't on the server any more")),
            };
            (range, said)
        })
    }

    fn answered(&mut self, range: Range<u64>, heard: &Heard) {
        let Some(text) = tidy::unlooped(&heard.text, heard.cut) else {
            return self.heard(range, &heard.text);
        };
        tracing::info!("the speech model got stuck repeating itself");
        if self.open.is_some() {
            self.settle(self.heard_to);
        } else {
            self.heard(range.clone(), &text);
            self.settle(range.end);
        }
    }

    fn heard(&mut self, range: Range<u64>, text: &str) {
        let mut text = tidy::tidy(text);
        if let Some(names) = self.hub.dictation().names_of(self.project) {
            text = names.fix(&text);
        }
        let (text, fixed) = self.hub.dictation().ear().fix(&text);
        self.fixed.extend(fixed);
        let written = |t: &Dictated| format!("{}{}", t.settled, t.rest);
        let before = written(&self.told);
        self.heard_to = range.end;
        self.open = Some(range.start);
        match self.sentence.heard(range.end, text) {
            Some(over) => self.settle_part(over),
            None => self.show_rest(),
        }
        if written(&self.told) != before {
            self.written_at = self.voice.talked_by(range.end);
        }
        self.told.wordless = self.wordless();
    }

    fn wordless(&self) -> bool {
        self.voice.talked_by(self.voice.end()) - self.written_at >= WORDLESS
    }

    fn take(&mut self, piece: Piece) {
        let whole = self.voice.hear(piece.from, &piece.pcm);
        self.ended |= whole && piece.last;
        if piece.taken.send(whole).is_err() {
            tracing::debug!("the app left before its sound was taken");
        }
        if !self.told.hearing && !self.told.wordless && self.wordless() {
            self.told.wordless = true;
            self.tell();
        }
    }

    async fn run(mut self, mut pieces: mpsc::UnboundedReceiver<Piece>) {
        let mut hearing: Option<Hearing> = None;
        loop {
            if hearing.is_none() {
                match self.next() {
                    Next::Hear(range) => {
                        hearing = Some(self.hear(range));
                        self.told.hearing = true;
                        self.tell();
                    }
                    Next::Wait => {}
                    Next::Done => {
                        let fixed = std::mem::take(&mut self.fixed);
                        self.hub.dictation().keep_fixed(&self.session, fixed);
                        self.told.done = true;
                        self.tell();
                        return;
                    }
                }
            }
            let heard = async {
                match hearing.as_mut() {
                    Some(h) => h.await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = tokio::time::sleep(STILL_HEARING), if self.told.hearing => self.tell(),
                piece = tokio::time::timeout(LEFT_ALONE, pieces.recv()) => match piece {
                    Ok(Some(piece)) => self.take(piece),
                    Ok(None) | Err(_) => return,
                },
                (range, said) = heard => {
                    hearing = None;
                    self.told.hearing = false;
                    match said {
                        Ok(heard) => self.answered(range, &heard),
                        Err(e) => {
                            tracing::warn!("couldn't hear a dictation: {e:#}");
                            self.told.error = Some(format!("{e:#}"));
                            self.told.done = true;
                            self.tell();
                            return;
                        }
                    }
                    self.tell();
                }
            }
        }
    }
}
