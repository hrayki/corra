use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::HubRef;
use crate::hub::access::Asked;

const DEFAULT_HOURS: u32 = 2;
const MAX_HOURS: u32 = 24;
const MAX_THINGS: usize = 5;
const MAX_WHY_CHARS: usize = 300;
const CLOSE_NAMES: usize = 3;
const MARKS_IN_A_ROW: usize = 2;
const PUNCTUATION: &str = ".,:;!?()/@#%&+-_=*$€£…–—。、！？（）،؟؛।";

pub fn def() -> ToolDef {
    let names =
        |what: &str| json!({ "type": "array", "items": { "type": "string" }, "description": what });
    ToolDef {
        action: ACCESS_REQUEST.into(),
        description: "Ask the user to let this thread use something for a while: an env var saved in Corra, a GitHub repo, or a paired computer. Try it before secret.request, since Corra may already keep the key. One card covers everything named, so ask at once for what belongs together, at most 5 things. Returns at once: carry on, and a message tells you the answer and how to use it, and another when it has ended. A wrong name is refused with close matches, if any. A no, or the user ending it early, holds for the whole project and every thread this one started or was started by: don't ask for the same thing again unless the user writes to you.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "env": names("Saved env vars, each by its label or its variable, like CLOUD_API_TOKEN."),
                "repos": names("GitHub repos as exact owner/name, to fetch, push branches to where the hub's account can, and use with the github tools."),
                "computers": names("Paired computers by name, to start threads on and to message, stop and read those threads, and no others there. They start in an empty folder, read files without asking and ask before they change anything. Once the access ends you can't read them."),
                "why": { "type": "string", "description": "One line the user sees as your words: what you'll do with it." },
                "hours": { "type": "integer", "description": "How long you need it, 1 to 24. Defaults to 2." }
            },
            "required": ["why"]
        }),
    }
}

fn in_a_script(c: char) -> bool {
    matches!(c,
        'a'..='z' | 'A'..='Z' | '0'..='9'
        | '\u{c0}'..='\u{1bf}'
        | '\u{1c4}'..='\u{24f}'
        | '\u{370}'..='\u{52f}'
        | '\u{531}'..='\u{587}'
        | '\u{5d0}'..='\u{5ea}'
        | '\u{620}'..='\u{63f}'
        | '\u{641}'..='\u{669}'
        | '\u{66e}'..='\u{6d3}'
        | '\u{6ee}'..='\u{6ff}'
        | '\u{900}'..='\u{109f}'
        | '\u{10d0}'..='\u{10fa}'
        | '\u{10fd}'..='\u{10ff}'
        | '\u{1200}'..='\u{135a}'
        | '\u{1780}'..='\u{17b3}'
        | '\u{17b6}'..='\u{17e9}'
        | '\u{1e00}'..='\u{1fff}'
        | '\u{3005}'
        | '\u{3041}'..='\u{3096}'
        | '\u{30a1}'..='\u{30fa}'
        | '\u{30fc}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{20000}'..='\u{323af}')
}

fn letter(c: char) -> bool {
    in_a_script(c) && c.is_alphanumeric()
}

fn mark(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{304}'
        | '\u{306}'..='\u{30c}'
        | '\u{31b}'
        | '\u{323}'..='\u{328}'
        | '\u{5b0}'..='\u{5bc}'
        | '\u{5c1}'
        | '\u{5c2}'
        | '\u{64b}'..='\u{655}'
        | '\u{670}'
        | '\u{e31}'
        | '\u{e34}'..='\u{e3a}'
        | '\u{e47}'..='\u{e4e}'
        | '\u{3099}'
        | '\u{309a}')
        || (matches!(c, '\u{900}'..='\u{dff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17d3}')
            && !matches!(
                c,
                '\u{17b4}' | '\u{17b5}' | '\u{964}' | '\u{965}' | '\u{970}'
            )
            && !c.is_alphanumeric()
            && !c.is_ascii())
}

