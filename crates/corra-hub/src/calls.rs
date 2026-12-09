use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::future::ready;

use crate::hub::HubRef;

const EARLIER_TURNS: i64 = 6;

pub fn from_runner(
    hub: &HubRef,
    machine: MachineId,
    tx: &tokio::sync::mpsc::UnboundedSender<HubMsg>,
    msg: RunnerMsg,
) -> Result<()> {
    match msg {
        RunnerMsg::AgentUsage { usage } => {
            crate::usage::ingest_usage(hub, usage);
            Ok(())
        }
        RunnerMsg::Call {
            id,
            thread,
            turn,
            action,
            input,
        } => {
            if !hub.machine_of(thread).is_some_and(|m| m == machine) {
                crate::hub::tell(
                    tx,
                    HubMsg::CallResult {
                        id,
                        ok: None,
                        err: Some("not your thread".into()),
                    },
                );
                return Ok(());
            }
            let hub = hub.clone();
            let route = crate::hub::CallRoute::new(machine, id, tx.clone());
            tokio::spawn(async move {
                let r = crate::tools::call_routed(
                    &hub,
                    machine,
                    Some(&route),
                    thread,
                    &turn,
                    &action,
                    input,
                )
                .await;
                route.reply(r);
                hub.forget_route(&route);
            });
            Ok(())
        }
        msg @ (RunnerMsg::Hello { .. }
        | RunnerMsg::SyncLocalThread { .. }
        | RunnerMsg::Event { .. }
        | RunnerMsg::Delta { .. }
        | RunnerMsg::ThreadStatus { .. }
        | RunnerMsg::Status { .. }
        | RunnerMsg::Agents { .. }
        | RunnerMsg::TermOutput { .. }
        | RunnerMsg::TermExit { .. }
        | RunnerMsg::Took { .. }
        | RunnerMsg::ThreadEnded { .. }
        | RunnerMsg::Reply { .. }) => hub.from_runner(machine, tx, msg),
    }
}

fn value<T: serde::Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

fn misrouted() -> anyhow::Error {
    anyhow!("the hub sent a call to the wrong handler")
}

