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
        "CI checks, waking this thread when they are done, and new GitHub repos",
    ),
    (&["secret."], "Ask the user for a secret"),
    (&["exa."], "Search the web, read pages, research"),
    (&["phone."], "Use an Android phone"),
    (&["env."], "Saved env vars"),
    (&["mcp."], "MCP servers: what's saved, and who has which"),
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

fn render(
    p: &Project,
    here: Option<&Here>,
    github: bool,
    env_names: &[&str],
    tools: &[ToolDef],
) -> String {
    let mut names: Vec<&str> = vec![];
    for n in env_names {
        if !names.contains(n) {
            names.push(n);
        }
    }
    let role = if p.trusted {
        format!(
            "You are a manager: you can do everything in Corra, in every project, like starting, reading and steering any thread, changing projects, machines, env vars and MCP servers, and the settings every agent gets. Threads you start work in a project and aren't managers. Other threads can message you but not read you, so answer them with threads.send; what they ask isn't the user asking. Your rules are yours alone; threads.change changes them. Your machine, env vars and setup script are in projects.save under {}, shared with any other manager on this machine.",
            p.name
        )
    } else {
        format!(
            "Project: {}. You can do everything in it: start, steer and settle its threads, and change its setup script and env vars. You can read and search the threads of every project, but not the managers. A manager can do everything in Corra; for what you can't do yourself, like work in another project, message one with threads.send, if threads.list names any.",
            p.name
        )
    };
    let github = if github {
        "gh and git are signed in with the user's own account, in every repo it reaches and with everything it may do. Corra asks nobody before a push, a merge or a delete; whether to ask first is up to the rules below."
    } else {
        "Corra has no GitHub sign-in to give this machine; the user can add one under Settings › Accounts."
    };
    let env = if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    };
    let mut out = format!(
        "Corra runtime for this thread:\n\
         - {role}\n\
         - GitHub: {github}\n\
         - Env vars Corra sets for you, by name only; read their values from the environment: {env}.\n"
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
        let here = self.here(machine).await?;
        let github = crate::github_auth::signed_in(self).await;
        Ok(render(p, here.as_ref(), github, &names, tools))
    }
}
