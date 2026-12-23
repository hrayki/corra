use std::time::Duration;

use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, ProjectChange};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::access::*;
use super::access_edges::*;

async fn laptop_of(r: &Rig) -> (Machine, Project, mpsc::UnboundedReceiver<HubMsg>) {
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let home = r.hub.computer_project(laptop.id).await.unwrap();
    let runner = attach(&r.hub, laptop.id).await;
    (laptop, home, runner)
}

async fn started(r: &Rig, from: &Thread, what: Value) -> Thread {
    let made = call(&r.hub, from, "threads.start", what).await.unwrap();
    let id = made["threads"][0]["thread"].as_str().unwrap();
    r.hub
        .db()
        .thread(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap()
}

fn asks_for(what: Value) -> Value {
    let mut what = what;
    what["why"] = json!("deploy the site");
    what
}

async fn tries(r: &Rig, from: &Thread, what: Value) -> Result<Value, String> {
    call(&r.hub, from, "access.request", asks_for(what))
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tokio::test]
async fn a_lent_computer_reaches_only_the_threads_started_there_under_that_grant() {
    let r = rig().await;
    let (laptop, home, _runner) = laptop_of(&r).await;
    let mine = thread(&r.hub, home.id, laptop.id, "the user's own").await;
    let bypass = AgentSettings {
        permission_mode: Some("bypassPermissions".into()),
        ..Default::default()
    };
    r.hub.update_settings(mine.id, bypass).await.unwrap();
    let computers = json!({ "computers": ["laptop"], "hours": 1 });
    let first = lend(&r, computers.clone()).await;
    let start = json!({ "project": home.name, "prompt": "look", "wake": "never" });
    let to = |t: &Thread| json!({ "thread": t.id.to_string(), "message": "hi" });
    let ours = started(&r, &r.asker, start.clone()).await;
    call(&r.hub, &r.asker, "threads.send", to(&ours))
        .await
        .unwrap();
    for action in ["threads.send", "threads.stop"] {
        let refused = reads(call(&r.hub, &r.asker, action, to(&mine)).await);
        assert!(refused.contains("started there"), "{refused}");
    }

    let longer = lend(&r, json!({ "computers": ["laptop"], "hours": 5 })).await;
    call(&r.hub, &r.asker, "threads.send", to(&ours))
        .await
        .expect("a longer grant lost the threads of the one it replaced");
    end_now(&r, &longer).await.unwrap();
    user_says(&r.hub, r.asker.id, "use it again").await;
    lend(&r, computers).await;
    let refused = call(&r.hub, &r.asker, "threads.send", to(&ours)).await;
    assert!(reads(refused).contains("started there"));
    assert_ne!(first, longer);
}

#[tokio::test]
async fn a_no_closes_every_card_with_the_refused_thing() {
    let r = rig().await;
    let token = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let both = ask(&r, json!({ "env": ["CLOUD_ACCOUNT", "CLOUD_TOKEN"] })).await;
    let apart = ask(&r, json!({ "repos": ["acme/api"] })).await;
    let mixed = ask(&r, json!({ "env": ["CLOUD_TOKEN"], "repos": ["acme/api"] })).await;
    respond(&r.hub, r.asker.id, &token, no()).await.unwrap();
    for request in [&both, &mixed] {
        assert!(!request_waits(&r.hub, r.asker.id, request).await);
        assert!(respond(&r.hub, r.asker.id, request, yes()).await.is_err());
    }
    assert!(request_waits(&r.hub, r.asker.id, &apart).await);
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_no_holds_in_the_whole_family_until_the_user_writes_to_who_asked_or_asks() {
    let r = rig().await;
    let spawn = json!({ "prompt": "help", "wake": "never" });
    let parent = r.asker.clone();
    let child = started(&r, &parent, spawn.clone()).await;
    let grandchild = started(&r, &child, spawn.clone()).await;
    let stranger = thread(&r.hub, r.project.id, r.cloud, "stranger").await;
    let key = json!({ "env": ["CLOUD_TOKEN"] });
    let waits = tries(&r, &grandchild, key.clone()).await.unwrap()["request"]
        .as_str()
        .unwrap()
        .to_string();
    let asked = tries(&r, &child, key.clone()).await.unwrap();
    let request = asked["request"].as_str().unwrap();
    respond(&r.hub, child.id, request, no()).await.unwrap();
    assert!(!request_waits(&r.hub, grandchild.id, &waits).await);
    let sibling = started(&r, &parent, spawn).await;
    for from in [&parent, &child, &grandchild, &sibling] {
        let refused = tries(&r, from, key.clone()).await.unwrap_err();
        assert!(refused.contains("said no to Cloud token"), "{refused}");
    }
    let elsewhere = r
        .hub
        .create_project(corra_hub::hub::NewProject {
            name: "elsewhere".into(),
            machine: Some(r.cloud),
            ..Default::default()
        })
        .await
        .unwrap();
    let apart = thread(&r.hub, elsewhere.id, r.cloud, "apart").await;
    assert!(tries(&r, &apart, key.clone()).await.is_ok());
    assert!(tries(&r, &stranger, key.clone()).await.is_err());

    user_says(&r.hub, parent.id, "you may ask").await;
    assert!(tries(&r, &parent, key.clone()).await.is_ok());
    assert!(tries(&r, &sibling, key.clone()).await.is_err());
    user_says(&r.hub, child.id, "ask again if you must").await;
    for from in [&child, &grandchild, &sibling] {
        assert!(tries(&r, from, key.clone()).await.is_ok());
    }
}

#[tokio::test]
async fn ending_access_by_hand_counts_as_a_no() {
    let mut r = rig().await;
    let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 1 })).await;
    told(&mut r).await;
    let longer = ask(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 5 })).await;
    end_now(&r, &request).await.unwrap();
    assert!(!request_waits(&r.hub, r.asker.id, &longer).await);
    let refused = tries(&r, &r.asker, json!({ "env": ["CLOUD_TOKEN"] })).await;
    assert!(refused.unwrap_err().contains("Cloud token"));
    let note = told(&mut r).await;
    assert!(
        note.contains("the user ended it") && !note.contains("Ask again with"),
        "{note}"
    );
    user_says(&r.hub, r.asker.id, "ask me again").await;
    assert!(
        tries(&r, &r.asker, json!({ "env": ["CLOUD_TOKEN"] }))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_flood_of_statuses_reaches_the_app_as_a_few_with_the_newest_last() {
    let r = rig().await;
    let mut news = r.hub.subscribe();
    let (tx, _acks) = mpsc::unbounded_channel();
    for n in 1..=300 {
        let msg = RunnerMsg::Status {
            thread: r.asker.id,
            status: json!({ "kind": "status", "background": n }),
        };
        r.hub.from_runner(r.cloud, &tx, msg).await.unwrap();
    }
    let mut seen = vec![];
    while seen.last() != Some(&300) {
        let out = tokio::time::timeout(Duration::from_secs(5), news.recv())
            .await
            .expect("the newest status never came")
            .unwrap();
        if let corra_hub::hub::Outbound::Thread(_, m) = &*out {
            let m = serde_json::to_value(m).unwrap();
            if m["t"] == "status" {
                seen.push(m["status"]["background"].as_i64().unwrap());
            }
        }
    }
    assert!(seen.len() < 60, "{} statuses went out", seen.len());
    assert!(seen.is_sorted(), "{seen:?}");
}

#[test]
fn an_older_desktop_reads_the_end_of_access_as_a_cancelled_request() {
    #[derive(serde::Deserialize, Debug, PartialEq)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Before {
        Allow { always: bool },
        Deny { message: Option<String> },
        Answers { answers: Vec<Vec<String>> },
        Cancelled,
    }
    let ended = json!({ "type": "cancelled", "why": "user" });
    let now: RequestResponse = serde_json::from_value(ended.clone()).unwrap();
    assert_eq!(serde_json::to_value(now).unwrap(), ended);
    assert_eq!(
        serde_json::from_value::<Before>(ended).unwrap(),
        Before::Cancelled
    );
    let newer = json!({ "type": "cancelled", "why": "a_reason_from_later" });
    assert_eq!(
        serde_json::from_value::<RequestResponse>(newer).unwrap(),
        RequestResponse::CANCELLED
    );
}

