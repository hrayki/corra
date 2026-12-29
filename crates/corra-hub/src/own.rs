use anyhow::{Result, anyhow, bail};
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::{EnvChange, HubRef, ProjectChange};
use crate::manage::when;

const ACTIONS: &[&str] = &["projects.setup", "env.set", "env.remove"];
const MAX_VALUE_BYTES: u64 = 64 << 10;

pub fn is_tool(action: &str) -> bool {
    ACTIONS.contains(&action)
}

pub fn defs() -> Vec<ToolDef> {
    let tool = |action: &str, description: &str, props: Value, required: &[&str]| ToolDef {
        action: action.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": props, "required": required }),
    };
    vec![
        tool(
            "projects.setup",
            "Show this project's settings, its setup script and the last setup's log. With script, replace it and run it on this machine (on a paired computer, once the user presses Run it); with run, run it again. It's bash, run in the project folder on every new machine and again when it changes, so it must be safe to run twice. It stops at the first command that fails. Put what the next machine needs there, like apt-get install -y ffmpeg or mise use -g node@22; a repo's own mise.toml is installed anyway.",
            json!({
                "script": { "type": "string", "description": "The whole new script. Empty for none." },
                "run": { "type": "boolean" }
            }),
            &[],
        ),
        tool(
            "env.set",
            "Save an env var for this project from a file on this machine, like the one secret.request returns, or change it. Every session of the project that starts afterwards gets it. One another project uses too stays as it is there.",
            json!({
                "var": { "type": "string", "description": "Like STRIPE_TEST_KEY." },
                "file": { "type": "string", "description": "The file that holds the value. Never write the value in the chat." }
            }),
            &["var", "file"],
        ),
        tool(
            "env.remove",
            "Delete one of this project's env vars that no other project uses.",
            json!({ "var": { "type": "string" } }),
            &["var"],
        ),
    ]
}

pub async fn run(
    hub: &HubRef,
    caller: &Thread,
    machine: MachineId,
    p: Project,
    action: &str,
    input: &Value,
) -> Result<Value> {
    match action {
        "projects.setup" => setup(hub, machine, p, input).await,
        "env.set" => set_env(hub, caller, p, input).await,
        "env.remove" => remove_env(hub, caller, p, input).await,
        _ => bail!("unknown tool {action}"),
    }
}

fn text<'a>(input: &'a Value, key: &str) -> Result<&'a str> {
    input[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("{key} is missing"))
}

async fn setup(hub: &HubRef, machine: MachineId, p: Project, input: &Value) -> Result<Value> {
    let script = input["script"].as_str().map(String::from);
    let saved = script.is_some();
    let run = saved || input["run"].as_bool().unwrap_or(false);
    let p = match script {
        Some(script) => {
            hub.change_project(
                p.id,
                ProjectChange {
                    script: Some(script),
                    by_agent_on: Some(machine),
                    ..Default::default()
                },
            )
            .await?
        }
        None => p,
    };
    let last = if run {
        Some(hub.prepare_setup_with(&p, machine, true).await?)
    } else {
        let mut all = hub.project_setups(p.id).await;
        let here = all.iter().position(|l| l.machine == machine);
        match here {
            Some(i) => Some(all.swap_remove(i)),
            None => all.into_iter().next(),
        }
    };
    let last = last.map(|l| json!({ "ok": l.ok, "at": when(l.at), "log": l.log }));
    if run {
        return Ok(json!({ "saved": saved, "setup": last }));
    }
    let computer = match p.default_machine {
        Some(m) => hub.db().machine(m).await?.filter(|m| hub.paired(m)),
        None => None,
    };
    let mut env = vec![];
    let projects = hub.db().projects().await?;
    for e in hub.env_secrets().await? {
        if p.env.contains(&e.key) {
            env.push(json!({ "var": e.var, "shared": others_use(&projects, p.id, &e.key) }));
        }
    }
    Ok(json!({
        "project": p.name,
        "runs_on": computer.as_ref().map_or(p.provider.as_str(), |m| m.name.as_str()),
        "size": p.size,
        "repos": p.repos.iter().map(|r| r.github.clone().unwrap_or_else(|| r.name.clone())).collect::<Vec<_>>(),
        "allow_main": p.allow_main,
        "rules": p.rules,
        "env": env,
        "script": p.script,
        "setup": last,
    }))
}

fn others_use(projects: &[Project], own: ProjectId, key: &str) -> bool {
    projects
        .iter()
        .any(|o| o.id != own && o.env.iter().any(|e| e == key))
}

pub(crate) async fn value_in_file(hub: &HubRef, caller: &Thread, file: &str) -> Result<String> {
    let (path, machine) = hub.file_source(caller.id, file).await?;
    let raw = hub
        .runner_request(
            machine,
            RunnerRequest::ReadFile {
                path,
                max_bytes: MAX_VALUE_BYTES,
            },
        )
        .await
        .map_err(|e| anyhow!("couldn't read {file} on this thread's machine: {e:#}"))?;
    if raw["truncated"].as_bool().unwrap_or(false) {
        bail!("an env var holds at most {} KB", MAX_VALUE_BYTES >> 10);
    }
    let value = raw["text"]
        .as_str()
        .filter(|v| !v.contains('\0'))
        .ok_or_else(|| anyhow!("{file} doesn't hold text"))?
        .trim_end_matches(['\r', '\n']);
    if value.is_empty() {
        bail!("{file} is empty");
    }
    Ok(value.to_string())
}

