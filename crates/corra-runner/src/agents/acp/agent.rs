use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use corra_proto::*;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::process::Command;

use super::Watch;
use super::dialect::Dialect;
use super::left::Task;
use crate::agents::Harness;
use crate::agents::SessionCtx;

pub trait AcpAgent: Harness {
    fn harness(&self) -> HarnessInfo {
        HarnessInfo::of(self.kind())
    }

    fn shares_process(&self) -> bool {
        false
    }

    fn install<'a>(&'a self, ctx: &'a SessionCtx) -> BoxFuture<'a, Result<PathBuf>>;

    fn reopen<'a>(&'a self, _ctx: &'a SessionCtx, _bin: &'a Path) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn args(&self, cmd: &mut Command, ctx: &SessionCtx, bypass: bool);

    fn env(&self, _cmd: &mut Command, _ctx: &SessionCtx) {}

    fn dialect(&self, _ctx: &SessionCtx) -> Option<Box<dyn Dialect>> {
        None
    }

    fn lists_efforts_by_model(&self) -> bool {
        false
    }

    fn bypass_flag(&self) -> bool {
        false
    }

    fn bypass_mode(&self) -> Option<&'static str> {
        None
    }

    fn reply_ends_with_usage(&self) -> bool {
        false
    }

    fn output_leaves_out_thinking(&self) -> bool {
        false
    }

    fn trusts_session_cost(&self) -> bool {
        true
    }

    fn auth_method(&self, _ctx: &SessionCtx) -> Option<&'static str> {
        None
    }

    fn login(&self, _bin: &Path, _ctx: &SessionCtx) -> Option<Command> {
        None
    }

    fn signed_out(&self) -> String;

    fn sign_in_refused(&self) -> String {
        self.signed_out()
    }

    fn key_refused(&self, code: i64, msg: &str) -> String {
        format!(
            "{} didn't take its API key ({code}): {msg}",
            self.kind().name()
        )
    }

    fn is_steps(&self, _u: &Value) -> bool {
        false
    }

    fn background_after(&self, _input: &Value) -> Option<Duration> {
        None
    }

    fn wait_of(&self, _name: &str, _input: &Value) -> Option<Duration> {
        None
    }

    fn subagent(&self, _name: &str, _input: &Value) -> Option<Subagent> {
        None
    }

    fn child_of(&self, _u: &Value) -> Option<(String, Option<String>)> {
        None
    }

    fn backgrounded(&self, _u: &Value) -> Option<String> {
        None
    }

    fn left_running(&self, _u: &Value) -> Option<u32> {
        None
    }

    fn left_env(&self, _session: &str) -> String {
        String::new()
    }

    fn processes(&self, _task: &Task) -> Vec<u32> {
        vec![]
    }

    fn stop_command(&self, _session: &str, _task: &str) -> Option<(&'static str, Value)> {
        None
    }

    fn stops_children(&self) -> bool {
        false
    }

    fn fork_at(&self, _params: &mut Value, _message: &str) {}

    fn reports_compactions(&self) -> bool {
        true
    }

    fn can(&self, _init: &Value, harness: HarnessInfo) -> HarnessInfo {
        harness
    }

    fn mcp_call(&self, _name: &str, _input: &Value) -> Option<(String, Value)> {
        None
    }

    fn known_as(&self, _name: &str) -> Option<&'static str> {
        None
    }

    fn script_calls(&self, _u: &Value) -> Vec<ScriptCall> {
        vec![]
    }

    fn retry(&self, _u: &Value) -> Option<Retry> {
        None
    }

    fn child_update(&self, _method: &str, _params: &Value) -> Option<ChildNotice> {
        None
    }

    fn client_meta(&self) -> Option<Value> {
        None
    }

    fn watch(&self, _session: &str) -> Option<Watch> {
        None
    }

    fn spent_so_far(&self, usage: &Value) -> u64 {
        usage["used"].as_u64().unwrap_or(0)
    }

    fn failure_in_reply(&self, _reply: &str) -> Option<String> {
        None
    }

    fn pictures_in(&self, _output: &str) -> Vec<String> {
        vec![]
    }

    fn limit_in_reply(&self, _reply: &str, _now: i64) -> Option<(String, Option<i64>)> {
        None
    }

    fn approval_warning(&self, _options: &[Value]) -> Option<String> {
        None
    }

    fn asks_question(&self, _tool_call: &str) -> bool {
        false
    }

    fn untitled(&self, title: &str) -> bool {
        title.trim().is_empty()
    }
}

pub struct ScriptCall {
    pub name: String,
    pub input: Value,
    pub failed: bool,
}

pub enum Retry {
    Over,
    Waits {
        attempt: u64,
        until: Option<i64>,
        error: String,
    },
}

#[derive(Debug, PartialEq)]
pub struct ChildNotice {
    pub child: String,
    pub title: Option<String>,
    pub what: ChildUpdate,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChildUpdate {
    Running,
    Ended { failed: bool },
    Update(Value),
}

pub(super) fn command(agent: &dyn AcpAgent, bin: &Path, ctx: &SessionCtx, bypass: bool) -> Command {
    let mut cmd = Command::new(bin);
    agent.args(&mut cmd, ctx, bypass);
    cmd.current_dir(&ctx.cwd)
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE");
    for (k, v) in &ctx.spec.agent_env {
        cmd.env(k, v);
    }
    crate::agents::session_env(&mut cmd, ctx);
    agent.env(&mut cmd, ctx);
    cmd
}