#[tokio::test]
async fn an_app_that_cannot_show_the_card_is_told_what_to_update() {
    let r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let refused = respond_to(
        &r.hub,
        r.asker.id,
        &request,
        json!({ "type": "deny" }),
        Value::Null,
    )
    .await;
    let why = refused.unwrap_err().to_string();
    assert!(why.contains("Corra Desktop"), "{why}");
}

#[tokio::test]
async fn removing_a_computer_first_takes_the_keys_its_own_threads_hold() {
    let r = rig().await;
    let (laptop, home, mut runner) = laptop_of(&r).await;
    let local = thread(&r.hub, home.id, laptop.id, "local work").await;
    turn_starts(&r.hub, local.id, "l1").await;
    let asked = tries(&r, &local, json!({ "env": ["CLOUD_TOKEN"] }))
        .await
        .unwrap();
    let request = asked["request"].as_str().unwrap().to_string();
    respond(&r.hub, local.id, &request, yes()).await.unwrap();
    next(&r.hub, laptop.id, &mut runner).await;
    let hub = r.hub.clone();
    let removing =
        tokio::spawn(async move { corra_hub::lifecycle::remove_paired(&hub, laptop.id).await });
    let mut before_removal = false;
    let mut held = Vec::new();
    while let Some(msg) = runner.recv().await {
        if let HubMsg::Request { id, .. } = &msg {
            held.push(*id);
        }
        if deleted(&msg).is_some() {
            let m = r.hub.db().machine(laptop.id).await.unwrap().unwrap();
            before_removal = m.status != MachineStatus::Destroyed;
            break;
        }
    }
    assert!(before_removal, "the file was left on the removed computer");
    for id in held {
        r.hub.resolve_pending(laptop.id, id, Ok(json!({})));
    }
    let answering = async {
        while let Some(msg) = runner.recv().await {
            if let HubMsg::Request { id, .. } = &msg {
                r.hub.resolve_pending(laptop.id, *id, Ok(json!({})));
            }
        }
    };
    tokio::select! {
        done = removing => done.unwrap().unwrap(),
        () = answering => panic!("the runner went away"),
    }
    assert!(r.hub.live_access(local.id).await.unwrap().is_empty());
    let last = answers(&r.hub, local.id, &request).await.pop().unwrap();
    assert_eq!(last["why"], "removed");
}