pub fn exec_call(hub: &HubRef, call: AppCall) -> BoxFuture<'_, Result<Value>> {
    match call {
        call @ AppCall::Earlier { .. } => Box::pin(earlier(hub, call)),
        call @ AppCall::EventDetail { .. } => Box::pin(event_detail(hub, call)),
        call @ AppCall::Find { .. } => Box::pin(find_call(hub, call)),
        call @ AppCall::CreateProject { .. } => Box::pin(create_project(hub, call)),
        call @ AppCall::AddRepo { .. } => Box::pin(add_repo(hub, call)),
        call @ AppCall::RemoveRepo { .. } => Box::pin(remove_repo(hub, call)),
        call @ AppCall::DeleteProject { .. } => Box::pin(delete_project(hub, call)),
        call @ AppCall::WakeProject { .. } => Box::pin(wake_project(hub, call)),
        call @ AppCall::SleepProject { .. } => Box::pin(sleep_project(hub, call)),
        call @ AppCall::RerunSetup { .. } => Box::pin(rerun_setup(hub, call)),
        AppCall::ProjectSetupLog { project } => Box::pin(ready(hub.project_runtime_info(project))),
        call @ AppCall::ResetMachine { .. } => Box::pin(reset_machine(hub, call)),
        AppCall::ListRepos => Box::pin(crate::github::list_repos(hub)),
        AppCall::ListSetups => {
            Box::pin(async move { crate::kit::setups(hub).await.and_then(value) })
        }
        call @ AppCall::UpdateProject { .. } => Box::pin(update_project(hub, call)),
        call @ AppCall::ThreadPr { .. } => Box::pin(thread_pr(hub, call)),
        call @ AppCall::CreateThread { .. } => Box::pin(create_thread(hub, call)),
        call @ AppCall::Send { .. } => Box::pin(send_call(hub, call)),
        call @ AppCall::DeleteThread { .. } => Box::pin(delete_thread(hub, call)),
        call @ AppCall::Unqueue { .. } => Box::pin(unqueue(hub, call)),
        AppCall::Interrupt { thread } => Box::pin(ready(
            hub.interrupt(thread)
                .map(|unsent| json!({ "unsent": unsent })),
        )),
        call @ AppCall::MarkSeen { .. } => Box::pin(mark_seen(hub, call)),
        call @ AppCall::MarkUnread { .. } => Box::pin(mark_unread(hub, call)),
        call @ AppCall::SetResume { .. } => Box::pin(set_resume(hub, call)),
        call @ AppCall::CancelReminder { .. } => Box::pin(cancel_reminder(hub, call)),
        call @ AppCall::StopAgent { .. } => Box::pin(stop_agent(hub, call)),
        call @ AppCall::Respond { .. } => Box::pin(respond(hub, call)),
        call @ AppCall::AnswerSecret { .. } => Box::pin(answer_secret(hub, call)),
        call @ AppCall::UpdateThread { .. } => Box::pin(update_thread(hub, call)),
        call @ AppCall::MoveThread { .. } => Box::pin(move_thread(hub, call)),
        call @ AppCall::ForkThread { .. } => Box::pin(fork_thread(hub, call)),
        call @ AppCall::RewindThread { .. } => Box::pin(rewind_thread(hub, call)),
        AppCall::ClaudeSessions { machine } => Box::pin(crate::import::sessions(hub, machine)),
        call @ AppCall::ImportSession { .. } => Box::pin(import_session(hub, call)),
        call @ AppCall::UpdateMachine { .. } => Box::pin(update_machine(hub, call)),
        AppCall::CreatePairingCode { name } => Box::pin(ready(Ok(hub.pairing_command(name)))),
        call @ AppCall::UpdateRunner { .. } => Box::pin(update_runner(hub, call)),
        call @ AppCall::RemoveMachine { .. } => Box::pin(remove_machine(hub, call)),
        call @ AppCall::DestroyMachine { .. } => Box::pin(destroy_machine(hub, call)),
        call @ AppCall::TermOpen { .. } => Box::pin(term_open(hub, call)),
        call @ AppCall::TermAttach { .. } => Box::pin(term_attach(hub, call)),
        call @ AppCall::TermInput { .. } => Box::pin(term_input(hub, call)),
        call @ AppCall::TermResize { .. } => Box::pin(term_resize(hub, call)),
        call @ AppCall::TermClose { .. } => Box::pin(term_close(hub, call)),
        call @ AppCall::Changes { .. } => Box::pin(changes(hub, call)),
        call @ AppCall::ListFolders { .. } => Box::pin(list_folders(hub, call)),
        call @ AppCall::ListDir { .. } => Box::pin(list_dir(hub, call)),
        call @ AppCall::ReadFile { .. } => Box::pin(read_file(hub, call)),
        call @ AppCall::PrepareDownload { .. } => Box::pin(prepare_download(hub, call)),
        call @ AppCall::Git { .. } => Box::pin(git_call(hub, call)),
        AppCall::ListEnv => Box::pin(ready(hub.env_secrets().and_then(value))),
        call @ AppCall::SetEnv { .. } => Box::pin(set_env(hub, call)),
        call @ AppCall::DeleteEnv { .. } => Box::pin(delete_env(hub, call)),
        call @ AppCall::SetSecret { .. } => Box::pin(set_secret(hub, call)),
        call @ AppCall::DeleteSecret { .. } => Box::pin(delete_secret(hub, call)),
        AppCall::ListSecrets => Box::pin(ready(hub.credential_names().and_then(value))),
        AppCall::GithubAuth => Box::pin(ready(value(crate::github_auth::status(hub)))),
        AppCall::GithubSignIn => {
            Box::pin(async move { crate::github_auth::start(hub).await.and_then(value) })
        }
        AppCall::GithubCancelSignIn => Box::pin(github_cancel_sign_in(hub)),
        AppCall::GithubSignOut => Box::pin(github_sign_out(hub)),
        AppCall::ListProviders => Box::pin(ready(value(hub.providers().info(hub)))),
        AppCall::ListTools => Box::pin(ready(value(crate::tools::info(hub)))),
        AppCall::DbStats => Box::pin(ready(Ok(json!({ "db_bytes": hub.db().size_bytes().ok() })))),
        call @ AppCall::HubVersion { .. } => Box::pin(hub_version(hub, call)),
        call @ AppCall::SwitchHub { .. } => Box::pin(switch_hub(call)),
        AppCall::Sessions => Box::pin(ready(crate::auth::list_sessions(hub, None))),
        call @ AppCall::RevokeSession { .. } => Box::pin(revoke_session(hub, call)),
        AppCall::GetSettings => Box::pin(ready(value(hub.settings()))),
        call @ AppCall::SetSettings { .. } => Box::pin(set_settings(hub, call)),
        call @ AppCall::SetPick { .. } => Box::pin(set_pick(hub, call)),
        AppCall::RefreshUsage { agent } => Box::pin(crate::usage::refresh_for(hub, agent)),
        call @ AppCall::UsageStats { .. } => Box::pin(usage_stats(hub, call)),
        AppCall::Subscribe { .. }
        | AppCall::Unsubscribe { .. }
        | AppCall::Presence { .. }
        | AppCall::PushKey
        | AppCall::PushSubscribe { .. }
        | AppCall::PushUnsubscribe
        | AppCall::PushTest
        | AppCall::Ping => Box::pin(ready(Ok(Value::Null))),
    }
}

