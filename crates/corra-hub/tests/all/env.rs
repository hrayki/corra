use corra_hub::hub::{HubRef, NewProject};
use corra_hub::ws::exec_call;
use corra_proto::app::AppCall;
use corra_proto::*;

fn test_hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
    })
    .unwrap()
    .state
    .hub
}

fn project(hub: &HubRef, name: &str, env: &[&str]) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        provider: Some("existing".into()),
        env: env.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    })
    .unwrap()
}

fn env_of(hub: &HubRef, p: &Project) -> Vec<(String, String)> {
    let p = hub.db.project(p.id).unwrap().unwrap();
    hub.project_env(&p)
}

#[tokio::test]
async fn an_env_var_saved_by_name_before_labels_still_reaches_its_projects() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    hub.secrets.set("env.FOO", "1").unwrap();
    let p = project(&hub, "alpha", &["FOO", "LATER"]);
    assert_eq!(env_of(&hub, &p), vec![("FOO".into(), "1".into())]);
    let listed = hub.env_secrets().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].label.as_str(), listed[0].var.as_str()),
        ("FOO", "FOO")
    );
    hub.save_env(Some("FOO"), "Foo — alpha", "FOO", None)
        .unwrap();
    assert_eq!(env_of(&hub, &p), vec![("FOO".into(), "1".into())]);
}

#[tokio::test]
async fn two_projects_get_the_same_variable_from_different_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    let a = hub
        .save_env(None, "Railway — corra", "RAILWAY_TOKEN", Some("one"))
        .unwrap();
    let b = hub
        .save_env(None, "Railway — arza", "RAILWAY_TOKEN", Some("two"))
        .unwrap();
    let corra = project(&hub, "corra", &[a.key.as_str()]);
    let arza = project(&hub, "arza", &[b.key.as_str()]);
    let shared = project(&hub, "docs", &[a.key.as_str()]);
    assert_eq!(
        env_of(&hub, &corra),
        vec![("RAILWAY_TOKEN".into(), "one".into())]
    );
    assert_eq!(
        env_of(&hub, &arza),
        vec![("RAILWAY_TOKEN".into(), "two".into())]
    );
    assert_eq!(
        env_of(&hub, &shared),
        vec![("RAILWAY_TOKEN".into(), "one".into())]
    );

    let err = hub
        .resolve_env(&[a.key.clone(), b.key.clone()], false)
        .unwrap_err();
    assert!(err.to_string().contains("RAILWAY_TOKEN"), "{err}");
    let err = hub
        .resolve_env(&["RAILWAY_TOKEN".into()], true)
        .unwrap_err();
    assert!(err.to_string().contains("more than one"), "{err}");
    assert_eq!(
        hub.resolve_env(&["Railway — arza".into()], true).unwrap(),
        vec![b.key.clone()]
    );
    assert_eq!(
        hub.resolve_env(&["Railway — arza".into()], false).unwrap(),
        vec!["Railway — arza".to_string()]
    );
}

#[tokio::test]
async fn deleting_a_secret_takes_it_off_every_project() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    let s = hub
        .save_env(None, "Stripe test", "STRIPE_KEY", Some("sk_test"))
        .unwrap();
    let p = project(&hub, "shop", &[s.key.as_str()]);
    exec_call(&hub, AppCall::DeleteEnv { key: s.key.clone() })
        .await
        .unwrap();
    assert!(hub.db.project(p.id).unwrap().unwrap().env.is_empty());
    assert!(hub.env_secrets().unwrap().is_empty());
    assert!(env_of(&hub, &p).is_empty());
}

#[tokio::test]
async fn a_secret_needs_a_label_a_value_and_a_usable_name() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    assert!(hub.save_env(None, "", "X", Some("v")).is_err());
    assert!(hub.save_env(None, "X", "1X", Some("v")).is_err());
    assert!(hub.save_env(None, "X", "A-B", Some("v")).is_err());
    assert!(hub.save_env(None, "X", "X", None).is_err());
    hub.save_env(None, "Same", "A", Some("v")).unwrap();
    assert!(hub.save_env(None, "same", "B", Some("v")).is_err());
}

#[tokio::test]
async fn manager_keys_move_into_saved_env_vars_their_managers_keep() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    let mut manager = project(&hub, "ops", &[]);
    manager.trusted = true;
    hub.db.update_project(&manager).unwrap();
    let plain = project(&hub, "app", &["CLOUDFLARE_API_TOKEN"]);
    hub.secrets.set("railway.token", "rw").unwrap();
    hub.secrets.set("cloudflare.token", "cf").unwrap();
    hub.secrets.set("cloudflare.account_id", "acct").unwrap();
    hub.secrets.set("github.token", "ghp").unwrap();

    hub.move_manager_keys().unwrap();
    hub.move_manager_keys().unwrap();

    let mut got = env_of(&hub, &manager);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("CLOUDFLARE_ACCOUNT_ID".into(), "acct".into()),
            ("CLOUDFLARE_API_TOKEN".into(), "cf".into()),
            ("RAILWAY_API_TOKEN".into(), "rw".into()),
        ]
    );
    assert!(env_of(&hub, &plain).is_empty());
    for old in ["railway.token", "cloudflare.token", "cloudflare.account_id"] {
        assert!(
            hub.secrets.get(old).unwrap().is_none(),
            "{old} is still there"
        );
    }
    assert_eq!(
        hub.trusted_env()
            .into_iter()
            .map(|(k, _)| k)
            .collect::<Vec<_>>(),
        vec!["GH_TOKEN".to_string()]
    );
    let labels: Vec<String> = hub
        .env_secrets()
        .unwrap()
        .into_iter()
        .map(|e| e.label)
        .collect();
    assert_eq!(labels, ["Cloudflare", "Cloudflare account ID", "Railway"]);
}