#[tokio::test]
async fn what_was_allowed_for_good_ends_when_the_project_loses_it() {
    let mut r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let forever = RequestResponse::Allow { always: true };
    respond(&r.hub, r.asker.id, &request, forever)
        .await
        .unwrap();
    told(&mut r).await;
    let none = ProjectChange {
        env: Some(vec![]),
        ..Default::default()
    };
    r.hub.change_project(r.project.id, none).await.unwrap();
    let ended = heard(&mut r).await;
    assert!(deleted(&ended).is_some(), "{ended:?}");
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn asking_again_never_points_at_a_file_that_is_not_there() {
    let mut r = rig().await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    prompt_answering(&mut r, Err("no space left".into())).await;
    for (placed, words) in [
        (
            Err("no space left".to_string()),
            "isn't on this machine yet",
        ),
        (Ok(json!({})), "&& command )"),
    ] {
        let answer = asks_answering(&mut r, json!({ "env": ["CLOUD_TOKEN"] }), placed).await;
        assert_eq!(answer["status"], "allowed");
        assert!(answer["how"].to_string().contains(words), "{answer}");
    }
}

#[tokio::test]
async fn an_error_about_several_guesses_never_says_which_was_right() {
    let r = rig().await;
    let refused = ask(&r, json!({ "repos": ["acme/api"] })).await;
    respond(&r.hub, r.asker.id, &refused, no()).await.unwrap();
    let guess = async |what: Value| tries(&r, &r.asker, what).await.unwrap_err();
    let (right, wrong) = ("other/site", "acme/ghost");
    let ghosts = guess(json!({ "repos": [wrong, "acme/ghost-2"] })).await;
    assert_eq!(guess(json!({ "repos": [right, wrong] })).await, ghosts);
    assert_eq!(guess(json!({ "repos": [wrong, right] })).await, ghosts);
    assert_eq!(
        guess(json!({ "repos": [right, "acme/blocked"] })).await,
        ghosts
    );
    assert!(
        !ghosts.contains("ghost") && !ghosts.contains("site"),
        "{ghosts}"
    );
    for renamed in ["acme/old-site", "acme/old-api"] {
        assert_eq!(guess(json!({ "repos": [renamed, right] })).await, ghosts);
        assert_eq!(guess(json!({ "repos": [renamed, wrong] })).await, ghosts);
    }
    for beside in [
        json!({ "computers": ["nowhere"] }),
        json!({ "env": ["NOTHING_LIKE_IT"] }),
        json!({ "repos": ["acme/site"] }),
    ] {
        let with = |repo: &str| {
            let mut what = beside.clone();
            let mut repos = beside["repos"].as_array().cloned().unwrap_or_default();
            repos.insert(0, json!(repo));
            what["repos"] = json!(repos);
            what
        };
        assert_eq!(guess(with(right)).await, guess(with(wrong)).await);
    }
    ask(&r, json!({ "repos": ["acme/docs"] })).await;
    for n in 0..4 {
        r.hub
            .save_env(None, &format!("Key {n}"), &format!("KEY_{n}"), Some("v"))
            .await
            .unwrap();
        ask(&r, json!({ "env": [format!("KEY_{n}")] })).await;
    }
    assert_eq!(
        guess(json!({ "repos": [right] })).await,
        guess(json!({ "repos": [wrong] })).await
    );
}

async fn notices(hub: &HubRef, thread: ThreadId) -> String {
    let events = hub.db().events_after(thread, 0, 1000).await.unwrap();
    let said: Vec<String> = events
        .into_iter()
        .filter_map(|e| {
            if let Event::Notice { text, .. } = e.event {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    said.join("\n")
}

#[tokio::test]
async fn a_removed_computer_hands_back_the_users_words_and_no_note_of_the_hub() {
    let r = rig().await;
    let (laptop, home, _) = laptop_of(&r).await;
    let local = thread(&r.hub, home.id, laptop.id, "local work").await;
    let asked = tries(&r, &local, json!({ "env": ["CLOUD_TOKEN"] }))
        .await
        .unwrap();
    r.hub.detach_runner(laptop.id);
    let request = asked["request"].as_str().unwrap();
    respond(&r.hub, local.id, request, yes()).await.unwrap();
    user_says(&r.hub, local.id, "my own words").await;
    corra_hub::lifecycle::remove_paired(&r.hub, laptop.id)
        .await
        .unwrap();
    let said = notices(&r.hub, local.id).await;
    assert!(said.contains("my own words"), "{said}");
    assert!(!said.contains("[corra]"), "{said}");
}

#[tokio::test]
async fn cards_about_a_lent_repo_close_with_it_and_a_late_yes_is_not_kept() {
    let r = rig().await;
    let pushed = fake_git(&r.hub).await;
    crate::seed_default_branch(r.dir.path(), "acme/api", "main");
    let request = lend(&r, json!({ "repos": ["acme/api"] })).await;
    let main = recorded("main");
    let push = slow_push(&r, &main).await;
    let pushing = tokio::spawn(async move { push.finish(&main).await });
    let push_card = card(&r.hub, r.asker.id, "git.push").await;
    let (hub, asker) = (r.hub.clone(), r.asker.clone());
    let merging = tokio::spawn(async move {
        let what = json!({ "repo": "acme/api", "number": 7 });
        call(&hub, &asker, "github.pr.merge", what).await
    });
    let merge_card = card(&r.hub, r.asker.id, "github.pr.merge").await;
    end_now(&r, &request).await.unwrap();
    for request in [push_card, merge_card] {
        assert!(!request_waits(&r.hub, r.asker.id, &request).await);
        assert!(respond(&r.hub, r.asker.id, &request, yes()).await.is_err());
    }
    let _ = pushing.await.unwrap();
    assert!(merging.await.unwrap().is_err());
    assert_eq!(*pushed.lock().unwrap(), 0);

    user_says(&r.hub, r.asker.id, "once more").await;
    let request = lend(&r, json!({ "repos": ["acme/api"] })).await;
    let main = recorded("main");
    let push = slow_push(&r, &main).await;
    let pushing = tokio::spawn(async move { push.finish(&main).await });
    let push_card = card(&r.hub, r.asker.id, "git.push").await;
    respond(&r.hub, r.asker.id, &push_card, yes())
        .await
        .unwrap();
    pushing.await.unwrap();
    end_now(&r, &request).await.unwrap();
    let kept: i64 = crate::db_file(r.dir.path())
        .query_row("SELECT COUNT(*) FROM push_grants", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 0, "a yes outlived the access it was given under");
}

#[tokio::test]
async fn an_answer_that_cannot_be_written_allows_nothing_and_can_be_given_again() {
    let r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let file = crate::db_file(r.dir.path());
    file.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON events WHEN NEW.kind = 'request_resolved'
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
    )
    .unwrap();
    assert!(respond(&r.hub, r.asker.id, &request, yes()).await.is_err());
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
    file.execute_batch("DROP TRIGGER full").unwrap();
    respond(&r.hub, r.asker.id, &request, yes()).await.unwrap();
    assert_eq!(r.hub.live_access(r.asker.id).await.unwrap().len(), 1);
    file.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON events WHEN NEW.kind = 'request_resolved'
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
    )
    .unwrap();
    assert!(end_now(&r, &request).await.is_err());
    file.execute_batch("DROP TRIGGER full").unwrap();
    end_now(&r, &request)
        .await
        .expect("a failed end couldn't be tried again");
}

#[tokio::test]
async fn the_asker_stops_hearing_from_a_lent_computer_when_the_access_ends() {
    let mut r = rig().await;
    let (_laptop, home, _runner) = laptop_of(&r).await;
    let request = lend(&r, json!({ "computers": ["laptop"] })).await;
    told(&mut r).await;
    let one = started(&r, &r.asker, json!({ "project": home.name, "prompt": "a" })).await;
    let batch = json!({
        "project": home.name, "threads": [{ "prompt": "b" }, { "prompt": "c" }]
    });
    let two = started(&r, &r.asker, batch).await;
    assert_eq!(r.hub.follower(one.id).await, Some(r.asker.id));
    assert_eq!(r.hub.waiter(two.id).await, Some(r.asker.id));
    end_now(&r, &request).await.unwrap();
    assert_eq!(r.hub.follower(one.id).await, None);
    assert_eq!(r.hub.waiter(two.id).await, None);
}

#[tokio::test]
async fn asking_again_for_the_same_hours_is_the_same_access() {
    let mut r = rig().await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 2 })).await;
    crate::db_file(r.dir.path())
        .execute("UPDATE access_grants SET until = until - 300000", [])
        .unwrap();
    let same = json!({ "env": ["CLOUD_TOKEN"], "hours": 2 });
    let answer = asks_answering(&mut r, same, Ok(json!({}))).await;
    assert_eq!(answer["status"], "allowed");
}