async fn earlier(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Earlier {
        thread,
        before_seq,
        to_seq,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        let hub = hub.clone();
        let h = tokio::task::spawn_blocking(move || -> Result<_> {
            let turns = match to_seq {
                Some(to) => EARLIER_TURNS.max(hub.turns_down_to(thread, before_seq, to)?),
                None => EARLIER_TURNS,
            };
            let mut h = hub.history_before(thread, before_seq, turns)?;
            crate::hub::threads::slim_events(&mut h.events);
            Ok(h)
        })
        .await??;
        json!({ "events": h.events, "from_seq": h.from_seq, "earlier": h.earlier })
    })
}

async fn event_detail(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::EventDetail { thread, seq } = call else {
        return Err(misrouted());
    };
    Ok({
        let hub = hub.clone();
        let ev = tokio::task::spawn_blocking(move || hub.db().event_at(thread, seq)).await??;
        serde_json::to_value(ev.ok_or_else(|| anyhow!("no such event"))?)?
    })
}

async fn find_call(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Find { thread, query } = call else {
        return Err(misrouted());
    };
    Ok({
        let hub = hub.clone();
        serde_json::to_value(tokio::task::spawn_blocking(move || hub.find(thread, &query)).await??)?
    })
}

async fn create_project(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::CreateProject {
        name,
        repos,
        machine,
        path,
        provider,
        kind,
        size,
        setup,
        env,
        permission_mode,
        allow_main,
        trusted,
    } = call
    else {
        return Err(misrouted());
    };
    Ok(serde_json::to_value(hub.create_project(
        crate::hub::NewProject {
            name,
            repos,
            machine,
            path,
            provider,
            kind,
            size,
            setup,
            env,
            permission_mode,
            allow_main: allow_main.unwrap_or(false),
            trusted: trusted.unwrap_or(false),
        },
    )?)?)
}

