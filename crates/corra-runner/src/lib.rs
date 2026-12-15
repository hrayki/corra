pub mod agent_token;
pub mod agents;
pub mod calls;
mod claude_setup;
mod cleanup;
pub mod files;
pub mod gh;
pub mod git;
pub mod git_proxy;
pub mod images;
pub mod local;
pub mod mise;
pub mod paths;
#[cfg(target_os = "linux")]
pub mod reaper;
pub mod secrets;
pub mod service;
pub mod setup;
mod skills;
#[cfg(unix)]
pub mod sprite;
pub mod sync;
pub mod term;
pub mod tls;
mod update;
pub mod worktree;
pub mod zipstream;

mod runner;

pub use runner::{Options, run};

#[cfg(test)]
mod tests {
    #[test]
    fn tls_prefers_hybrid_post_quantum_key_exchange() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let provider = rustls::crypto::CryptoProvider::get_default().unwrap();
        assert_eq!(
            provider.kx_groups.first().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
    }
}