#[tokio::test]
async fn a_new_value_ends_the_access_to_the_old_one() {
    let r = rig().await;
    let saved = r.hub.env_secrets().await.unwrap();
    let key = &saved.iter().find(|e| e.var == "CLOUD_TOKEN").unwrap().key;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    r.hub
        .save_env(Some(key), "Cloud token", "CLOUD_TOKEN", Some("rotated"))
        .await
        .unwrap();
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_env_var_that_cannot_be_ended_is_not_changed() {
    let r = rig().await;
    let saved = r.hub.env_secrets().await.unwrap();
    let key = &saved.iter().find(|e| e.var == "CLOUD_TOKEN").unwrap().key;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    crate::db_file(r.dir.path())
        .execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON events
             BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
        )
        .unwrap();
    let saved = r
        .hub
        .save_env(Some(key), "Billing", "BILLING", Some("other"))
        .await;
    assert!(saved.is_err());
    let value = r.hub.secrets().get(&corra_hub::keys::env_value(key)).await;
    assert_eq!(value.unwrap().as_deref(), Some(VALUE));
}

#[tokio::test]
async fn a_thread_that_moved_leaves_no_key_on_the_machine_it_left() {
    let mut r = rig().await;
    let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    told(&mut r).await;
    let next_cloud = machine(&r.hub, "cloud-2", "sprites", Some(r.project.id)).await;
    let mut moved = attach(&r.hub, next_cloud.id).await;
    crate::db_file(r.dir.path())
        .execute(
            "UPDATE threads SET machine = ?1 WHERE id = ?2",
            [next_cloud.id.to_string(), r.asker.id.to_string()],
        )
        .unwrap();
    user_says(&r.hub, r.asker.id, "carry on there").await;
    let placed = loop {
        if let HubMsg::Request {
            body: RunnerRequest::GiveAccess { file, .. },
            ..
        } = next(&r.hub, next_cloud.id, &mut moved).await
        {
            break file;
        }
    };
    assert_eq!(deleted(&heard(&mut r).await), Some(placed.as_str()));
    while !matches!(
        next(&r.hub, next_cloud.id, &mut moved).await,
        HubMsg::Prompt { .. }
    ) {}
    end_now(&r, &request).await.unwrap();
    let gone = next(&r.hub, next_cloud.id, &mut moved).await;
    assert_eq!(deleted(&gone), Some(placed.as_str()));
}

