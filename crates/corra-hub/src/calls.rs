use anyhow::{Result, anyhow, bail};
use base64::Engine;
use corra_proto::app::{
    AppCall, Found, HubSettings, Searched, SettingChange, SkillDetails, UsageReport,
};
use corra_proto::mcp::PageAnswer;
use corra_proto::reply::*;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::future::{Future, ready};

use crate::hub::mcp::{McpCall, McpChange, NewMcp};
use crate::hub::{HubRef, Press};

pub async fn from_runner(
    hub: &HubRef,
    machine: MachineId,
    tx: &tokio::sync::mpsc::UnboundedSender<HubMsg>,
    msg: RunnerMsg,
) -> Result<()> {
    match msg {
        RunnerMsg::AgentUsage { usage } => {
            let account = usage
                .account
                .clone()
                .unwrap_or_else(|| crate::usage::accounts::of_machine(Some(machine)));
            crate::usage::ingest_usage(hub, account, usage).await;
            Ok(())
        }
        RunnerMsg::AgentToken {
            id,
            agent,
            force_refresh,
            account,
        } => {
            let hub = hub.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let given = hub
                    .agent_token(machine, agent, force_refresh, account.as_deref())
                    .await;
                let answer = match given {
                    Ok(t) => HubMsg::AgentToken {
                        id,
                        token: Some(t.token),
                        error: None,
                        account_id: t.account_id,
                        plan_type: t.plan_type,
                        expires_at: Some(t.expires_at),
                    },
                    Err(e) => HubMsg::AgentToken {
                        id,
                        token: None,
                        error: Some(format!("{e:#}")),
                        account_id: None,
                        plan_type: None,
                        expires_at: None,
                    },
                };
                crate::hub::tell(&tx, answer);
            });
            Ok(())
        }
        RunnerMsg::Titled { thread, title } => {
            if hub.owns(machine, thread).await {
                hub.agent_titled(thread, title).await;
            }
            Ok(())
        }
        RunnerMsg::Call {
            id,
            thread,
            turn,
            action,
            input,
        } => {
            if !hub.machine_of(thread).await.is_some_and(|m| m == machine) {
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
        RunnerMsg::McpCall {
            id,
            thread,
            turn,
            server,
            method,
            params,
        } => {
            let call = McpCall {
                id,
                thread,
                turn,
                server,
                method,
                params,
            };
            hub.mcp_call(machine, tx, call).await;
            Ok(())
        }
        RunnerMsg::McpCancel { id } => {
            hub.mcp_cancel(machine, id).await;
            Ok(())
        }
        msg @ (RunnerMsg::Hello { .. }
        | RunnerMsg::TunnelOpen { .. }
        | RunnerMsg::TunnelData { .. }
        | RunnerMsg::TunnelTook { .. }
        | RunnerMsg::TunnelClose { .. }
        | RunnerMsg::PhoneVideo { .. }
        | RunnerMsg::PhoneFrame { .. }
        | RunnerMsg::SyncLocalThread { .. }
        | RunnerMsg::Event { .. }
        | RunnerMsg::Delta { .. }
        | RunnerMsg::ThreadStatus { .. }
        | RunnerMsg::Status { .. }
        | RunnerMsg::Agents { .. }
        | RunnerMsg::TermOutput { .. }
        | RunnerMsg::TermExit { .. }
        | RunnerMsg::Took { .. }
        | RunnerMsg::Saved { .. }
        | RunnerMsg::DiskFull { .. }
        | RunnerMsg::ThreadEnded { .. }
        | RunnerMsg::Reply { .. }
        | RunnerMsg::Pull { .. }
        | RunnerMsg::Fetch { .. }
        | RunnerMsg::Change { .. }) => hub.from_runner(machine, tx, msg).await,
    }
}

fn value<T: serde::Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

pub fn reply<T: serde::Serialize>(v: T, _op: fn(AppReplies) -> T) -> Result<Value> {
    value(v)
}

async fn ask<T: serde::de::DeserializeOwned>(
    hub: &HubRef,
    machine: MachineId,
    req: RunnerRequest,
) -> Result<T> {
    Ok(serde_json::from_value(
        hub.runner_request(machine, req).await?,
    )?)
}

fn to<'a, T: serde::Serialize + 'a>(
    reply: impl Future<Output = Result<T>> + Send + 'a,
    _op: fn(AppReplies) -> T,
) -> BoxFuture<'a, Result<Value>> {
    Box::pin(async move { value(reply.await?) })
}

fn agent_sign_in(hub: &HubRef, call: AppCall) -> BoxFuture<'_, Result<Value>> {
    use crate::import::{cancel_sign_in, finish_sign_in, sign_in};
    if let AppCall::AgentFinishSignIn {
        machine,
        attempt,
        code,
    } = call
    {
        return to(finish_sign_in(hub, machine, attempt, code), |r| {
            r.agent_finish_sign_in
        });
    }
    if let AppCall::AgentCancelSignIn { machine, attempt } = call {
        return to(cancel_sign_in(hub, machine, attempt), |r| {
            r.agent_cancel_sign_in
        });
    }
    if let AppCall::AgentSignIn { machine, agent } = call {
        return to(sign_in(hub, machine, agent), |r| r.agent_sign_in);
    }
    Box::pin(async { Err(anyhow!("not a sign-in call")) })
}

