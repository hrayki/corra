use corra_hub::db::Db;
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::new_id;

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

    for project in [web, ops] {
        let tools = corra_hub::tools::defs_for(&hub, &project).await;
        let text = hub
            .runtime_context(
                &project,
                new_id(),
                &hub.project_env(&project).await.unwrap(),
                &tools,
            )
            .await
            .unwrap();
        assert!(text.contains("STRIPE_KEY"), "{text}");
        for t in tools {
            let name = t.mcp_name();
            let named = text.split([' ', ',', '\n']).filter(|w| *w == name).count();
            assert_eq!(named, 1, "{name} in {text}");
        }
        assert!(!text.contains("More:"), "{text}");
        for value in ["sk_test_value_1", "ghp_value_2", "ak-value-3", "as-value-4"] {
            assert!(!text.contains(value), "{value} leaked into {text}");
        }
    }
}