#[tokio::test]
async fn a_thread_left_on_a_lent_computer_reaches_nobody_once_the_access_ends() {
    let r = rig().await;
    let (_laptop, home, _runner) = laptop_of(&r).await;
    let request = lend(&r, json!({ "computers": ["laptop"] })).await;
    let start = json!({ "project": home.name, "prompt": "look", "wake": "never" });
    let ours = started(&r, &r.asker, start).await;
    let report = json!({ "thread": r.asker.id.to_string(), "message": "found it" });
    call(&r.hub, &ours, "threads.send", report.clone())
        .await
        .unwrap();
    end_now(&r, &request).await.unwrap();
    let refused = reads(call(&r.hub, &ours, "threads.send", report).await);
    assert!(refused.contains("has ended"), "{refused}");
    let elsewhere = json!({ "project": r.project.name, "prompt": "go on", "wake": "never" });
    let refused = reads(call(&r.hub, &ours, "threads.start", elsewhere).await);
    assert!(refused.contains("has ended"), "{refused}");
}

#[tokio::test]
async fn access_that_holds_opens_no_card_past_the_most_that_wait() {
    let r = rig().await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 1 })).await;
    for n in 0..5 {
        let (label, var) = (format!("Key {n}"), format!("KEY_{n}"));
        r.hub.save_env(None, &label, &var, Some("v")).await.unwrap();
        ask(&r, json!({ "env": [var] })).await;
    }
    let longer = tries(&r, &r.asker, json!({ "env": ["CLOUD_TOKEN"], "hours": 9 })).await;
    assert!(longer.unwrap_err().contains("already wait"));
}