async fn interrupt(hub: &HubRef, call: AppCall) -> Result<Interrupted> {
    let AppCall::Interrupt { thread, turn, stop } = call else {
        return Err(misrouted());
    };
    hub.press_stop(thread, Press { turn, stop })
        .await
        .map(|unsent| Interrupted { unsent })
}

async fn took_back(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::TookBack { thread, stop } = call else {
        return Err(misrouted());
    };
    hub.took_back(thread, stop).await
}

async fn db_stats(hub: &HubRef) -> DbStats {
    DbStats {
        db_bytes: hub.db().size_bytes().await.ok(),
    }
}

fn misrouted() -> anyhow::Error {
    anyhow!("the hub sent a call to the wrong handler")
}

fn create_pairing_code_call<'a>(
    hub: &'a HubRef,
    name: Option<String>,
) -> BoxFuture<'a, Result<Value>> {
    to(ready(Ok(hub.pairing_command(name))), |r| {
        r.create_pairing_code
    })
}

fn refresh_usage_call<'a>(
    hub: &'a HubRef,
    agent: Option<AgentKind>,
) -> BoxFuture<'a, Result<Value>> {
    to(
        async move { Ok(crate::usage::refresh_for(hub, agent).await) },
        |r| r.refresh_usage,
    )
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "splits the long app call dispatch into two functions"
)]
pub fn exec_call(hub: &HubRef, call: AppCall) -> BoxFuture<'_, Result<Value>> {
    match call {
        c @ AppCall::Earlier { .. } => to(earlier(hub, c), |r| r.earlier),
        c @ AppCall::EventDetail { .. } => to(event_detail(hub, c), |r| r.event_detail),
        c @ AppCall::PageAsk { .. } => to(page_ask(hub, c), |r| r.page_ask),
        c @ AppCall::FoldEvents { .. } => to(fold_events(hub, c), |r| r.fold_events),
        c @ AppCall::Find { .. } => to(find_call(hub, c), |r| r.find),
        c @ AppCall::Search { .. } => to(search_call(hub, c), |r| r.search),
        c @ AppCall::LastReplies { .. } => to(last_replies(hub, c), |r| r.last_replies),
        call @ AppCall::CreateProject { .. } => to(create_project(hub, call), |r| r.create_project),
        c @ AppCall::AddRepo { .. } => to(add_repo(hub, c), |r| r.add_repo),
        c @ AppCall::RemoveRepo { .. } => to(remove_repo(hub, c), |r| r.remove_repo),
        call @ AppCall::DeleteProject { .. } => to(delete_project(hub, call), |r| r.delete_project),
        c @ AppCall::WakeProject { .. } => to(wake_project(hub, c), |r| r.wake_project),
        call @ AppCall::SleepProject { .. } => to(sleep_project(hub, call), |r| r.sleep_project),
        c @ AppCall::SetProjectIcon { .. } => to(set_project_icon(hub, c), |r| r.set_project_icon),
        c @ AppCall::RemoveProjectIcon { .. } => {
            to(remove_project_icon(hub, c), |r| r.remove_project_icon)
        }
        c @ AppCall::RerunSetup { .. } => to(rerun_setup(hub, c), |r| r.rerun_setup),
        AppCall::DismissSetupFailure { project, machine } => {
            to(hub.dismiss_setup_failure(project, machine), |r| {
                r.dismiss_setup_failure
            })
        }
        c @ AppCall::ProjectSetupLog { .. } => to(runtime_info(hub, c), |r| r.project_setup_log),
        call @ AppCall::ResetMachine { .. } => to(reset_machine(hub, call), |r| r.reset_machine),
        AppCall::ListRepos => to(crate::github::list_repos(hub), |r| r.list_repos),
        call @ AppCall::UpdateProject { .. } => to(update_project(hub, call), |r| r.update_project),
        c @ AppCall::ThreadPr { .. } => to(thread_pr(hub, c), |r| r.thread_pr),
        call @ AppCall::CreateThread { .. } => to(create_thread(hub, call), |r| r.create_thread),
        call @ AppCall::CreateManager { .. } => to(create_manager(hub, call), |r| r.create_manager),
        AppCall::MakeManager {
            thread,
            place,
            rules,
        } => to(
            async move { hub.make_manager(thread, place, rules).await },
            |r| r.make_manager,
        ),
        AppCall::SetManagerRules { thread, rules } => to(
            async move { hub.set_manager_rules(thread, rules).await },
            |r| r.set_manager_rules,
        ),
        AppCall::EndManager { thread, project } => {
            to(async move { hub.end_manager(thread, project).await }, |r| {
                r.end_manager
            })
        }
        c @ AppCall::Send { .. } => to(send_call(hub, c), |r| r.send),
        call @ AppCall::DeleteThread { .. } => to(delete_thread(hub, call), |r| r.delete_thread),
        c @ AppCall::Unqueue { .. } => to(unqueue(hub, c), |r| r.unqueue),
        c @ AppCall::Interrupt { .. } => to(interrupt(hub, c), |r| r.interrupt),
        c @ AppCall::TookBack { .. } => to(took_back(hub, c), |r| r.took_back),
        c @ AppCall::MarkSeen { .. } => to(mark_seen(hub, c), |r| r.mark_seen),
        c @ AppCall::MarkUnread { .. } => to(mark_unread(hub, c), |r| r.mark_unread),
        c @ AppCall::SetResume { .. } => to(set_resume(hub, c), |r| r.set_resume),
        c @ AppCall::CancelReminder { .. } => to(cancel_reminder(hub, c), |r| r.cancel_reminder),
        c @ AppCall::StopAgent { .. } => to(stop_agent(hub, c), |r| r.stop_agent),
        c @ AppCall::Respond { .. } => to(respond(hub, c), |r| r.respond),
        call @ AppCall::AnswerSecret { .. } => to(answer_secret(hub, call), |r| r.answer_secret),
        call @ AppCall::UpdateThread { .. } => to(update_thread(hub, call), |r| r.update_thread),
        c @ AppCall::ForkThread { .. } => to(fork_thread(hub, c), |r| r.fork_thread),
        call @ AppCall::RewindThread { .. } => to(rewind_thread(hub, call), |r| r.rewind_thread),
        call @ AppCall::SwitchAgent { .. } => to(switch_agent(hub, call), |r| r.switch_agent),
        call @ AppCall::AddAccount { .. } => to(add_account(hub, call), |r| r.add_account),
        call @ AppCall::ChangeAccount { .. } => to(change_account(hub, call), |r| r.change_account),
        AppCall::SignInAccount { account, cancel } => to(
            async move { hub.sign_in_account(&account, cancel).await },
            |r| r.sign_in_account,
        ),
        AppCall::RemoveAccount { account } => {
            to(async move { hub.remove_account(&account).await }, |r| {
                r.remove_account
            })
        }
        AppCall::AddServer => to(ready(Ok(hub.server_line())), |r| r.add_server),
        AppCall::ServerOffers { from } => to(async move { hub.server_offers(&from).await }, |r| {
            r.server_offers
        }),
        AppCall::RentServer {
            from,
            region,
            plan,
            name,
        } => to(
            async move { hub.rent_server(&from, region, plan, &name).await },
            |r| r.rent_server,
        ),
        AppCall::RenameServer { server, name } => {
            to(async move { hub.rename_server(server, &name).await }, |r| {
                r.rename_server
            })
        }
        AppCall::RemoveServer { server, forget } => {
            to(hub.remove_server(server, forget), |r| r.remove_server)
        }
        AppCall::MoveThread {
            thread,
            project,
            alike,
        } => to(
            async move { hub.move_thread(thread, project, alike).await },
            |r| r.move_thread,
        ),
        AppCall::UnpushedWork { project } => to(hub.unpushed_work(project), |r| r.unpushed_work),
        AppCall::ThreadsAlike { thread } => to(hub.threads_alike(thread), |r| r.threads_alike),
        AppCall::LookForThreads { machine } => {
            to(crate::import::look(hub, machine), |r| r.look_for_threads)
        }
        AppCall::BringThreads { machine } => {
            to(crate::import::bring(hub, machine), |r| r.bring_threads)
        }
        AppCall::LeaveThreads { machine } => {
            to(crate::import::leave(hub, machine), |r| r.leave_threads)
        }
        c @ (AppCall::AgentSignIn { .. }
        | AppCall::AgentFinishSignIn { .. }
        | AppCall::AgentCancelSignIn { .. }) => agent_sign_in(hub, c),
        call @ AppCall::UpdateMachine { .. } => to(update_machine(hub, call), |r| r.update_machine),
        AppCall::CreatePairingCode { name } => create_pairing_code_call(hub, name),
        call @ AppCall::UpdateRunner { .. } => to(update_runner(hub, call), |r| r.update_runner),
        call @ AppCall::RemoveMachine { .. } => to(remove_machine(hub, call), |r| r.remove_machine),
        c @ AppCall::DestroyMachine { .. } => to(destroy_machine(hub, c), |r| r.destroy_machine),
        other => exec_call_more(hub, other),
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the other half of the app call dispatch"
)]
fn exec_call_more<'a>(hub: &'a HubRef, call: AppCall) -> BoxFuture<'a, Result<Value>> {
    match call {
        c @ AppCall::TermOpen { .. } => to(term_open(hub, c), |r| r.term_open),
        c @ AppCall::TermAttach { .. } => to(term_attach(hub, c), |r| r.term_attach),
        c @ AppCall::TermInput { .. } => to(term_input(hub, c), |r| r.term_input),
        c @ AppCall::TermResize { .. } => to(term_resize(hub, c), |r| r.term_resize),
        c @ AppCall::TermClose { .. } => to(term_close(hub, c), |r| r.term_close),
        c @ AppCall::Changes { .. } => to(changes(hub, c), |r| r.changes),
        c @ AppCall::ListFolders { .. } => to(list_folders(hub, c), |r| r.list_folders),
        c @ AppCall::ListDir { .. } => to(list_dir(hub, c), |r| r.list_dir),
        c @ AppCall::ReadFile { .. } => to(read_file(hub, c), |r| r.read_file),
        c @ AppCall::PrepareDownload { .. } => to(prepare_download(hub, c), |r| r.prepare_download),
        c @ AppCall::Git { .. } => to(git_call(hub, c), |r| r.git),
        AppCall::ListEnv => to(hub.env_secrets(), |r| r.list_env),
        c @ AppCall::SetEnv { .. } => to(set_env(hub, c), |r| r.set_env),
        c @ AppCall::DeleteEnv { .. } => to(delete_env(hub, c), |r| r.delete_env),
        AppCall::ListMcp => to(hub.mcp_infos(), |r| r.list_mcp),
        AppCall::LookMcp { url, server } => to(hub.look_mcp(url, server), |r| r.look_mcp),
        AppCall::AddMcp { url, name, key } => {
            let new = NewMcp { url, name, key };
            to(hub.add_mcp(new), |r| r.add_mcp)
        }
        AppCall::ChangeMcp {
            server,
            name,
            url,
            key,
        } => {
            let change = McpChange { name, url, key };
            to(hub.change_mcp(server, change), |r| r.change_mcp)
        }
        AppCall::SwitchMcpTool { server, tool, on } => {
            to(hub.switch_mcp_tool(server, tool, on), |r| r.switch_mcp_tool)
        }
        AppCall::GiveMcp {
            server,
            to: holder,
            given,
        } => to(hub.give_mcp(server, holder, given), |r| r.give_mcp),
        AppCall::SignInMcp { server } => to(hub.sign_in_mcp(server), |r| r.sign_in_mcp),
        AppCall::SignOutMcp { server } => to(hub.sign_out_mcp(server), |r| r.sign_out_mcp),
        AppCall::TryMcp { server } => to(hub.try_mcp(server), |r| r.try_mcp),
        AppCall::RemoveMcp { server } => to(hub.remove_mcp(server), |r| r.remove_mcp),
        c @ AppCall::SetSecret { .. } => to(set_secret(hub, c), |r| r.set_secret),
        call @ AppCall::DeleteSecret { .. } => to(delete_secret(hub, call), |r| r.delete_secret),
        AppCall::ListSecrets => to(hub.credential_names(), |r| r.list_secrets),
        AppCall::GithubAuth => to(github_auth(hub), |r| r.github_auth),
        AppCall::GithubSignIn => to(crate::github_auth::start(hub), |r| r.github_sign_in),
        AppCall::GithubCancelSignIn => to(github_cancel_sign_in(hub), |r| r.github_cancel_sign_in),
        AppCall::GithubSignOut => to(github_sign_out(hub), |r| r.github_sign_out),
        c @ (AppCall::PlanAuth { .. }
        | AppCall::PlanSignIn { .. }
        | AppCall::PlanCancelSignIn { .. }
        | AppCall::PlanSignOut { .. }) => to(plan_call(hub, c), |r| r.plan_auth),
        AppCall::ListProviders => to(list_providers(hub), |r| r.list_providers),
        AppCall::PhoneStatus => to(phone_status(hub), |r| r.phone_status),
        AppCall::PhoneOpen => to(phone_open(hub), |r| r.phone_open),
        AppCall::PhoneClose => to(phone_close(hub), |r| r.phone_close),
        AppCall::PhoneInput { input } => to(phone_input(hub, input), |r| r.phone_input),
        AppCall::Phone { action } => to(crate::phone::panel_action(hub, action), |r| r.phone),
        AppCall::PhoneTakeOver => to(phone_take_over(hub), |r| r.phone_take_over),
        AppCall::DbStats => to(async { Ok(db_stats(hub).await) }, |r| r.db_stats),
        c @ AppCall::HubVersion { .. } => to(hub_version(hub, c), |r| r.hub_version),
        AppCall::CheckAgents => to(check_agents(hub), |r| r.check_agents),
        AppCall::UpdateAgent { machine, agent } => {
            to(hub.update_agent(machine, agent), |r| r.update_agent)
        }
        c @ AppCall::SwitchHub { .. } => to(switch_hub(c), |r| r.switch_hub),
        AppCall::Sessions => to(crate::auth::list_sessions(hub, None), |r| r.sessions),
        call @ AppCall::RevokeSession { .. } => to(revoke_session(hub, call), |r| r.revoke_session),
        AppCall::GetSettings => to(ready(Ok(hub.settings())), |r| r.get_settings),
        c @ AppCall::SetSettings { .. } => to(set_settings(hub, c), |r| r.set_settings),
        AppCall::PrepareDictation { thread, project } => {
            to(crate::dictation::prepare(hub, thread, project), |r| {
                r.prepare_dictation
            })
        }
        c @ AppCall::SetPick { .. } => to(set_pick(hub, c), |r| r.set_pick),
        c @ AppCall::SetSkill { .. } => to(set_skill(hub, c), |r| r.set_skill),
        c @ AppCall::GetSkill { .. } => to(get_skill(hub, c), |r| r.get_skill),
        c @ AppCall::DeleteSkill { .. } => to(delete_skill(hub, c), |r| r.delete_skill),
        AppCall::RefreshUsage { agent } => refresh_usage_call(hub, agent),
        c @ AppCall::UsageStats { .. } => to(usage_stats(hub, c), |r| r.usage_stats),
        AppCall::Subscribe { .. }
        | AppCall::UseHub { .. }
        | AppCall::Unsubscribe { .. }
        | AppCall::Dictate(_)
        | AppCall::CancelDictation { .. }
        | AppCall::Presence { .. }
        | AppCall::PushKey
        | AppCall::PushSubscribe { .. }
        | AppCall::PushUnsubscribe
        | AppCall::PushTest
        | AppCall::Ping => Box::pin(ready(Err(misrouted()))),
        other => {
            drop(other);
            Box::pin(ready(Err(misrouted())))
        }
    }
}