fn most_in_a_row(c: char) -> usize {
    match c {
        ',' | '،' | '、' => 1,
        '.' => 3,
        _ => 2,
    }
}

fn one_line(text: &str) -> String {
    let mut line = String::new();
    let (mut marks, mut row) = (0, 0);
    let mut last = ' ';
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let next = match c {
            c if mark(c) && (letter(last) || marks > 0) => {
                marks += 1;
                if marks > MARKS_IN_A_ROW {
                    continue;
                }
                line.push(c);
                continue;
            }
            '\'' | '’' if letter(last) && chars.peek().copied().is_some_and(letter) => '\'',
            c if letter(c) => c,
            c if PUNCTUATION.contains(c) => {
                row = if c == last { row + 1 } else { 1 };
                if row > most_in_a_row(c) {
                    continue;
                }
                c
            }
            _ => ' ',
        };
        marks = 0;
        last = next;
        line.push(next);
    }
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn names_in(input: &Value, key: &str) -> Result<Vec<String>> {
    let list = match &input[key] {
        Value::Null => return Ok(vec![]),
        Value::String(one) => vec![one.as_str()],
        Value::Array(many) => many
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| anyhow!("{key} is a list of names"))
            })
            .collect::<Result<_>>()?,
        Value::Bool(_) | Value::Number(_) | Value::Object(_) => bail!("{key} is a list of names"),
    };
    let mut names: Vec<String> = vec![];
    for name in list.into_iter().map(str::trim).filter(|n| !n.is_empty()) {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

fn hours_in(input: &Value) -> Result<u32> {
    if input["hours"].is_null() {
        return Ok(DEFAULT_HOURS);
    }
    input["hours"]
        .as_u64()
        .and_then(|h| u32::try_from(h).ok())
        .filter(|h| (1..=MAX_HOURS).contains(h))
        .ok_or_else(|| anyhow!("hours is a whole number from 1 to {MAX_HOURS}"))
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = i;
        let mut left = i + 1;
        for (cell, y) in row.iter_mut().skip(1).zip(&b) {
            let next = (corner + usize::from(x != *y)).min(*cell + 1).min(left + 1);
            corner = std::mem::replace(cell, next);
            left = next;
        }
        if let Some(first) = row.first_mut() {
            *first = i + 1;
        }
    }
    row.last().copied().unwrap_or_default()
}

fn close_to(wanted: &str, names: impl Iterator<Item = (String, Vec<String>)>) -> String {
    let wanted = wanted.to_lowercase();
    let allowed = (wanted.chars().count() / 4).max(1);
    let mut near: Vec<(usize, String)> = names
        .filter_map(|(shown, matched)| {
            let best = matched
                .iter()
                .map(|m| distance(&wanted, &m.to_lowercase()))
                .min()?;
            (best <= allowed).then_some((best, shown))
        })
        .collect();
    near.sort();
    near.truncate(CLOSE_NAMES);
    let near: Vec<String> = near.into_iter().map(|(_, n)| n).collect();
    if near.is_empty() {
        String::new()
    } else {
        format!(" Did you mean {}?", near.join(" or "))
    }
}

async fn env_named(hub: &HubRef, p: &Project, name: &str) -> Result<AccessThing> {
    let key = hub.resolve_env(&[name.to_string()], true).await?.pop();
    let saved = hub.env_secrets().await?;
    let Some(e) = saved.iter().find(|e| Some(&e.key) == key.as_ref()) else {
        let near = close_to(
            name,
            saved.iter().map(|e| {
                let shown = format!("{} ({})", e.label, e.var);
                (shown, vec![e.label.clone(), e.var.clone()])
            }),
        );
        bail!("No saved env var is labeled {name} or sets it.{near}");
    };
    if p.env.contains(&e.key) {
        bail!(
            "This project has {} already: {} is in your environment, or will be from your next turn",
            e.label,
            e.var
        );
    }
    Ok(AccessThing::Env {
        key: e.key.clone(),
        label: e.label.clone(),
        var: e.var.clone(),
    })
}

