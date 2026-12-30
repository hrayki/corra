pub mod access;
pub mod agent_token;
pub mod agents;
pub mod calls;
mod cleanup;
mod clone;
pub mod copy;
pub mod files;
pub mod gh;
pub mod git;
pub mod git_proxy;
pub mod identity;
pub mod images;
pub mod local;
pub mod mise;
mod names;
pub mod paths;
pub mod phone;
pub mod pull;
#[cfg(target_os = "linux")]
pub mod reaper;
pub mod secrets;
pub mod server;
pub mod service;
pub mod setup;
mod sign_in;
mod skills;
pub mod sync;
pub mod term;
#[cfg(test)]
mod testing;
pub mod tls;
pub mod tunnel;
mod update;
mod warm;
pub mod worktree;
pub mod zipstream;

mod runner;

pub(crate) static HOST: std::sync::LazyLock<corra_host::Host> =
    std::sync::LazyLock::new(corra_host::Host::read);

pub(crate) fn transfers() -> &'static corra_host::Transfers {
    static GATE: std::sync::OnceLock<corra_host::Transfers> = std::sync::OnceLock::new();
    GATE.get_or_init(|| corra_host::Transfers::for_host(*HOST))
}

pub use runner::{FIRST_RETRY, Options, run};