async fn plan_call(hub: &HubRef, call: AppCall) -> Result<PlanSignIn> {
    let (AppCall::PlanAuth { agent }
    | AppCall::PlanSignIn { agent }
    | AppCall::PlanCancelSignIn { agent }
    | AppCall::PlanSignOut { agent }) = call
    else {
        return Err(misrouted());
    };
    let plan = hub
        .plan(agent)
        .ok_or_else(|| anyhow!("{} has no sign-in on the hub", agent.name()))?;
    if matches!(call, AppCall::PlanSignIn { .. }) {
        return plan.start().await;
    }
    if matches!(call, AppCall::PlanSignOut { .. }) {
        let done = plan.sign_out().await?;
        crate::usage::login_changed(hub, agent).await;
        return Ok(done);
    }
    if matches!(call, AppCall::PlanCancelSignIn { .. }) {
        plan.cancel().await;
    }
    Ok(plan.status().await)
}

async fn runtime_info(hub: &HubRef, call: AppCall) -> Result<ProjectRuntime> {
    let AppCall::ProjectSetupLog { project } = call else {
        return Err(misrouted());
    };
    hub.project_runtime_info(project).await
}

async fn github_auth(hub: &HubRef) -> Result<GithubSignIn> {
    Ok(crate::github_auth::status(hub).await)
}