const NOT_ALL: &str = "At least one of these repos can't be asked for: the hub's GitHub sign-in doesn't reach it under that name, the project has it, or the user said no to it. Give each exactly, as owner/name.";

async fn repos_named(
    hub: &HubRef,
    t: &Thread,
    p: &Project,
    names: &[String],
) -> Result<Vec<AccessThing>> {
    let mut found = vec![];
    let mut failed = false;
    for name in names {
        match crate::github::reachable(hub, name).await {
            Ok(repo) => found.extend(repo),
            Err(e) => {
                tracing::warn!("couldn't ask GitHub about a repo: {e:#}");
                failed = true;
            }
        }
    }
    if failed {
        bail!("GitHub can't say right now which repos the hub reaches. Try again in a moment.");
    }
    if found.len() < names.len() {
        let [name] = names else {
            bail!(NOT_ALL);
        };
        let repos = crate::github::list_repos(hub).await?;
        let public = repos.into_iter().filter(|r| !r.private);
        let near = close_to(
            name,
            public.map(|r| (r.full_name.clone(), vec![r.full_name])),
        );
        bail!(
            "The hub's GitHub sign-in reaches no repo called {name}; give it exactly, as owner/name.{near}"
        );
    }
    let found: Vec<AccessThing> = found
        .into_iter()
        .map(|r| AccessThing::Repo {
            repo: r.repo,
            push: r.push,
        })
        .collect();
    let mut free = found.iter().try_for_each(|r| not_own(p, r.named()));
    if free.is_ok() {
        free = hub.may_ask_for(t.id, &found).await;
    }
    match free {
        Err(_) if names.len() > 1 => bail!(NOT_ALL),
        Err(e) => Err(e),
        Ok(()) => Ok(found),
    }
}

fn not_own(p: &Project, repo: &str) -> Result<()> {
    let has = |r: &Repo| {
        r.github
            .as_deref()
            .is_some_and(|g| g.eq_ignore_ascii_case(repo))
    };
    if p.repos.iter().any(has) {
        bail!("{repo} is one of this project's repos already");
    }
    Ok(())
}

async fn computer_named(hub: &HubRef, t: &Thread, name: &str) -> Result<AccessThing> {
    let computers = hub.computers().await?;
    let mut named = computers
        .iter()
        .filter(|m| m.name.eq_ignore_ascii_case(name));
    match (named.next(), named.next()) {
        (Some(m), None) if t.machine == Some(m.id) && hub.started_under(t.id).await?.is_none() => {
            bail!(
                "This thread runs on {} already, so it can use its threads",
                m.name
            )
        }
        (Some(m), None) => Ok(AccessThing::Computer {
            machine: m.id,
            name: m.name.clone(),
        }),
        (Some(_), Some(_)) => bail!(
            "More than one paired computer is called {name}; the user can rename one in Settings"
        ),
        (None, _) => bail!(
            "No paired computer is called {name}.{}",
            close_to(
                name,
                computers
                    .iter()
                    .map(|m| (m.name.clone(), vec![m.name.clone()]))
            )
        ),
    }
}

fn var_of(things: &[AccessThing]) -> impl Iterator<Item = &str> {
    things.iter().filter_map(|t| match t {
        AccessThing::Env { var, .. } => Some(var.as_str()),
        AccessThing::Repo { .. } | AccessThing::Computer { .. } => None,
    })
}

pub fn can_be_always(p: &Project, things: &[AccessThing], saved: &[EnvSecret]) -> bool {
    let short = |full: &str| full.rsplit('/').next().unwrap_or(full).to_lowercase();
    let mut names: Vec<String> = vec![];
    things.iter().all(|t| match t {
        AccessThing::Computer { .. } => false,
        AccessThing::Env { key, var, .. } => !p
            .env
            .iter()
            .any(|k| k != key && saved.iter().any(|e| e.key == *k && e.var == *var)),
        AccessThing::Repo { repo, .. } => {
            let name = short(repo);
            let taken = p.allow_main
                || names.contains(&name)
                || p.repos.iter().any(|r| {
                    r.name.to_lowercase() == name
                        && !r
                            .github
                            .as_deref()
                            .is_some_and(|g| g.eq_ignore_ascii_case(repo))
                });
            names.push(name);
            !taken
        }
    })
}

