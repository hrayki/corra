use corra_hub::db::SCHEMA_VERSION;
use corra_proto::*;

use super::schema::{fixture_of, migrate};

fn n_of(c: &rusqlite::Connection, kind: &str, id: &str) -> i64 {
    c.query_row(
        "SELECT n FROM changes WHERE kind = ?1 AND id = ?2",
        [kind, id],
        |r| r.get(0),
    )
    .unwrap()
}

#[tokio::test]
async fn thread_event_project_machine_and_delete_writes_bump_the_change_log() {
    let dir = fixture_of(&format!("corra-v{SCHEMA_VERSION}.db"));
    let hub = migrate(dir.path()).await;
    let c = crate::db_file(dir.path());
    let threads = hub.db().threads().await.unwrap();
    let lead = threads
        .iter()
        .find(|t| t.title == "lead the fixture work")
        .unwrap()
        .clone();
    let team = hub
        .db()
        .projects()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let laptop = hub
        .db()
        .machines()
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.name == "laptop")
        .unwrap();
    let id = lead.id.to_string();
    let before = n_of(&c, "thread", &id);
    hub.change_thread(
        lead.id,
        corra_hub::hub::ThreadChange {
            title: Some("renamed".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let updated = n_of(&c, "thread", &id);
    assert!(updated > before);
    hub.append(
        lead.id,
        None,
        now_ms(),
        Event::Notice {
            level: NoticeLevel::Info,
            text: "a notice".into(),
        },
    )
    .await
    .unwrap();
    let appended = n_of(&c, "thread", &id);
    assert!(appended > updated);
    let project_before = n_of(&c, "project", &team.id.to_string());
    hub.db()
        .change_project(team.id, |p| {
            p.rules = "new rules".into();
            Ok(Some(()))
        })
        .await
        .unwrap();
    assert!(n_of(&c, "project", &team.id.to_string()) > project_before);
    let machine_before = n_of(&c, "machine", &laptop.id.to_string());
    hub.db()
        .set_machine_name(laptop.id, "renamed laptop")
        .await
        .unwrap();
    assert!(n_of(&c, "machine", &laptop.id.to_string()) > machine_before);
    hub.change_thread(
        lead.id,
        corra_hub::hub::ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let hidden = n_of(&c, "thread", &id);
    hub.delete_thread(lead.id).await.unwrap();
    assert!(n_of(&c, "thread", &id) > hidden);
    let gone: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM thread_gone WHERE thread = ?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(gone, 1);
    assert!(hub.db().insert_thread(&lead).await.is_err());
}