async fn list_providers(hub: &HubRef) -> Result<Vec<ProviderInfo>> {
    Ok(hub.providers().info(hub).await)
}

async fn phone_status(hub: &HubRef) -> Result<PhoneStatus> {
    Ok(crate::phone::panel_status(hub).await)
}

async fn phone_open(hub: &HubRef) -> Result<PhoneStatus> {
    Ok(crate::phone::panel_open(hub).await)
}

async fn phone_close(hub: &HubRef) -> Result<PhoneStatus> {
    Ok(crate::phone::panel_close(hub).await)
}

async fn phone_input(hub: &HubRef, input: PhoneInput) -> Result<()> {
    crate::phone::panel_input(hub, input).await
}

async fn phone_take_over(hub: &HubRef) -> Result<PhoneStatus> {
    Ok(crate::phone::take_over(hub).await)
}

async fn earlier(hub: &HubRef, call: AppCall) -> Result<History> {
    let AppCall::Earlier {
        thread,
        before_seq,
        to_seq,
    } = call
    else {
        return Err(misrouted());
    };
    hub.earlier(thread, before_seq, to_seq).await
}

async fn event_detail(hub: &HubRef, call: AppCall) -> Result<StoredEvent> {
    let AppCall::EventDetail { thread, seq } = call else {
        return Err(misrouted());
    };
    hub.thread_ready(thread).await?;
    hub.db()
        .event_at(thread, seq)
        .await?
        .ok_or_else(|| anyhow!("no such event"))
}

