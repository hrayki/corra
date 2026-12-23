use corra_proto::Project;

use crate::hub::Hub;

pub fn render(p: &Project, env_names: &[&str]) -> String {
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
    pub fn runtime_context(&self, p: &Project, given: &[(String, String)]) -> String {
        render(
            p,
            &given.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
        )
    }
}
