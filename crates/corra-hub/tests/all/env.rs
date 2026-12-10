use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::AppCall;
use corra_proto::*;

async fn test_hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn project(hub: &HubRef, name: &str, env: &[&str]) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        provider: Some("existing".into()),
        env: env.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn env_of(hub: &HubRef, p: &Project) -> Vec<(String, String)> {
    let p = hub.db().project(p.id).await.unwrap().unwrap();
    hub.project_env(&p).await
}

#[tokio::test]
async fn two_projects_get_the_same_variable_from_different_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let a = hub
        .save_env(None, "Railway — corra", "RAILWAY_TOKEN", Some("one"))
        .await
        .unwrap();
    let b = hub
        .save_env(None, "Railway — arza", "RAILWAY_TOKEN", Some("two"))
        .await
        .unwrap();
    let corra = project(&hub, "corra", &[a.key.as_str()]).await;
    let arza = project(&hub, "arza", &[b.key.as_str()]).await;
    let shared = project(&hub, "docs", &[a.key.as_str()]).await;
    assert_eq!(
        env_of(&hub, &corra).await,
        vec![("RAILWAY_TOKEN".into(), "one".into())]
    );
    assert_eq!(
        env_of(&hub, &arza).await,
        vec![("RAILWAY_TOKEN".into(), "two".into())]
    );
    assert_eq!(
        env_of(&hub, &shared).await,
        vec![("RAILWAY_TOKEN".into(), "one".into())]
    );

    let err = hub
        .resolve_env(&[a.key.clone(), b.key.clone()], false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("RAILWAY_TOKEN"), "{err}");
    let err = hub
        .resolve_env(&["RAILWAY_TOKEN".into()], true)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("more than one"), "{err}");
    assert_eq!(
        hub.resolve_env(&["Railway — arza".into()], true)
            .await
            .unwrap(),
        vec![b.key.clone()]
    );
    assert_eq!(
        hub.resolve_env(&["Railway — arza".into()], false)
            .await
            .unwrap(),
        vec!["Railway — arza".to_string()]
    );
}

#[tokio::test]
async fn deleting_a_secret_takes_it_off_every_project() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let s = hub
        .save_env(None, "Stripe test", "STRIPE_KEY", Some("sk_test"))
        .await
        .unwrap();
    let p = project(&hub, "shop", &[s.key.as_str()]).await;
    exec_call(&hub, AppCall::DeleteEnv { key: s.key.clone() })
        .await
        .unwrap();
    assert!(
        hub.db()
            .project(p.id)
            .await
            .unwrap()
            .unwrap()
            .env
            .is_empty()
    );
    assert!(hub.env_secrets().await.unwrap().is_empty());
    assert!(env_of(&hub, &p).await.is_empty());
}

#[tokio::test]
async fn a_secret_needs_a_label_a_value_and_a_usable_name() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    assert!(hub.save_env(None, "", "X", Some("v")).await.is_err());
    assert!(hub.save_env(None, "X", "1X", Some("v")).await.is_err());
    assert!(hub.save_env(None, "X", "A-B", Some("v")).await.is_err());
    assert!(hub.save_env(None, "X", "X", None).await.is_err());
    hub.save_env(None, "Same", "A", Some("v")).await.unwrap();
    assert!(hub.save_env(None, "same", "B", Some("v")).await.is_err());
}