async fn page_ask(hub: &HubRef, call: AppCall) -> Result<PageAnswer> {
    let AppCall::PageAsk {
        thread,
        seq,
        method,
        params,
    } = call
    else {
        return Err(misrouted());
    };
    hub.page_ask(thread, seq, &method, params).await
}

async fn fold_events(hub: &HubRef, call: AppCall) -> Result<Vec<StoredEvent>> {
    let AppCall::FoldEvents { thread, ranges } = call else {
        return Err(misrouted());
    };
    hub.thread_ready(thread).await?;
    let mut events = hub
        .db()
        .read(move |c| corra_core::window::fold_events(c, thread, &ranges))
        .await?;
    corra_core::window::slim_events(&mut events);
    Ok(events)
}

async fn find_call(hub: &HubRef, call: AppCall) -> Result<Found> {
    let AppCall::Find { thread, query } = call else {
        return Err(misrouted());
    };
    hub.find(thread, &query).await
}

async fn search_call(hub: &HubRef, call: AppCall) -> Result<Searched> {
    let AppCall::Search { query } = call else {
        return Err(misrouted());
    };
    hub.search(query).await
}

async fn last_replies(hub: &HubRef, call: AppCall) -> Result<Vec<corra_proto::app::LastReply>> {
    let AppCall::LastReplies { threads } = call else {
        return Err(misrouted());
    };
    let mut out = vec![];
    for thread in threads {
        hub.thread_ready(thread).await?;
        out.extend(hub.db().last_reply(thread).await?);
    }
    Ok(out)
}

async fn create_project(hub: &HubRef, call: AppCall) -> Result<Project> {
    let AppCall::CreateProject {
        name,
        repos,
        machine,
        path,
        provider,
        kind,
        size,
        disk_gb,
        rules,
        script,
        env,
        permission_mode,
    } = call
    else {
        return Err(misrouted());
    };
    hub.create_project(crate::hub::NewProject {
        name,
        repos,
        machine,
        computer: false,
        path,
        provider,
        kind,
        size,
        disk_gb,
        rules,
        script,
        env,
        permission_mode,
        trusted: false,
    })
    .await
}

async fn add_repo(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::AddRepo { project, github } = call else {
        return Err(misrouted());
    };
    hub.attach_repo(project, &github).await?;
    hub.reapply_setup(project, None).await;
    Ok(())
}

async fn remove_repo(hub: &HubRef, call: AppCall) -> Result<Project> {
    let AppCall::RemoveRepo { project, name } = call else {
        return Err(misrouted());
    };
    hub.remove_repo(project, &name).await
}