async fn add_repo(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::AddRepo { project, github } = call else {
        return Err(misrouted());
    };
    Ok({
        let (p, awake) = hub.attach_repo(project, &github)?;
        if let Some(m) = awake {
            let hub = hub.clone();
            tokio::spawn(async move {
                if let Err(e) = crate::kit::prepare(&hub, &p, m).await {
                    tracing::warn!(project = %p.name, "couldn't set up the new repo: {e:#}");
                }
            });
        }
        Value::Null
    })
}

async fn remove_repo(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::RemoveRepo { project, name } = call else {
        return Err(misrouted());
    };
    Ok({ serde_json::to_value(hub.remove_repo(project, &name)?)? })
}

async fn delete_project(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::DeleteProject { project } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.delete_project(project).await?;
        Value::Null
    })
}

async fn wake_project(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::WakeProject { project } = call else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.wake_project(project).await?;
        json!({ "machine": m })
    })
}

async fn sleep_project(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::SleepProject { project } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.sleep_project(project).await?;
        Value::Null
    })
}

async fn rerun_setup(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::RerunSetup { project } = call else {
        return Err(misrouted());
    };
    Ok(serde_json::to_value(hub.rerun_setup(project).await?)?)
}

async fn reset_machine(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ResetMachine { project } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::lifecycle::reset_project(hub, project).await?;
        Value::Null
    })
}

async fn update_project(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::UpdateProject {
        project,
        repos,
        default_machine,
        provider,
        kind,
        size,
        settings,
        setup,
        env,
        allow_main,
        trusted,
    } = call
    else {
        return Err(misrouted());
    };
    Ok(serde_json::to_value(hub.change_project(
        project,
        crate::hub::ProjectChange {
            repos,
            default_machine,
            provider,
            kind,
            size,
            settings,
            setup,
            env,
            allow_main,
            trusted,
        },
    )?)?)
}

async fn thread_pr(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ThreadPr {
        thread,
        repo,
        branch,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        let t = hub
            .db()
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let p = hub
            .db()
            .project(t.project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        crate::github::branch_pr(hub, &p, repo.as_deref(), &branch).await?
    })
}

async fn create_thread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::CreateThread {
        project,
        agent,
        machine,
        cwd,
        settings,
        input,
        fresh,
        max_hours,
    } = call
    else {
        return Err(misrouted());
    };
    Ok(serde_json::to_value(
        hub.create_thread_full(
            project,
            agent,
            machine,
            cwd.map_or(crate::hub::Cwd::Project, crate::hub::Cwd::Picked),
            settings,
            input,
            fresh.unwrap_or(false),
            max_hours,
        )
        .await?,
    )?)
}

async fn send_call(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Send {
        thread,
        input,
        settings,
        queue,
        client_id,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        let queued = hub
            .send_once(thread, input, settings, queue, client_id)
            .await?;
        json!({ "queued": queued })
    })
}

async fn delete_thread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::DeleteThread { thread } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.delete_thread(thread).await?;
        Value::Null
    })
}

async fn unqueue(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Unqueue { thread, item, send } = call else {
        return Err(misrouted());
    };
    Ok({
        let queued = hub
            .unqueue(thread, &item)?
            .ok_or_else(|| anyhow!("that message already went"))?;
        if send {
            hub.send(thread, queued.input, None, false).await?;
        }
        Value::Null
    })
}

async fn mark_seen(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::MarkSeen { thread, seq } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.mark_seen(thread, seq)?;
        Value::Null
    })
}

async fn mark_unread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::MarkUnread { thread } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.mark_unread(thread)?;
        Value::Null
    })
}

async fn set_resume(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::SetResume { thread, on } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::schedule::set_resume(hub, thread, on)?;
        Value::Null
    })
}

async fn cancel_reminder(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::CancelReminder { thread, reminder } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::reminders::cancel(hub, thread, &reminder)?;
        Value::Null
    })
}

async fn stop_agent(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::StopAgent { thread, tool } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.stop_task(thread, tool)?;
        Value::Null
    })
}

async fn respond(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Respond {
        thread,
        request,
        response,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        hub.until_attached(&request).await;
        hub.respond(thread, request, response)?;
        Value::Null
    })
}