const STARTS_PROGRAMS: &[&str] = &[
    "ALL_PROXY",
    "BASH_ENV",
    "BROWSER",
    "CLASSPATH",
    "CURL_CA_BUNDLE",
    "CURL_HOME",
    "EDITOR",
    "ENV",
    "GOFLAGS",
    "GOPROXY",
    "HOME",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "IFS",
    "JAVA_TOOL_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "LESSCLOSE",
    "LESSOPEN",
    "GCONV_PATH",
    "GLIBC_TUNABLES",
    "MAKEFLAGS",
    "MANPAGER",
    "NODE_EXTRA_CA_CERTS",
    "NODE_OPTIONS",
    "NODE_PATH",
    "PAGER",
    "PATH",
    "PERL5LIB",
    "PERL5OPT",
    "PROMPT_COMMAND",
    "PS4",
    "PYTHONHOME",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "REQUESTS_CA_BUNDLE",
    "RUBYLIB",
    "RUBYOPT",
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTFLAGS",
    "SHELL",
    "SHELLOPTS",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
    "VISUAL",
    "ZDOTDIR",
    "_JAVA_OPTIONS",
];

const STEERS_AGENTS: &[&str] = &[
    "ANTHROPIC_",
    "CLAUDE_",
    "CODEX_",
    "CORRA_",
    "GEMINI_",
    "GOOGLE_GEMINI_",
    "OPENAI_",
    "OPENCODE_",
];

const STEERS_TOOLS: &[&str] = &[
    "BASH_FUNC_",
    "CARGO_",
    "DYLD_",
    "GH_",
    "GIT_",
    "LD_",
    "MISE_",
    "NPM_CONFIG_",
    "OPENSSL_",
    "PIP_",
    "SSH_",
    "UV_",
    "XDG_",
];

const KEYS: &[&str] = &["_KEY", "_TOKEN", "_SECRET", "_PASSWORD"];

fn refuse(var: &str) -> Result<()> {
    let name = var.to_ascii_uppercase();
    if STEERS_AGENTS.iter().any(|p| name.starts_with(p)) {
        bail!(
            "{var} is one Corra or this project's agents read, like a login, so only the user can save it. If the app needs the key, save it under another name, like APP_{name}"
        );
    }
    let steers =
        STEERS_TOOLS.iter().any(|p| name.starts_with(p)) && !KEYS.iter().any(|k| name.ends_with(k));
    if steers || STARTS_PROGRAMS.contains(&name.as_str()) {
        bail!(
            "{var} changes how programs start or what they talk to, so only the user can save it"
        );
    }
    Ok(())
}

async fn set_env(hub: &HubRef, caller: &Thread, p: Project, input: &Value) -> Result<Value> {
    let var = text(input, "var")?;
    refuse(var)?;
    let value = value_in_file(hub, caller, text(input, "file")?).await?;
    let saved = hub.env_secrets().await?;
    let now = saved
        .iter()
        .find(|e| e.var == var && p.env.contains(&e.key));
    let shared = match now {
        Some(e) => others_use(&hub.db().projects().await?, p.id, &e.key),
        None => false,
    };
    if let Some(e) = now.filter(|_| !shared) {
        hub.save_env(Some(&e.key), &e.label, var, Some(&value))
            .await?;
    } else {
        let base = format!("{var} ({})", p.name);
        let taken = |l: &str| saved.iter().any(|e| e.label.eq_ignore_ascii_case(l));
        let label = std::iter::once(base.clone())
            .chain((2..).map(|n| format!("{base} {n}")))
            .find(|l| !taken(l))
            .unwrap_or(base);
        let made = hub.save_env(None, &label, var, Some(&value)).await?;
        let change = ProjectChange {
            env: Some(EnvChange::Attach(made.key.clone())),
            ..Default::default()
        };
        if let Err(e) = hub.change_project(p.id, change).await {
            hub.delete_env(&made.key).await?;
            return Err(e);
        }
    }
    let what = if now.is_some() && !shared {
        "Changed"
    } else {
        "Saved"
    };
    hub.hub_notice(
        caller.id,
        NoticeLevel::Info,
        format!("{what} {var} for {}.", p.name),
    )
    .await;
    Ok(json!({
        "saved": var,
        "note": "This turn doesn't have it yet: use the file. The next message here and every session of the project that starts from now on gets it.",
    }))
}

async fn remove_env(hub: &HubRef, caller: &Thread, p: Project, input: &Value) -> Result<Value> {
    let var = text(input, "var")?;
    let saved = hub.env_secrets().await?;
    let e = saved
        .iter()
        .find(|e| e.var == var && p.env.contains(&e.key))
        .ok_or_else(|| anyhow!("{} has no env var {var}", p.name))?;
    if others_use(&hub.db().projects().await?, p.id, &e.key) {
        bail!("other projects use {var} too, so only the user or a manager can remove it");
    }
    hub.delete_env(&e.key).await?;
    hub.hub_notice(
        caller.id,
        NoticeLevel::Info,
        format!("Removed {var} from {}.", p.name),
    )
    .await;
    Ok(json!({ "removed": var }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_saves_keys_but_nothing_that_steers_programs_or_signs_agents_in() {
        for ok in [
            "STRIPE_TEST_KEY",
            "CLOUDFLARE_ACCOUNT_ID",
            "RADAR_URL",
            "GITHUB_TOKEN",
            "CARGO_REGISTRY_TOKEN",
            "APP_ANTHROPIC_API_KEY",
        ] {
            assert!(refuse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "PATH",
            "ld_preload",
            "LD_PRELOAD",
            "BASH_ENV",
            "NODE_OPTIONS",
            "GIT_SSH_COMMAND",
            "npm_config_script_shell",
            "HTTPS_PROXY",
            "https_proxy",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_AUTH_TOKEN",
            "CODEX_API_KEY",
            "CORRA_TOKEN",
            "GCONV_PATH",
            "CORRA_HUB",
        ] {
            assert!(refuse(bad).is_err(), "{bad}");
        }
    }
}