async fn delete_project(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::DeleteProject { project } = call else {
        return Err(misrouted());
    };
    if hub.homes().await?.contains(&project) {
        bail!(
            "managers run there; it goes when the last of them is deleted or made a normal thread"
        );
    }
    hub.delete_project(project).await?;
    Ok(())
}

async fn wake_project(hub: &HubRef, call: AppCall) -> Result<Woken> {
    let AppCall::WakeProject { project } = call else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.wake_project(project).await?;
        Woken { machine: m }
    })
}

async fn set_project_icon(hub: &HubRef, call: AppCall) -> Result<Project> {
    let AppCall::SetProjectIcon { project, png } = call else {
        return Err(misrouted());
    };
    if png.len() > crate::hub::MAX_PROJECT_ICON_BYTES.div_ceil(3) * 4 {
        bail!("a project icon is at most 2 MB");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png.as_bytes())
        .map_err(|_| anyhow!("the project icon didn't arrive whole"))?;
    hub.set_project_icon(project, bytes).await
}

async fn remove_project_icon(hub: &HubRef, call: AppCall) -> Result<Project> {
    let AppCall::RemoveProjectIcon { project } = call else {
        return Err(misrouted());
    };
    hub.remove_project_icon(project).await
}

async fn sleep_project(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::SleepProject { project } = call else {
        return Err(misrouted());
    };
    hub.sleep_project(project).await?;
    Ok(())
}

async fn rerun_setup(hub: &HubRef, call: AppCall) -> Result<SetupLog> {
    let AppCall::RerunSetup { project, machine } = call else {
        return Err(misrouted());
    };
    hub.rerun_setup(project, machine).await
}

async fn reset_machine(hub: &HubRef, call: AppCall) -> Result<Deletion> {
    let AppCall::ResetMachine { project, anyway } = call else {
        return Err(misrouted());
    };
    let unsaved = crate::lifecycle::reset_project(hub, project, anyway).await?;
    Ok(Deletion::kept_for(&unsaved))
}

async fn update_project(hub: &HubRef, call: AppCall) -> Result<Project> {
    let AppCall::UpdateProject {
        project,
        name,
        repos,
        default_machine,
        provider,
        kind,
        size,
        disk_gb,
        settings,
        rules,
        script,
        env,
    } = call
    else {
        return Err(misrouted());
    };
    hub.change_project(
        project,
        crate::hub::ProjectChange {
            name,
            repos,
            default_machine,
            provider,
            kind,
            size,
            disk_gb,
            settings,
            rules,
            script,
            env: env.map(crate::hub::EnvChange::Keys),
            by_agent_on: None,
        },
    )
    .await
}

async fn thread_pr(hub: &HubRef, call: AppCall) -> Result<Option<BranchPr>> {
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
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let p = hub.project_of(&t).await?;
        crate::github::branch_pr(hub, &p, repo.as_deref(), &branch).await?
    })
}

async fn create_thread(hub: &HubRef, call: AppCall) -> Result<Thread> {
    let AppCall::CreateThread {
        project,
        agent,
        machine,
        cwd,
        settings,
        input,
        fresh,
        max_hours,
        client_id,
        mcp,
    } = call
    else {
        return Err(misrouted());
    };
    if hub.homes().await?.contains(&project) {
        bail!("only managers run there; make a manager instead");
    }
    hub.create_thread_once(
        crate::hub::NewThread {
            machine,
            cwd: cwd.map_or(crate::hub::Cwd::Project, crate::hub::Cwd::Picked),
            settings,
            fresh: fresh.unwrap_or(false).then_some(crate::hub::Fresh {
                max_hours,
                server: None,
            }),
            mcp,
            ..crate::hub::NewThread::new(project, agent)
        },
        input,
        client_id,
    )
    .await
}

async fn create_manager(hub: &HubRef, call: AppCall) -> Result<Thread> {
    let AppCall::CreateManager {
        name,
        rules,
        place,
        agent,
        settings,
        input,
        client_id,
        mcp,
    } = call
    else {
        return Err(misrouted());
    };
    let new = crate::hub::NewManager {
        place,
        name,
        rules,
        agent,
        settings,
        mcp,
    };
    hub.create_manager(new, input, client_id).await
}

async fn send_call(hub: &HubRef, call: AppCall) -> Result<Sent> {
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
    hub.user_wrote(thread).await?;
    Ok({
        let queued = hub
            .send_once(thread, input, settings, queue, client_id)
            .await?;
        Sent { queued }
    })
}

async fn delete_thread(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::DeleteThread { thread } = call else {
        return Err(misrouted());
    };
    hub.delete_thread(thread).await?;
    Ok(())
}

async fn unqueue(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::Unqueue { thread, item, send } = call else {
        return Err(misrouted());
    };
    if send && let Some(m) = hub.offline_computer(thread).await? {
        bail!(
            "{} isn't answering. The message sends when it's back.",
            m.name
        );
    }
    let there = if send {
        hub.send_queued_now(thread, &item).await?
    } else {
        hub.unqueue(thread, &item).await?.is_some()
    };
    if !there {
        bail!("that message already went");
    }
    Ok(())
}

async fn mark_seen(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::MarkSeen { thread, seq } = call else {
        return Err(misrouted());
    };
    hub.mark_seen(thread, seq).await?;
    Ok(())
}