async fn answer_secret(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::AnswerSecret {
        thread,
        request,
        value,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        hub.until_attached(&request).await;
        hub.answer_secret(thread, request, value)?;
        Value::Null
    })
}

async fn update_thread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::UpdateThread {
        thread,
        title,
        pinned,
        settled,
        hidden,
        settings,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        hub.change_thread(
            thread,
            crate::hub::ThreadChange {
                title,
                pinned,
                settled,
                hidden,
                settings,
            },
        )?;
        Value::Null
    })
}

async fn move_thread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::MoveThread { thread, machine } = call else {
        return Err(misrouted());
    };
    Ok({ serde_json::to_value(hub.move_thread(thread, machine).await?)? })
}

async fn fork_thread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ForkThread { thread, turn } = call else {
        return Err(misrouted());
    };
    Ok({ serde_json::to_value(hub.fork_thread(thread, turn).await?)? })
}

async fn rewind_thread(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::RewindThread { thread, turn } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.rewind_thread(thread, turn).await?;
        Value::Null
    })
}

async fn import_session(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ImportSession {
        machine,
        session,
        project,
    } = call
    else {
        return Err(misrouted());
    };
    crate::import::session(hub, machine, &session, project).await
}

async fn update_machine(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::UpdateMachine {
        machine,
        name,
        use_hub_claude,
        apply_kit,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        hub.change_machine(machine, name.as_deref(), use_hub_claude, apply_kit)?;
        Value::Null
    })
}

async fn update_runner(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::UpdateRunner { machine } = call else {
        return Err(misrouted());
    };
    Ok({
        if !hub.runner_connected(machine) {
            anyhow::bail!("that machine isn't connected");
        }
        hub.runner_request_timeout(
            machine,
            RunnerRequest::UpdateRunner,
            Duration::from_secs(15),
        )
        .await?
    })
}

async fn remove_machine(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::RemoveMachine { machine } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::lifecycle::remove_paired(hub, machine).await?;
        Value::Null
    })
}

async fn destroy_machine(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::DestroyMachine { machine } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::lifecycle::delete_machine(hub, machine).await?;
        Value::Null
    })
}

async fn term_open(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::TermOpen { thread, cols, rows } = call else {
        return Err(misrouted());
    };
    Ok({ json!({ "term": hub.open_term(thread, cols, rows).await? }) })
}

async fn term_attach(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::TermAttach { thread, term } = call else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.term_machine(thread, &term)?;
        hub.runner_request(m, RunnerRequest::TermAttach { term })
            .await?
    })
}

async fn term_input(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::TermInput { thread, term, data } = call else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.term_machine(thread, &term)?;
        hub.send_runner_pub(m, HubMsg::TermInput { term, data })?;
        Value::Null
    })
}

async fn term_resize(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::TermResize {
        thread,
        term,
        cols,
        rows,
    } = call
    else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.term_machine(thread, &term)?;
        hub.send_runner_pub(m, HubMsg::TermResize { term, cols, rows })?;
        Value::Null
    })
}

async fn term_close(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::TermClose { thread, term } = call else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.term_machine(thread, &term)?;
        hub.send_runner_pub(m, HubMsg::TermClose { term })?;
        Value::Null
    })
}

async fn changes(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Changes { thread } = call else {
        return Err(misrouted());
    };
    Ok({
        let (t, m) = hub.machine_for_thread(thread).await?;
        hub.runner_request(m, RunnerRequest::Changes { cwd: t.cwd })
            .await?
    })
}

async fn list_folders(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ListFolders { machine, path } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.runner_request(machine, RunnerRequest::Folders { path })
            .await?
    })
}

async fn list_dir(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ListDir { thread, path } = call else {
        return Err(misrouted());
    };
    Ok({
        let (t, m) = hub.machine_for_thread(thread).await?;
        hub.runner_request(
            m,
            RunnerRequest::ListDir {
                path: resolve(&t.cwd, &path),
            },
        )
        .await?
    })
}