pub async fn request(
    hub: &HubRef,
    t: &Thread,
    p: &Project,
    turn: &str,
    input: &Value,
) -> Result<Value> {
    let (env, repos, computers) = (
        names_in(input, "env")?,
        names_in(input, "repos")?,
        names_in(input, "computers")?,
    );
    let count = env.len() + repos.len() + computers.len();
    if count == 0 {
        bail!("name what you need in env, repos or computers");
    }
    if count > MAX_THINGS {
        bail!("one request holds at most {MAX_THINGS} things");
    }
    let why = one_line(input["why"].as_str().unwrap_or_default());
    if !why.chars().any(char::is_alphabetic) {
        bail!("why is required: say in one line of words what you'll do with it");
    }
    if why.chars().count() > MAX_WHY_CHARS {
        bail!("why is one line of at most {MAX_WHY_CHARS} characters");
    }
    let hours = hours_in(input)?;
    let mut things: Vec<AccessThing> = vec![];
    for name in &env {
        things.push(env_named(hub, p, name).await?);
    }
    for name in &computers {
        things.push(computer_named(hub, t, name).await?);
    }
    things = things
        .iter()
        .enumerate()
        .filter(|(i, t)| !things[..*i].contains(t))
        .map(|(_, t)| t.clone())
        .collect();
    let mut vars: Vec<&str> = var_of(&things).collect();
    vars.sort_unstable();
    if let Some(twice) = vars.windows(2).find(|w| w[0] == w[1]) {
        bail!("two of these set {}; ask for one", twice[0]);
    }
    let mut known = things.clone();
    for name in &repos {
        let repo = name.trim_end_matches(".git").to_string();
        not_own(p, &repo)?;
        known.push(AccessThing::Repo { repo, push: false });
    }
    hub.may_ask_for(t.id, &known).await?;
    for repo in repos_named(hub, t, p, &repos).await? {
        if !things.contains(&repo) {
            things.push(repo);
        }
    }
    let always = can_be_always(p, &things, &hub.env_secrets().await?);
    let ask = AccessAsk {
        project: p.name.clone(),
        things,
        why,
        hours,
        always,
    };
    let hours_given = !input["hours"].is_null();
    hub.ask_access(t.id, turn, Asked { ask, hours_given }).await
}

pub fn names(ask: &AccessAsk) -> String {
    all_named(&ask.things)
}

fn all_named(things: &[AccessThing]) -> String {
    let all: Vec<&str> = things.iter().map(AccessThing::named).collect();
    match all.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn names_of(input: &Value) -> String {
    serde_json::from_value(input.clone()).map_or_else(|_| "something".into(), |ask| names(&ask))
}

pub fn minutes(left: i64) -> String {
    let count = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match (left / 60, left % 60) {
        (0, m) => count(m, "minute"),
        (h, 0) => count(h, "hour"),
        (h, m) => format!("{} {}", count(h, "hour"), count(m, "minute")),
    }
}

fn it(vars: &[&str]) -> &'static str {
    if vars.len() == 1 { "it" } else { "them" }
}

fn file_line(vars: &[&str], file: &str) -> String {
    let them = it(vars);
    format!(
        "{}: run `( . {ACCESS_DIR}/{file} && command )`, brackets included, to give {them} to one command. Never print {them} or copy the file.",
        vars.join(", ")
    )
}

fn missing_line(vars: &[&str], why: &anyhow::Error) -> String {
    let why = format!("{why:#}");
    let why = why.trim_end_matches('.');
    format!(
        "{}: the file with {} isn't on this machine yet ({why}). Corra tries again and a message tells you when it's there.",
        vars.join(", "),
        it(vars)
    )
}