#[tokio::test]
async fn a_no_holds_in_the_project_after_its_thread_is_gone() {
    let r = rig().await;
    let key = json!({ "env": ["CLOUD_TOKEN"] });
    let second = thread(&r.hub, r.project.id, r.cloud, "second").await;
    let waits = tries(&r, &second, key.clone()).await.unwrap();
    let waits = waits["request"].as_str().unwrap();
    let request = ask(&r, key.clone()).await;
    respond(&r.hub, r.asker.id, &request, no()).await.unwrap();
    assert!(!request_waits(&r.hub, second.id, waits).await);
    assert!(tries(&r, &second, key.clone()).await.is_err());
    r.hub.remove_thread(r.asker.id).await.unwrap();
    let third = thread(&r.hub, r.project.id, r.cloud, "third").await;
    for from in [&second, &third] {
        let refused = tries(&r, from, key.clone()).await.unwrap_err();
        assert!(refused.contains("said no to Cloud token"), "{refused}");
    }
    user_says(&r.hub, second.id, "you may ask").await;
    assert!(tries(&r, &second, key.clone()).await.is_ok());
    assert!(tries(&r, &third, key.clone()).await.is_err());

    let made = exec_call(
        &r.hub,
        AppCall::CreateThread {
            project: r.project.id,
            agent: AgentKind::Claude,
            machine: Some(r.cloud),
            cwd: None,
            settings: AgentSettings::default(),
            input: vec![InputPart::Text {
                text: "use the token".into(),
            }],
            fresh: None,
            max_hours: None,
            client_id: None,
        },
    )
    .await
    .unwrap();
    let made: Thread = serde_json::from_value(made).unwrap();
    assert!(tries(&r, &made, key).await.is_ok());
}