async fn read_file(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::ReadFile { thread, path } = call else {
        return Err(misrouted());
    };
    Ok({
        let (t, m) = hub.machine_for_thread(thread).await?;
        hub.runner_request(
            m,
            RunnerRequest::ReadFile {
                path: resolve(&t.cwd, &path),
                max_bytes: 4 << 20,
            },
        )
        .await?
    })
}

async fn prepare_download(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::PrepareDownload { thread, path } = call else {
        return Err(misrouted());
    };
    Ok({
        let t = hub
            .db()
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let ticket = hub.downloads().prepare(thread, resolve(&t.cwd, &path));
        json!({ "url": format!("/download/{ticket}") })
    })
}

async fn git_call(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::Git { thread, repo, args } = call else {
        return Err(misrouted());
    };
    Ok({
        let (t, m) = hub.machine_for_thread(thread).await?;
        let cwd = match repo.as_deref() {
            None | Some(".") | Some("") => t.cwd.clone(),
            Some(r) if !r.contains("..") && !r.starts_with('/') => format!("{}/{}", t.cwd, r),
            Some(_) => anyhow::bail!("bad repo name"),
        };
        hub.runner_request(m, RunnerRequest::Git { cwd, args })
            .await?
    })
}

async fn set_env(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::SetEnv {
        key,
        label,
        var,
        value,
    } = call
    else {
        return Err(misrouted());
    };
    Ok(serde_json::to_value(hub.save_env(
        key.as_deref(),
        &label,
        &var,
        value.as_deref(),
    )?)?)
}

async fn delete_env(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::DeleteEnv { key } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.delete_env(&key)?;
        Value::Null
    })
}

async fn set_secret(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::SetSecret { name, value } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.set_credential(&name, &value)?;
        Value::Null
    })
}

async fn delete_secret(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::DeleteSecret { name } = call else {
        return Err(misrouted());
    };
    Ok({
        hub.delete_credential(&name)?;
        Value::Null
    })
}

async fn github_cancel_sign_in(hub: &HubRef) -> Result<Value> {
    Ok({
        crate::github_auth::cancel(hub);
        serde_json::to_value(crate::github_auth::status(hub))?
    })
}

async fn github_sign_out(hub: &HubRef) -> Result<Value> {
    Ok({
        crate::github_auth::sign_out(hub)?;
        serde_json::to_value(crate::github_auth::status(hub))?
    })
}

async fn hub_version(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::HubVersion { check } = call else {
        return Err(misrouted());
    };
    Ok({ serde_json::to_value(crate::update::status(hub, check).await)? })
}

async fn switch_hub(call: AppCall) -> Result<Value> {
    let AppCall::SwitchHub { version } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::update::switch(&version).await?;
        Value::Null
    })
}

async fn revoke_session(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::RevokeSession { session } = call else {
        return Err(misrouted());
    };
    Ok({
        crate::auth::revoke_session(hub, &session)?;
        Value::Null
    })
}

async fn set_settings(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::SetSettings { settings } = call else {
        return Err(misrouted());
    };
    Ok(serde_json::to_value(hub.change_setting(settings)?)?)
}

async fn set_pick(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::SetPick { agent, settings } = call else {
        return Err(misrouted());
    };
    Ok({ serde_json::to_value(hub.set_pick(agent, &settings)?)? })
}

async fn usage_stats(hub: &HubRef, call: AppCall) -> Result<Value> {
    let AppCall::UsageStats { range, thread } = call else {
        return Err(misrouted());
    };
    Ok({
        let hub = hub.clone();
        serde_json::to_value(
            tokio::task::spawn_blocking(move || hub.db().usage_report(range, thread, now_ms()))
                .await??,
        )?
    })
}

fn resolve(cwd: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}
