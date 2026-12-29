use anyhow::Result;
use corra_proto::{MachineId, Project};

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

fn render(p: &Project, here: Option<&Here>, env_names: &[&str]) -> String {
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
    ) -> Result<String> {
        let names: Vec<&str> = given.iter().map(|(k, _)| k.as_str()).collect();
        Ok(render(p, self.here(machine).await?.as_ref(), &names))
    }
}
