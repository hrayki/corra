use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use corra_proto::AgentKind;
use corra_proto::runner::{AgentLaunch, RunnerRequest};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::agents::acp::login::Login;

const LIFETIME: Duration = Duration::from_secs(15 * 60);
const ENDED: &str = "This sign-in has ended. Start it again.";

struct Waiting {
    login: Login,
    since: Instant,
}

fn waiting() -> &'static Mutex<HashMap<String, Waiting>> {
    static WAITING: OnceLock<Mutex<HashMap<String, Waiting>>> = OnceLock::new();
    WAITING.get_or_init(Default::default)
}

fn finishing() -> &'static Mutex<HashMap<String, Arc<Notify>>> {
    static FINISHING: OnceLock<Mutex<HashMap<String, Arc<Notify>>>> = OnceLock::new();
    FINISHING.get_or_init(Default::default)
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
    let Some((login, asks)) = crate::agents::harness(agent).sign_in(launch).await? else {
        bail!("{} doesn't sign in on the machine", agent.name());
    };
    waiting().lock().unwrap().insert(
        id,
        Waiting {
            login,
            since: Instant::now(),
        },
    );
    Ok(json!({ "url": asks.url, "code": asks.code, "expires_at": asks.expires_at }))
}

async fn finish(id: &str, code: &str) -> Result<Value> {
    let Some(mut login) = take(|old, _| old == id).pop() else {
        bail!("{ENDED}");
    };
    let given_up = Arc::new(Notify::new());
    finishing()
        .lock()
        .unwrap()
        .insert(id.to_string(), given_up.clone());
    let finished = tokio::select! {
        done = login.finish(code) => Some(done),
        () = given_up.notified() => None,
        () = tokio::time::sleep(LIFETIME) => None,
    };
    finishing().lock().unwrap().remove(id);
    let Some(done) = finished else {
        login.stop().await;
        bail!("{ENDED}");
    };
    match done? {
        None => Ok(Value::Null),
        Some(why) => bail!("That sign-in didn't work{why}. Start it again for a new link."),
    }
}

async fn stop(id: &str) {
    if let Some(waits) = finishing().lock().unwrap().get(id) {
        waits.notify_one();
    }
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