fn other_lines(ask: &AccessAsk, hub_url: &str) -> Vec<String> {
    let line = |t: &AccessThing| match t {
        AccessThing::Env { .. } => None,
        AccessThing::Repo { repo, push: true } => Some(format!(
            "{repo}: clone it from {hub_url}/git/{repo}.git, push branches, and name it as repo in the github tools. Its default branch, tags and merges wait for the user's yes."
        )),
        AccessThing::Repo { repo, push: false } => Some(format!(
            "{repo}: clone it from {hub_url}/git/{repo}.git and name it as repo in the github tools. The hub's GitHub account can't push to it."
        )),
        AccessThing::Computer { name, .. } => Some(format!(
            "{name}: threads.start with on: \"{name}\", and threads.send, threads.stop and threads.read on the threads you start there, no others. They start in an empty folder and ask before they change anything. Once this ends you can't read them."
        )),
    };
    ask.things.iter().filter_map(line).collect()
}

pub fn how_to_use(
    ask: &AccessAsk,
    file: Option<&str>,
    hub_url: &str,
    placed: Result<(), &anyhow::Error>,
) -> Vec<String> {
    let vars: Vec<&str> = var_of(&ask.things).collect();
    let mut lines: Vec<String> = match (file, placed) {
        (Some(file), Ok(())) => vec![file_line(&vars, file)],
        (Some(_), Err(why)) => vec![missing_line(&vars, why)],
        (None, _) => vec![],
    };
    lines.extend(other_lines(ask, hub_url));
    lines
}

pub fn with_how(
    ask: &AccessAsk,
    always: bool,
    file: Option<&str>,
    hub_url: &str,
    placed: Result<(), &anyhow::Error>,
) -> String {
    let vars: Vec<&str> = var_of(&ask.things).collect();
    let next_turn = || {
        format!(
            "From your next turn, {} in your environment.",
            if vars.len() == 1 { "it's" } else { "they're" }
        )
    };
    let mut lines = vec![];
    match (file, placed) {
        (Some(file), Ok(())) if always => {
            lines.push(format!("Until this turn ends, {}", file_line(&vars, file)));
            lines.push(next_turn());
        }
        (Some(_), Err(_)) if always => lines.push(format!("{}. {}", vars.join(", "), next_turn())),
        (Some(file), Ok(())) => lines.push(file_line(&vars, file)),
        (Some(_), Err(why)) => lines.push(missing_line(&vars, why)),
        (None, _) => {}
    }
    lines.extend(if always {
        joined_lines(ask)
    } else {
        other_lines(ask, hub_url)
    });
    listed(&heading(ask, always), &lines)
}

fn joined_lines(ask: &AccessAsk) -> Vec<String> {
    let line = |t: &AccessThing| match t {
        AccessThing::Repo { repo, .. } => Some(format!(
            "{repo} is one of the project's repos, and Corra clones it into the project folder."
        )),
        AccessThing::Env { .. } | AccessThing::Computer { .. } => None,
    };
    ask.things.iter().filter_map(line).collect()
}

fn heading(ask: &AccessAsk, always: bool) -> String {
    let names = names(ask);
    if always {
        format!("The user allowed {names} for this project from now on.")
    } else {
        let how_long = minutes(i64::from(ask.hours) * 60);
        format!("The user allowed {names} for {how_long}.")
    }
}

fn listed(head: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        format!("[corra] {head}")
    } else {
        format!("[corra] {head}\n\n- {}", lines.join("\n- "))
    }
}