async fn mark_unread(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::MarkUnread { thread } = call else {
        return Err(misrouted());
    };
    hub.mark_unread(thread).await?;
    Ok(())
}

async fn set_resume(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::SetResume { thread, on } = call else {
        return Err(misrouted());
    };
    crate::schedule::set_resume(hub, thread, on).await?;
    Ok(())
}

async fn cancel_reminder(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::CancelReminder { thread, reminder } = call else {
        return Err(misrouted());
    };
    crate::reminders::cancel(hub, thread, &reminder).await?;
    Ok(())
}

async fn stop_agent(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::StopAgent { thread, tool } = call else {
        return Err(misrouted());
    };
    hub.stop_task(thread, tool).await?;
    Ok(())
}

async fn respond(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::Respond {
        thread,
        request,
        response,
    } = call
    else {
        return Err(misrouted());
    };
    hub.until_attached(&request).await;
    hub.respond(thread, request, response).await
}

async fn answer_secret(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::AnswerSecret {
        thread,
        request,
        value,
    } = call
    else {
        return Err(misrouted());
    };
    hub.until_attached(&request).await;
    hub.answer_secret(thread, request, value).await?;
    Ok(())
}

async fn update_thread(hub: &HubRef, call: AppCall) -> Result<()> {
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
    hub.change_thread(
        thread,
        crate::hub::ThreadChange {
            title,
            pinned,
            settled,
            hidden,
            settings,
        },
    )
    .await?;
    Ok(())
}

async fn fork_thread(hub: &HubRef, call: AppCall) -> Result<Thread> {
    let AppCall::ForkThread { thread, turn } = call else {
        return Err(misrouted());
    };
    hub.fork_thread(thread, turn).await
}

async fn rewind_thread(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::RewindThread { thread, turn } = call else {
        return Err(misrouted());
    };
    hub.rewind_thread(thread, turn).await?;
    Ok(())
}

async fn switch_agent(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::SwitchAgent {
        thread,
        agent,
        settings,
    } = call
    else {
        return Err(misrouted());
    };
    hub.switch_agent(thread, agent, settings).await
}

async fn add_account(hub: &HubRef, call: AppCall) -> Result<AgentAccount> {
    let AppCall::AddAccount {
        agent,
        name,
        key,
        value,
    } = call
    else {
        return Err(misrouted());
    };
    hub.add_account(agent, &name, &key, value.as_deref()).await
}

async fn change_account(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::ChangeAccount {
        account,
        name,
        value,
    } = call
    else {
        return Err(misrouted());
    };
    hub.change_account(&account, name.as_deref(), value.as_deref())
        .await
}

async fn update_machine(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::UpdateMachine {
        machine,
        name,
        use_hub_logins,
        apply_setup,
    } = call
    else {
        return Err(misrouted());
    };
    hub.change_machine(machine, name.as_deref(), use_hub_logins, apply_setup)
        .await?;
    Ok(())
}

async fn update_runner(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::UpdateRunner { machine } = call else {
        return Err(misrouted());
    };
    hub.update_runner(machine).await
}

async fn check_agents(hub: &HubRef) -> Result<()> {
    hub.check_agents().await;
    Ok(())
}

async fn remove_machine(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::RemoveMachine { machine } = call else {
        return Err(misrouted());
    };
    crate::lifecycle::remove_paired(hub, machine).await?;
    Ok(())
}

async fn destroy_machine(hub: &HubRef, call: AppCall) -> Result<Deletion> {
    let AppCall::DestroyMachine { machine, anyway } = call else {
        return Err(misrouted());
    };
    if anyway {
        crate::lifecycle::delete_machine(hub, machine).await?;
        return Ok(Deletion::default());
    }
    let unsaved = crate::lifecycle::delete_once_saved(hub, machine).await?;
    Ok(Deletion::kept_for(&unsaved))
}

async fn term_open(hub: &HubRef, call: AppCall) -> Result<TermOpened> {
    let AppCall::TermOpen { thread, cols, rows } = call else {
        return Err(misrouted());
    };
    Ok(TermOpened {
        term: hub.open_term(thread, cols, rows).await?,
    })
}

async fn term_attach(hub: &HubRef, call: AppCall) -> Result<TermScreen> {
    let AppCall::TermAttach { thread, term } = call else {
        return Err(misrouted());
    };
    Ok({
        let m = hub.term_machine(thread, &term).await?;
        ask(hub, m, RunnerRequest::TermAttach { term }).await?
    })
}

async fn term_input(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::TermInput { thread, term, data } = call else {
        return Err(misrouted());
    };
    let m = hub.term_machine(thread, &term).await?;
    hub.send_runner_pub(m, HubMsg::TermInput { term, data })?;
    Ok(())
}

async fn term_resize(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::TermResize {
        thread,
        term,
        cols,
        rows,
    } = call
    else {
        return Err(misrouted());
    };
    let m = hub.term_machine(thread, &term).await?;
    hub.send_runner_pub(m, HubMsg::TermResize { term, cols, rows })?;
    Ok(())
}

async fn term_close(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::TermClose { thread, term } = call else {
        return Err(misrouted());
    };
    let m = hub.term_machine(thread, &term).await?;
    hub.send_runner_pub(m, HubMsg::TermClose { term })?;
    Ok(())
}

