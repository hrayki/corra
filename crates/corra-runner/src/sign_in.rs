use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use corra_proto::AgentKind;
use corra_proto::runner::{AgentLaunch, RunnerRequest};
use serde_json::{Value, json};

use crate::agents::acp::login::Login;

const LIFETIME: Duration = Duration::from_secs(15 * 60);

struct Waiting {
    login: Login,
    since: Instant,
}

fn waiting() -> &'static Mutex<HashMap<String, Waiting>> {
    static WAITING: OnceLock<Mutex<HashMap<String, Waiting>>> = OnceLock::new();
    WAITING.get_or_init(Default::default)
}

fn take(pick: impl Fn(&str, &Waiting) -> bool) -> Vec<Login> {
    let mut all = waiting().lock().unwrap();
    let gone: Vec<String> = all
        .iter()
        .filter(|(id, w)| pick(id, w))
        .map(|(id, _)| id.clone())
        .collect();
    gone.into_iter()
        .filter_map(|id| all.remove(&id))
        .map(|w| w.login)
        .collect()
}

async fn stop_all(logins: Vec<Login>) {
    for mut login in logins {
        login.stop().await;
    }
}

async fn start(id: String, agent: AgentKind, launch: AgentLaunch) -> Result<Value> {
    stop_all(take(|old, w| old == id || w.since.elapsed() > LIFETIME)).await;
    let Some((login, url)) = crate::agents::harness(agent).sign_in(launch).await? else {
        bail!("{} doesn't sign in on the machine", agent.name());
    };
    waiting().lock().unwrap().insert(
        id,
        Waiting {
            login,
            since: Instant::now(),
        },
    );
    Ok(json!({ "url": url }))
}

async fn finish(id: &str, code: &str) -> Result<Value> {
    let Some(mut login) = take(|old, _| old == id).pop() else {
        bail!("This sign-in has ended. Start it again.");
    };
    match login.finish(code).await? {
        None => Ok(Value::Null),
        Some(why) => bail!("That sign-in didn't work{why}. Start it again for a new link."),
    }
}

async fn stop(id: &str) {
    stop_all(take(|old, _| old == id)).await;
}

pub async fn handle(req: RunnerRequest) -> Result<Value> {
    if let RunnerRequest::AgentSignIn { id, agent, launch } = req {
        return start(id, agent, launch).await;
    }
    if let RunnerRequest::AgentSignInCode { id, code } = &req {
        return finish(id, code).await;
    }
    if let RunnerRequest::AgentSignInStop { id } = &req {
        stop(id).await;
    }
    Ok(Value::Null)
}
