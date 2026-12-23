use corra_hub::db::Db;
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;

async fn test_hub() -> (tempfile::TempDir, HubRef) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
    let secrets = Secrets::open(db.clone(), dir.path()).await.unwrap();
    let hub = Hub::new(
        db,
        Providers::new("http://127.0.0.1".into()),
        secrets,
        dir.path().to_path_buf(),
        corra_hub::blobs::Store::new(dir.path(), None),
    );
    (dir, hub)
}

#[tokio::test]
async fn the_runtime_context_names_every_given_env_var_and_holds_no_value() {
    let (_dir, hub) = test_hub().await;
    let stripe = hub
        .save_env(None, "Stripe test", "STRIPE_KEY", Some("sk_test_value_1"))
        .await
        .unwrap();
    crate::sign_in_to_github(&hub, "ghp_value_2").await;
    hub.secrets()
        .set("modal.token_id", "ak-value-3")
        .await
        .unwrap();
    hub.secrets()
        .set("modal.token_secret", "as-value-4")
        .await
        .unwrap();
    let web = hub
        .create_project(NewProject {
            name: "web".into(),
            provider: Some("modal".into()),
            env: vec![stripe.key.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
    let ops = hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("modal".into()),
            env: vec![stripe.key.clone()],
            allow_main: false,
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();

    let normal = hub.runtime_context(&web, &hub.project_env(&web).await);
    assert_eq!(
        normal,
        "Corra runtime for this thread:\n\
         - Project: web. It is not a manager project: this machine reaches only this project's repos and holds none of the hub's keys, and its threads can read every thread but can't control a manager project's threads or threads on a paired computer or a manager machine other than this one, unless the user allows more when you call access.request.\n\
         - Pushing to the default branch or a tag, and merging pull requests (allow_main is off): each waits for the user's yes in this thread; other branches push without asking.\n\
         - Env vars Corra sets for you, by name only; read their values from the environment: STRIPE_KEY.\n"
    );

    let manager = hub.runtime_context(&ops, &hub.project_env(&ops).await);
    assert_eq!(
        manager,
        "Corra runtime for this thread:\n\
         - Project: ops. It is a manager project: you have the tools that manage Corra (projects, machines, env vars, the settings every agent gets, and threads in every project), and gh and git on github.com use the hub's GitHub sign-in while every open thread on this machine is a manager thread.\n\
         - Pushing to the default branch or a tag, and merging pull requests (allow_main is on): Corra doesn't block it, in any repo; whether to ask first is up to the rules below.\n\
         - Env vars Corra sets for you, by name only; read their values from the environment: STRIPE_KEY.\n"
    );

    for text in [&normal, &manager] {
        for value in ["sk_test_value_1", "ghp_value_2", "ak-value-3", "as-value-4"] {
            assert!(!text.contains(value), "{value} leaked into {text}");
        }
    }
}