#[tokio::test]
async fn a_thread_on_a_lent_computer_starts_in_an_empty_folder_and_closes_to_the_asker() {
    let r = rig().await;
    let (laptop, home, _runner) = laptop_of(&r).await;
    let request = lend(&r, json!({ "computers": ["laptop"] })).await;
    let start = json!({ "project": home.name, "prompt": "look", "wake": "never" });
    let ours = started(&r, &r.asker, start.clone()).await;
    let beside = started(&r, &r.asker, start).await;
    assert_ne!(ours.cwd, beside.cwd);
    assert!(ours.cwd.ends_with(&ours.id.to_string()), "{}", ours.cwd);
    turn_starts(&r.hub, ours.id, "o1").await;
    turn_says(&r.hub, ours.id, "o1", "the tax return says 4711").await;
    turn_ends(&r.hub, ours.id, "o1").await;

    let helper = thread(&r.hub, r.project.id, r.cloud, "helper").await;
    let local = thread(&r.hub, home.id, laptop.id, "local work").await;
    let finds = async |from: &Thread| {
        let read = json!({ "thread": ours.id.to_string() });
        let last = json!({ "thread": ours.id.to_string(), "final": true });
        let mut found = vec![];
        for (action, what) in [
            ("threads.read", read),
            ("threads.read", last),
            ("threads.search", json!({ "query": "tax return" })),
            ("threads.list", json!({ "project": home.name })),
        ] {
            let said = call(&r.hub, from, action, what).await;
            found.push(said.is_ok_and(|v| {
                let v = v.to_string();
                v.contains("4711") || (action == "threads.list" && v.contains(&ours.id.to_string()))
            }));
        }
        found
    };
    assert_eq!(finds(&r.asker).await, [true; 4]);
    assert_eq!(finds(&helper).await, [false; 4]);
    end_now(&r, &request).await.unwrap();
    assert_eq!(finds(&r.asker).await, [false; 4]);
    assert_eq!(finds(&helper).await, [false; 4]);
    assert_eq!(finds(&local).await, [true; 4]);
}

#[tokio::test]
async fn a_fork_of_a_thread_on_a_lent_computer_keeps_its_limits() {
    let r = rig().await;
    let (laptop, home, _runner) = laptop_of(&r).await;
    let mine = thread(&r.hub, home.id, laptop.id, "the user's own").await;
    let request = lend(&r, json!({ "computers": ["laptop"] })).await;
    let start = json!({ "project": home.name, "prompt": "look", "wake": "never" });
    let ours = started(&r, &r.asker, start).await;
    turn_starts(&r.hub, ours.id, "o1").await;
    turn_ends(&r.hub, ours.id, "o1").await;
    crate::db_file(r.dir.path())
        .execute(
            "UPDATE threads SET session_id = 'session-ours' WHERE id = ?1",
            [ours.id.to_string()],
        )
        .unwrap();
    let fork = r.hub.fork_thread(ours.id, None).await.unwrap();
    let to = |t: &Thread| json!({ "thread": t.id.to_string(), "message": "hi" });
    let refused = reads(call(&r.hub, &fork, "threads.send", to(&mine)).await);
    assert!(refused.contains("only manager threads"), "{refused}");
    end_now(&r, &request).await.unwrap();
    let refused = reads(call(&r.hub, &fork, "threads.send", to(&r.asker)).await);
    assert!(refused.contains("has ended"), "{refused}");
}

#[tokio::test]
async fn removing_a_silent_computer_waits_for_it_once() {
    let r = rig().await;
    let (laptop, home, mut runner) = laptop_of(&r).await;
    let local = thread(&r.hub, home.id, laptop.id, "local work").await;
    turn_starts(&r.hub, local.id, "l1").await;
    let asked = tries(&r, &local, json!({ "env": ["CLOUD_TOKEN"] }))
        .await
        .unwrap();
    let request = asked["request"].as_str().unwrap();
    respond(&r.hub, local.id, request, yes()).await.unwrap();
    while !matches!(
        next(&r.hub, laptop.id, &mut runner).await,
        HubMsg::Prompt { .. }
    ) {}
    tokio::time::pause();
    let removing = corra_hub::lifecycle::remove_paired(&r.hub, laptop.id);
    tokio::time::timeout(Duration::from_secs(11), removing)
        .await
        .expect("it was waited for more than once")
        .unwrap();
}

#[tokio::test]
async fn one_request_holds_at_most_five_things() {
    let r = rig().await;
    let mut names = vec![];
    for n in 0..6 {
        names.push(format!("KEY_{n}"));
        let label = format!("Key {n}");
        r.hub
            .save_env(None, &label, &names[n], Some("v"))
            .await
            .unwrap();
    }
    let six = tries(&r, &r.asker, json!({ "env": names })).await;
    assert!(six.unwrap_err().contains("at most 5"));
    assert!(
        tries(&r, &r.asker, json!({ "env": names[1..] }))
            .await
            .is_ok()
    );
}
