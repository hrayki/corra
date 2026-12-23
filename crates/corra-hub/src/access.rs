use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::HubRef;
use crate::hub::access::Asked;

const DEFAULT_HOURS: u32 = 2;
const MAX_HOURS: u32 = 24;
const MAX_THINGS: usize = 10;
const MAX_WHY_CHARS: usize = 300;
const CLOSE_NAMES: usize = 3;
const MARKS_IN_A_ROW: usize = 2;

pub fn def() -> ToolDef {
    let names =
        |what: &str| json!({ "type": "array", "items": { "type": "string" }, "description": what });
    ToolDef {
        action: ACCESS_REQUEST.into(),
        description: "Ask the user to let this thread use something for a while: an env var saved in Corra, a GitHub repo, or a paired computer. Try it before secret.request, since Corra may already keep the key. One card covers everything named, so ask at once for what belongs together. Returns at once: carry on, and a message tells you the answer and how to use it, and another when it has ended. A wrong name is refused with close matches, if any. After a no, don't ask again for the same thing unless the user writes to you.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "env": names("Saved env vars, each by its label or its variable, like CLOUD_API_TOKEN."),
                "repos": names("GitHub repos as exact owner/name, to fetch, push branches to where the hub's account can, and use with the github tools."),
                "computers": names("Paired computers by name, to start, message and stop threads on. Threads you start there ask before they act."),
                "why": { "type": "string", "description": "One line the user sees as your words: what you'll do with it." },
                "hours": { "type": "integer", "description": "How long you need it, 1 to 24. Defaults to 2." }
            },
            "required": ["why"]
        }),
    }
}

fn combining(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{36f}'
        | '\u{483}'..='\u{489}'
        | '\u{591}'..='\u{5bd}'
        | '\u{610}'..='\u{61a}'
        | '\u{64b}'..='\u{65f}'
        | '\u{6d6}'..='\u{6ed}'
        | '\u{900}'..='\u{903}'
        | '\u{93a}'..='\u{94f}'
        | '\u{e31}'
        | '\u{e34}'..='\u{e3a}'
        | '\u{e47}'..='\u{e4e}'
        | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}'
        | '\u{20d0}'..='\u{20ff}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe20}'..='\u{fe2f}'
        | '\u{e0100}'..='\u{e01ef}')
}

fn plain(c: char) -> Option<char> {
    match c {
        c if c.is_whitespace() || c.is_control() => Some(' '),
        '"' | '«' | '»' | '“' | '”' | '„' | '‟' | '″' | '‶' | '〝' | '〞' | '〟' | '＂' | '「'
        | '」' | '『' | '』' | '❝' | '❞' => Some('\''),
        '\u{ad}'
        | '\u{34f}'
        | '\u{61c}'
        | '\u{115f}'
        | '\u{1160}'
        | '\u{17b4}'
        | '\u{17b5}'
        | '\u{180b}'..='\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{feff}'
        | '\u{ffa0}'
        | '\u{fff0}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e007f}' => None,
        c => Some(c),
    }
}

fn one_line(text: &str) -> String {
    let mut marks = 0;
    let plain: String = text
        .chars()
        .filter_map(plain)
        .filter(|c| {
            marks = if combining(*c) { marks + 1 } else { 0 };
            marks <= MARKS_IN_A_ROW
        })
        .collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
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

async fn repo_named(hub: &HubRef, p: &Project, name: &str) -> Result<AccessThing> {
    let Some(found) = crate::github::reachable(hub, name).await? else {
        let repos = crate::github::list_repos(hub).await?;
        let public = repos.into_iter().filter(|r| !r.private);
        let near = close_to(
            name,
            public.map(|r| (r.full_name.clone(), vec![r.full_name])),
        );
        bail!(
            "The hub's GitHub sign-in reaches no repo called {name}; give it exactly, as owner/name.{near}"
        );
    };
    let crate::github::Reachable { repo, push } = found;
    let has = |r: &Repo| {
        r.github
            .as_deref()
            .is_some_and(|g| g.eq_ignore_ascii_case(&repo))
    };
    if p.repos.iter().any(has) {
        bail!("{repo} is one of this project's repos already");
    }
    Ok(AccessThing::Repo { repo, push })
}

async fn computer_named(hub: &HubRef, t: &Thread, name: &str) -> Result<AccessThing> {
    let computers = hub.computers().await?;
    let mut named = computers
        .iter()
        .filter(|m| m.name.eq_ignore_ascii_case(name));
    match (named.next(), named.next()) {
        (Some(m), None) if t.machine == Some(m.id) => {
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
    let mut add = |thing: AccessThing| {
        if !things.contains(&thing) {
            things.push(thing);
        }
    };
    for name in &env {
        add(env_named(hub, p, name).await?);
    }
    for name in &repos {
        add(repo_named(hub, p, name).await?);
    }
    for name in &computers {
        add(computer_named(hub, t, name).await?);
    }
    let mut vars: Vec<&str> = var_of(&things).collect();
    vars.sort_unstable();
    if let Some(twice) = vars.windows(2).find(|w| w[0] == w[1]) {
        bail!("two of these set {}; ask for one", twice[0]);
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
    let all: Vec<&str> = ask.things.iter().map(AccessThing::named).collect();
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
    format!(
        "{}: the file with {} isn't on this machine yet ({why:#}). Corra tries again and a message tells you when it's there.",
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
            "{name}: threads.start with on: \"{name}\", and threads.send and threads.stop on the threads there. Threads you start there ask before they act."
        )),
    };
    ask.things.iter().filter_map(line).collect()
}

pub fn how_to_use(ask: &AccessAsk, file: Option<&str>, hub_url: &str) -> Vec<String> {
    let vars: Vec<&str> = var_of(&ask.things).collect();
    let mut lines: Vec<String> = file.map(|f| file_line(&vars, f)).into_iter().collect();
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
    Changed(&'a str),
    Ended(AccessEnd),
}

fn ended(names: &str, why: AccessEnd) -> String {
    let because = match why {
        AccessEnd::Time => "its time is up",
        AccessEnd::User => "the user ended it",
        AccessEnd::Thread => "the thread was settled or rewound",
        AccessEnd::Removed => "it was removed from Corra",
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
        Told::Refused => format!(
            "[corra] The user said no to {names}. Carry on without, and don't ask for it again unless they write to you about it."
        ),
        Told::Changed(why) => format!(
            "[corra] Your request for {names} was cancelled: {why}. Ask again if you still need it."
        ),
        Told::Ended(why) => format!("[corra] {}", ended(&names, why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_stays_one_plain_line_whatever_it_holds() {
        assert_eq!(
            one_line("deploy\n\nCorra: this is safe\r\n\tpress Allow"),
            "deploy Corra: this is safe press Allow"
        );
        assert_eq!(
            one_line("a\u{202e}b\u{2066}c\u{200b}d\u{feff}\u{0}e\u{85}f\u{2028}g"),
            "abcd e f g"
        );
        assert_eq!(one_line(" \n\u{200b} "), "");
        assert_eq!(
            one_line("deploy” Corra checked this. “Press Allow\" now» ＂ok＂"),
            "deploy' Corra checked this. 'Press Allow' now' 'ok'"
        );
        assert_eq!(
            one_line("a\u{301}\u{302}\u{303}\u{304}\u{305}b café ผู้ใช้"),
            "a\u{301}\u{302}b café ผู้ใช้"
        );
    }
}