async fn changes(hub: &HubRef, call: AppCall) -> Result<Vec<RepoChanges>> {
    let AppCall::Changes { thread } = call else {
        return Err(misrouted());
    };
    Ok({
        let (t, m) = hub.machine_for_thread(thread).await?;
        ask(hub, m, RunnerRequest::Changes { cwd: t.cwd }).await?
    })
}

async fn list_folders(hub: &HubRef, call: AppCall) -> Result<Folders> {
    let AppCall::ListFolders { machine, path } = call else {
        return Err(misrouted());
    };
    Ok({ ask(hub, machine, RunnerRequest::Folders { path }).await? })
}

async fn list_dir(hub: &HubRef, call: AppCall) -> Result<DirListing> {
    let AppCall::ListDir { thread, path } = call else {
        return Err(misrouted());
    };
    hub.list_dir(thread, &path).await
}

async fn read_file(hub: &HubRef, call: AppCall) -> Result<FileContent> {
    let AppCall::ReadFile { thread, path } = call else {
        return Err(misrouted());
    };
    Ok({
        let (t, m) = hub.machine_for_thread(thread).await?;
        ask(
            hub,
            m,
            RunnerRequest::ReadFile {
                path: crate::hub::browse::resolve(&t.cwd, &path),
                max_bytes: 4 << 20,
            },
        )
        .await?
    })
}

async fn prepare_download(hub: &HubRef, call: AppCall) -> Result<Download> {
    let AppCall::PrepareDownload { thread, path } = call else {
        return Err(misrouted());
    };
    let ticket = crate::downloads::prepare(hub, thread, &path).await?;
    Ok(Download {
        url: format!("/download/{ticket}"),
    })
}

async fn git_call(hub: &HubRef, call: AppCall) -> Result<GitOutput> {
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
        ask(hub, m, RunnerRequest::Git { cwd, args }).await?
    })
}

async fn set_env(hub: &HubRef, call: AppCall) -> Result<EnvSecret> {
    let AppCall::SetEnv {
        key,
        label,
        var,
        value,
    } = call
    else {
        return Err(misrouted());
    };
    hub.save_env(key.as_deref(), &label, &var, value.as_deref())
        .await
}

async fn delete_env(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::DeleteEnv { key } = call else {
        return Err(misrouted());
    };
    hub.delete_env(&key).await?;
    Ok(())
}

async fn set_secret(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::SetSecret { name, value } = call else {
        return Err(misrouted());
    };
    hub.set_credential(&name, &value).await?;
    Ok(())
}

async fn delete_secret(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::DeleteSecret { name } = call else {
        return Err(misrouted());
    };
    hub.delete_credential(&name).await?;
    Ok(())
}

async fn github_cancel_sign_in(hub: &HubRef) -> Result<GithubSignIn> {
    Ok({
        crate::github_auth::cancel(hub).await;
        crate::github_auth::status(hub).await
    })
}

async fn github_sign_out(hub: &HubRef) -> Result<GithubSignIn> {
    Ok({
        crate::github_auth::sign_out(hub).await?;
        crate::github_auth::status(hub).await
    })
}

async fn hub_version(hub: &HubRef, call: AppCall) -> Result<HubVersion> {
    let AppCall::HubVersion { check } = call else {
        return Err(misrouted());
    };
    Ok(crate::update::status(hub, check).await)
}

async fn switch_hub(call: AppCall) -> Result<()> {
    let AppCall::SwitchHub { version } = call else {
        return Err(misrouted());
    };
    crate::update::switch(&version).await?;
    Ok(())
}

async fn revoke_session(hub: &HubRef, call: AppCall) -> Result<()> {
    let AppCall::RevokeSession { session } = call else {
        return Err(misrouted());
    };
    crate::auth::revoke_session(hub, &session).await?;
    Ok(())
}

async fn set_settings(hub: &HubRef, call: AppCall) -> Result<HubSettings> {
    let AppCall::SetSettings { settings } = call else {
        return Err(misrouted());
    };
    let speech = matches!(settings, SettingChange::SpeechModel(_));
    let changed = hub.change_setting(settings).await?;
    if speech {
        hub.get_speech_model();
    }
    Ok(changed)
}

async fn set_skill(hub: &HubRef, call: AppCall) -> Result<HubSettings> {
    let AppCall::SetSkill { name, files } = call else {
        return Err(misrouted());
    };
    hub.set_skill(&name, files).await
}

async fn get_skill(hub: &HubRef, call: AppCall) -> Result<SkillDetails> {
    let AppCall::GetSkill { name } = call else {
        return Err(misrouted());
    };
    hub.skill(&name).await
}

async fn delete_skill(hub: &HubRef, call: AppCall) -> Result<HubSettings> {
    let AppCall::DeleteSkill { name } = call else {
        return Err(misrouted());
    };
    hub.delete_skill(&name).await
}

async fn set_pick(hub: &HubRef, call: AppCall) -> Result<Vec<AgentPick>> {
    let AppCall::SetPick { agent, settings } = call else {
        return Err(misrouted());
    };
    hub.set_pick(agent, &settings).await
}

async fn usage_stats(hub: &HubRef, call: AppCall) -> Result<UsageReport> {
    let AppCall::UsageStats {
        range,
        filter,
        thread,
        zone,
    } = call
    else {
        return Err(misrouted());
    };
    hub.db()
        .usage_report(range, filter, thread, zone, now_ms())
        .await
}
