use anyhow::Result;
use corra_proto::{MachineId, Project, ToolDef};

use crate::hub::Hub;

enum Lasts {
    Computer,
    Until(i64),
    Sleeps,
    StaysUp,
}

struct Here {
    name: String,
    lasts: Lasts,
}

impl Here {
    fn line(&self) -> String {
        let name = &self.name;
        match self.lasts {
            Lasts::Computer => {
                format!("{name}, the user's own computer. Everything here is theirs.")
            }
            Lasts::Until(at) => format!(
                "{name}, a temporary one. It's deleted with everything on it once this thread is settled, and at {} at the latest, so push what should stay.",
                crate::manage::when(at)
            ),
            Lasts::Sleeps => format!(
                "{name}. It sleeps when nothing here works: files stay, but programs you left running may stop. To go on later, end your turn with reminders.set, or github.checks with wake for CI."
            ),
            Lasts::StaysUp => format!("{name}."),
        }
    }
}

const TOOL_GROUPS: &[(&[&str], &str)] = &[
    (
        &["threads."],
        "Start, read, search and message other threads",
    ),
    (
        &["files.show", "files.download"],
        "Show the user a picture or a page, or give them a file",
    ),
    (&["files."], "Files on another thread's machine"),
    (
        &["reminders."],
        "Wake this thread later, so the machine can sleep",
    ),
    (
        &["github."],
        "GitHub, and waking this thread when CI is done",
    ),
    (
        &["secret.", "access."],
        "Ask the user for a secret or for access to something",
    ),
    (&["exa."], "Search the web, read pages, research"),
    (&["phone."], "Use an Android phone"),
    (&["env."], "Saved env vars"),
    (
        &["projects.", "machines.", "servers."],
        "Projects, their setup, and machines",
    ),
    (
        &["agents."],
        "What every agent gets: rules, skills, identity",
    ),
    (&["usage."], "How much of an agent's usage limits is left"),
];

fn tools_line(tools: &[ToolDef]) -> String {
    let mut left: Vec<&ToolDef> = tools.iter().collect();
    let mut out = "- Corra's tools, all of them by name. You may not see their definitions yet: look a tool up before you first use it, and search for it when you can't call it.\n".to_string();
    for (starts, what) in TOOL_GROUPS.iter().chain(&[(&[""][..], "More")]) {
        let (here, rest): (Vec<_>, Vec<_>) = left
            .into_iter()
            .partition(|t| starts.iter().any(|s| t.action.starts_with(s)));
        left = rest;
        if !here.is_empty() {
            let names: Vec<String> = here.iter().map(|t| t.mcp_name()).collect();
            out.push_str(&format!("  - {what}: {}\n", names.join(", ")));
        }
    }
    out
}

fn render(p: &Project, here: Option<&Here>, env_names: &[&str], tools: &[ToolDef]) -> String {
    let mut names: Vec<&str> = vec![];
    for n in env_names {
        if !names.contains(n) {
            names.push(n);
        }
    }
    let role = if p.trusted {
        "It is a manager project: you have the tools that manage Corra (projects, machines, env vars, the settings every agent gets, and threads in every project), and gh and git on github.com use the hub's GitHub sign-in while every open thread on this machine is a manager thread."
    } else {
        "It is not a manager project: this machine reaches only this project's repos and holds none of the hub's keys, and its threads can read every thread but can't control a manager project's threads or threads on a paired computer or a manager machine other than this one, unless the user allows more when you call access.request."
    };
    let (allow, main) = match (p.trusted, p.allow_main) {
        (true, _) => (
            "on",
            "Corra doesn't block it, in any repo; whether to ask first is up to the rules below",
        ),
        (false, true) => (
            "on",
            "Corra doesn't block it, in this project's repos; whether to ask first is up to the rules below",
        ),
        (false, false) => (
            "off",
            "each waits for the user's yes in this thread; other branches push without asking",
        ),
    };
    let env = if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    };
    let mut out = format!(
        "Corra runtime for this thread:\n\
         - Project: {name}. {role}\n\
         - Pushing to the default branch or a tag, and merging pull requests (allow_main is {allow}): {main}.\n\
         - Env vars Corra sets for you, by name only; read their values from the environment: {env}.\n",
        name = p.name,
    );
    if let Some(here) = here {
        out.push_str(&format!("- Machine: {}\n", here.line()));
    }
    if p.repos.len() > 1 {
        let repos: Vec<String> = p
            .repos
            .iter()
            .map(|r| match &r.github {
                Some(g) => format!("`{}/` ({g})", r.name),
                None => format!("`{}/`", r.name),
            })
            .collect();
        out.push_str(&format!(
            "- The project folder holds its repos: {}.\n",
            repos.join(", ")
        ));
    }
    if !tools.is_empty() {
        out.push_str(&tools_line(tools));
    }
    out
}

impl Hub {
    async fn here(&self, machine: MachineId) -> Result<Option<Here>> {
        let Some(m) = self.db().machine(machine).await? else {
            return Ok(None);
        };
        let sleeps = self
            .providers()
            .get(&m.provider)
            .is_some_and(|p| p.sleeps());
        let lasts = if self.paired(&m) {
            Lasts::Computer
        } else if let Some(e) = self.ephemeral_info(machine).await {
            Lasts::Until(e.expires_at)
        } else if sleeps {
            Lasts::Sleeps
        } else {
            Lasts::StaysUp
        };
        Ok(Some(Here {
            name: m.name,
            lasts,
        }))
    }

    pub async fn runtime_context(
        &self,
        p: &Project,
        machine: MachineId,
        given: &[(String, String)],
        tools: &[ToolDef],
    ) -> Result<String> {
        let names: Vec<&str> = given.iter().map(|(k, _)| k.as_str()).collect();
        Ok(render(p, self.here(machine).await?.as_ref(), &names, tools))
    }
}