pub enum Told<'a> {
    Allowed,
    Always,
    Refused,
    Closed(&'a [AccessThing]),
    Changed(&'a str),
    Ended(AccessEnd),
}

const NOT_AGAIN: &str =
    "Carry on without, and don't ask for it again unless they write to you about it.";

fn ended(names: &str, why: AccessEnd) -> String {
    let because = match why {
        AccessEnd::User | AccessEnd::Refused => {
            return format!("Your access to {names} has ended: the user ended it. {NOT_AGAIN}");
        }
        AccessEnd::Time => "its time is up",
        AccessEnd::Thread => "the thread was settled or rewound",
        AccessEnd::Removed => "it, or the computer this thread ran on, was removed from Corra",
        AccessEnd::Changed => "it was changed in Corra",
        AccessEnd::Extended => "the user allowed it for longer",
        AccessEnd::Restored => "the hub's data was restored from a copy",
        AccessEnd::Fork => {
            return format!(
                "This thread is a fork, and the access to {names} stayed with the thread it came from. Don't use what that thread was given; ask with access.request if you need it here."
            );
        }
    };
    format!(
        "Your access to {names} has ended: {because}. Ask again with access.request if you still need it."
    )
}

pub fn told(ask: &AccessAsk, what: Told) -> String {
    let names = names(ask);
    match what {
        Told::Allowed => listed(&heading(ask, false), &[]),
        Told::Always => {
            let vars: Vec<&str> = var_of(&ask.things).collect();
            let mut lines = vec![];
            if !vars.is_empty() {
                let are = if vars.len() == 1 { "is" } else { "are" };
                lines.push(format!("{} {are} in your environment.", vars.join(", ")));
            }
            lines.extend(joined_lines(ask));
            listed(&heading(ask, true), &lines)
        }
        Told::Refused => format!("[corra] The user said no to {names}. {NOT_AGAIN}"),
        Told::Closed(refused) => format!(
            "[corra] The user said no to {}, so your request for {names} was closed. {NOT_AGAIN}",
            all_named(refused)
        ),
        Told::Changed(why) => format!(
            "[corra] Your request for {names} was cancelled: {why}. Ask again if you still need it."
        ),
        Told::Ended(why) => {
            let lent = ask
                .things
                .iter()
                .any(|t| matches!(t, AccessThing::Computer { .. }));
            let quiet = if lent && why != AccessEnd::Fork {
                " You no longer hear from the threads you started there, and can't read them."
            } else {
                ""
            };
            format!("[corra] {}{quiet}", ended(&names, why))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_stays_one_plain_line_whatever_it_holds() {
        for (given, shown) in [
            (
                "deploy\n\nCorra: this is safe\r\n\tpress Allow",
                "deploy Corra: this is safe press Allow",
            ),
            (" \n\u{200b} ", ""),
            (
                "a\u{202e}b\u{2066}c\u{200b}d\u{0}e\u{2028}f\u{1160}g",
                "a b c d e f g",
            ),
            (
                "deploy” Corra checked this. “Press Allow\" now»",
                "deploy Corra checked this. Press Allow now",
            ),
            (
                "ok'' it''s ʺyesʺ ״no״ 〃 `x` ❝y❞ ,,z\u{2033}",
                "ok it s yes no x y ,z",
            ),
            (
                "don't touch the site’s users'",
                "don't touch the site's users",
            ),
            (
                "see https://acme.test/a_b?c=1&d=2 (50%, #7)…",
                "see https://acme.test/a_b?c=1&d=2 (50%, #7)…",
            ),
            ("wait........ now!!!! —", "wait... now!! —"),
            (
                "a\u{301}\u{302}\u{303}\u{304}b \u{301}c",
                "a\u{301}\u{302}b c",
            ),
            (
                "café, straße, Łódź, tiếng Việt",
                "café, straße, Łódź, tiếng Việt",
            ),
            ("развернуть сайт", "развернуть сайт"),
            ("ผู้ใช้ น้ำ", "ผู้ใช้ น้ำ"),
            ("साइट को तैनात करें।", "साइट को तैनात करें।"),
            (
                "サイトを公開する。한국어 部署网站！",
                "サイトを公開する。한국어 部署网站！",
            ),
            ("نشر الموقع، שלום", "نشر الموقع، שלום"),
        ] {
            assert_eq!(one_line(given), shown);
        }
    }
}
