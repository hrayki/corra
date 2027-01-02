use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, NewProject, NewThread, ProjectChange, ThreadChange};
use corra_proto::runner::HubMsg;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::rig::*;

const SECRET: &str = "the heron flies at dawn";

async fn app(hub: &HubRef, what: Value) -> anyhow::Result<Value> {
    exec_call(hub, serde_json::from_value(what).unwrap()).await
}

async fn row(hub: &HubRef, thread: ThreadId) -> Thread {
    hub.db().thread(thread).await.unwrap().unwrap()
}

async fn manager_at(hub: &HubRef, title: &str, place: Value) -> Thread {
    let made = app(
        hub,
        json!({ "op": "create_manager", "place": place, "agent": "claude", "settings": {}, "input": [] }),
    )
    .await
    .unwrap();
    let t: Thread = serde_json::from_value(made).unwrap();
    let change = ThreadChange {
        title: Some(title.into()),
        ..Default::default()
    };
    hub.change_thread(t.id, change).await.unwrap();
    row(hub, t.id).await
}

pub(super) async fn manager(
    hub: &HubRef,
    title: &str,
) -> (Thread, mpsc::UnboundedReceiver<HubMsg>) {
    let t = manager_at(hub, title, json!({ "on": "new", "provider": "modal" })).await;
    let m = machine(hub, &format!("{title}-box"), "modal", Some(t.project)).await;
    let runner = attach(hub, m.id).await;
    hub.db()
        .modify_thread(t.id, move |t| {
            t.machine = Some(m.id);
            true
        })
        .await
        .unwrap();
    let t = row(hub, t.id).await;
    says(hub, &t, "m1", SECRET).await;
    (t, runner)
}

async fn says(hub: &HubRef, t: &Thread, turn: &str, text: &str) {
    turn_starts(hub, t.id, turn).await;
    turn_says(hub, t.id, turn, text).await;
    turn_ends(hub, t.id, turn).await;
}

async fn project_with_a_thread(r: &Rig, name: &str) -> (Project, Thread) {
    let p = r
        .hub
        .create_project(NewProject {
            name: name.into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = machine(&r.hub, &format!("{name}-box"), "modal", Some(p.id)).await;
    let t = thread(&r.hub, p.id, m.id, &format!("{name} work")).await;
    (p, t)
}

fn started(answer: &Value) -> ThreadId {
    let id = answer["threads"][0]["thread"].as_str().unwrap();
    id.parse().unwrap()
}

async fn managers(hub: &HubRef) -> Vec<ThreadId> {
    let mut found = vec![];
    for t in hub.db().threads().await.unwrap() {
        if hub.is_manager(&t).await.unwrap() {
            found.push(t.id);
        }
    }
    found
}

#[tokio::test]
async fn a_normal_thread_reads_a_manager_by_no_route() {
    let r = rig().await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let child = call(
        &r.hub,
        &lead,
        "threads.start",
        json!({ "project": "site", "prompt": "help out", "under_me": true, "wake": "never" }),
    )
    .await
    .unwrap();
    let id = lead.id.to_string();
    let home = r.hub.db().project(lead.project).await.unwrap().unwrap();
    for (action, input) in [
        ("threads.read", json!({ "thread": id })),
        ("threads.read", json!({ "thread": &id[id.len() - 8..] })),
        ("threads.read", json!({ "thread": id, "final": true })),
        ("threads.read", json!({ "thread": id, "page": 1 })),
        (
            "threads.search",
            json!({ "query": "heron dawn", "thread": id }),
        ),
        ("threads.list", json!({ "started_by": id })),
        ("threads.follow", json!({ "thread": id })),
        ("threads.follow", json!({ "thread": id, "follow": false })),
        ("threads.stop", json!({ "thread": id })),
        (
            "threads.change",
            json!({ "threads": [id], "settled": true }),
        ),
        ("threads.change", json!({ "threads": [id], "title": "x" })),
        ("files.list", json!({ "thread": id })),
        ("files.fetch", json!({ "thread": id, "path": "notes.md" })),
    ] {
        let refused = call(&r.hub, &r.worker, action, input.clone()).await;
        assert!(refused.is_err(), "{action} {input}: {refused:?}");
    }
    for input in [
        json!({ "query": "heron dawn" }),
        json!({ "query": "heron dawn", "project": home.name }),
        json!({ "query": "lead" }),
    ] {
        let found = call(&r.hub, &r.worker, "threads.search", input.clone())
            .await
            .unwrap()
            .to_string();
        assert!(
            !found.contains("heron") && !found.contains(&id[id.len() - 6..]),
            "{input}: {found}"
        );
    }
    for input in [
        json!({}),
        json!({ "settled": true }),
        json!({ "project": home.name }),
        json!({ "status": "idle" }),
    ] {
        let list = call(&r.hub, &r.worker, "threads.list", input.clone())
            .await
            .unwrap();
        let listed = list["threads"].as_array().unwrap();
        assert!(listed.iter().all(|t| t["id"] != id), "{input}: {list}");
        assert_eq!(list["managers"], json!([{ "id": id, "title": "lead" }]));
        assert!(!list.to_string().contains("heron"));
    }
    let list = call(&r.hub, &r.worker, "threads.list", json!({}))
        .await
        .unwrap();
    let child = started(&child).to_string();
    let child = list["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == child)
        .expect("a manager's own thread hides with it");
    assert_eq!(child["started_by"], id);
    assert_eq!(r.hub.follower(lead.id).await, None);
    let now = row(&r.hub, lead.id).await;
    assert_eq!((now.title.as_str(), now.settled_at), ("lead", None));

    let seen = call(
        &r.hub,
        &lead,
        "threads.search",
        json!({ "query": "heron dawn" }),
    );
    assert!(seen.await.unwrap().to_string().contains("heron"));
}

#[tokio::test]
async fn a_normal_thread_asks_a_manager_and_gets_its_answer_as_a_message() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.worker.id, "t1").await;
    let (lead, mut runner) = manager(&r.hub, "lead").await;
    let ask = json!({ "thread": lead.id, "message": "may I have the staging key?" });
    call(&r.hub, &r.worker, "threads.send", ask).await.unwrap();
    let heard = told_at(&r.hub, lead.machine.unwrap(), &mut runner).await;
    assert!(heard.contains("staging key"), "{heard}");

    let answer = json!({ "thread": r.worker.id, "message": "it is in your env now" });
    call(&r.hub, &lead, "threads.send", answer).await.unwrap();
    assert!(told(&mut r).await.contains("in your env now"));
}

#[tokio::test]
async fn a_normal_thread_reads_other_projects_but_touches_nothing_there() {
    let r = rig().await;
    let (shop, other) = project_with_a_thread(&r, "shop").await;
    says(&r.hub, &other, "s1", "the otter sleeps").await;
    let id = other.id.to_string();
    let last = json!({ "thread": id, "final": true });
    let read = call(&r.hub, &r.worker, "threads.read", last).await.unwrap();
    assert_eq!(read, "the otter sleeps");
    let found = json!({ "query": "otter" });
    let found = call(&r.hub, &r.worker, "threads.search", found)
        .await
        .unwrap();
    assert!(found.to_string().contains("otter"));

    let before = r.hub.db().threads().await.unwrap().len();
    for (action, input) in [
        ("threads.send", json!({ "thread": id, "message": "hi" })),
        ("threads.stop", json!({ "thread": id })),
        ("threads.follow", json!({ "thread": id })),
        (
            "threads.change",
            json!({ "threads": [id], "settled": true }),
        ),
        (
            "threads.change",
            json!({ "threads": [r.worker.id], "project": "shop" }),
        ),
        ("files.list", json!({ "thread": id })),
        ("files.fetch", json!({ "thread": id, "path": "a" })),
        (
            "threads.start",
            json!({ "project": "shop", "prompt": "hi" }),
        ),
        (
            "threads.start",
            json!({ "project": "shop", "prompt": "hi", "workspace": "fresh" }),
        ),
        ("threads.start", json!({ "on": "shop-box", "prompt": "hi" })),
        ("projects.setup", json!({ "project": "shop" })),
        ("projects.save", json!({ "project": "shop", "rules": "x" })),
        ("machines.list", json!({})),
        ("machines.sleep", json!({ "machine": "shop-box" })),
        ("env.attach", json!({ "env": "X", "project": "shop" })),
        ("mcp.list", json!({})),
        ("mcp.save", json!({ "url": "https://example.com/mcp" })),
        ("mcp.give", json!({ "server": "desk", "project": "shop" })),
        ("mcp.remove", json!({ "server": "desk" })),
        ("threads.start", json!({ "prompt": "hi", "mcp": ["desk"] })),
        ("agents.update", json!({ "rules": "x" })),
        ("servers.list", json!({})),
        (
            "servers.rent",
            json!({ "name": "big", "cpus": 4, "memory_gb": 8, "hours": 1 }),
        ),
    ] {
        let refused = call(&r.hub, &r.worker, action, input.clone()).await;
        assert!(refused.is_err(), "{action} {input}: {refused:?}");
    }
    assert_eq!(r.hub.db().threads().await.unwrap().len(), before);
    assert_eq!(r.hub.follower(other.id).await, None);
    assert_eq!(row(&r.hub, r.worker.id).await.project, r.project.id);
    let shop = r.hub.db().project(shop.id).await.unwrap().unwrap();
    assert_eq!(shop.rules, "");
}

#[tokio::test]
async fn a_normal_thread_does_everything_in_its_own_project() {
    let r = rig().await;
    let sibling = call(
        &r.hub,
        &r.worker,
        "threads.start",
        json!({ "prompt": "take half" }),
    );
    let sibling = started(&sibling.await.unwrap());
    assert_eq!(row(&r.hub, sibling).await.project, r.project.id);
    assert_eq!(r.hub.follower(sibling).await, Some(r.worker.id));
    for (action, input) in [
        (
            "threads.send",
            json!({ "thread": sibling, "message": "and this" }),
        ),
        ("threads.follow", json!({ "thread": sibling })),
        (
            "threads.change",
            json!({ "threads": [sibling], "pinned": true }),
        ),
        (
            "threads.change",
            json!({ "threads": [sibling], "settled": true }),
        ),
        ("projects.setup", json!({})),
    ] {
        let done = call(&r.hub, &r.worker, action, input.clone()).await;
        assert!(done.is_ok(), "{action} {input}: {done:?}");
    }
    assert!(row(&r.hub, sibling).await.settled_at.is_some());
}

#[tokio::test]
async fn a_computer_outside_the_project_is_out_of_reach_of_its_threads() {
    let r = rig().await;
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let stray = thread(&r.hub, r.project.id, laptop.id, "on the laptop").await;
    for (action, input) in [
        (
            "threads.send",
            json!({ "thread": stray.id, "message": "hi" }),
        ),
        ("files.list", json!({ "thread": stray.id })),
        ("threads.start", json!({ "on": "laptop", "prompt": "hi" })),
    ] {
        let refused = call(&r.hub, &r.worker, action, input.clone()).await;
        assert!(refused.is_err(), "{action} {input}: {refused:?}");
    }
    let (lead, _) = manager(&r.hub, "lead").await;
    let sent = json!({ "thread": stray.id, "message": "hi" });
    call(&r.hub, &lead, "threads.send", sent).await.unwrap();
}

#[tokio::test]
async fn no_tool_makes_a_manager_or_ends_one() {
    let r = rig().await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let home = r.hub.db().project(lead.project).await.unwrap().unwrap();
    for (action, input) in [
        ("threads.start", json!({ "prompt": "hi" })),
        (
            "threads.start",
            json!({ "project": home.name, "prompt": "hi" }),
        ),
        (
            "threads.start",
            json!({ "project": home.name, "prompt": "hi", "workspace": "fresh" }),
        ),
        (
            "threads.start",
            json!({ "project": "site", "prompt": "hi", "on": "lead-box" }),
        ),
        (
            "threads.change",
            json!({ "threads": [r.worker.id], "project": home.name }),
        ),
        (
            "threads.change",
            json!({ "threads": [lead.id], "project": "site" }),
        ),
        (
            "projects.save",
            json!({ "project": "ops", "create": true, "provider": "modal", "trusted": true }),
        ),
    ] {
        let refused = call(&r.hub, &lead, action, input.clone()).await;
        assert!(refused.is_err(), "{action} {input}: {refused:?}");
    }
    let own = json!({ "prompt": "hi", "project": home.name });
    assert!(call(&r.hub, &r.worker, "threads.start", own).await.is_err());
    let planted = NewThread {
        started_by: Some(lead.id),
        ..NewThread::new(home.id, AgentKind::Claude)
    };
    assert!(r.hub.add_thread(planted, &[]).await.is_err());
    let new = json!({ "project": "ops", "create": true, "provider": "modal" });
    call(&r.hub, &lead, "projects.save", new).await.unwrap();
    let ops = r.hub.db().project_by_name("ops").await.unwrap().unwrap();
    assert!(!ops.trusted);

    let worker = call(
        &r.hub,
        &lead,
        "threads.start",
        json!({ "project": "site", "prompt": "help", "under_me": true }),
    );
    let worker = row(&r.hub, started(&worker.await.unwrap())).await;
    assert_eq!(
        (worker.nested, worker.started_by, worker.machine),
        (true, Some(lead.id), None)
    );
    assert_eq!(managers(&r.hub).await, [lead.id]);
    let tools = corra_hub::tools::defs_for(&r.hub, &r.project).await;
    let names: Vec<&str> = tools.iter().map(|t| t.action.as_str()).collect();
    for only_managers in [
        "projects.save",
        "machines.destroy",
        "env.list",
        "mcp.list",
        "agents.get",
    ] {
        assert!(!names.contains(&only_managers), "{names:?}");
    }
    assert!(!names.contains(&"access.request"));
}

#[tokio::test]
async fn a_manager_works_in_every_project_and_changes_its_own_settings() {
    let r = rig().await;
    let (_, other) = project_with_a_thread(&r, "shop").await;
    let (lead, mut runner) = manager(&r.hub, "lead").await;
    for project in ["site", "shop"] {
        let start = json!({ "project": project, "prompt": "go", "wake": "never" });
        let made = call(&r.hub, &lead, "threads.start", start).await.unwrap();
        let t = row(&r.hub, started(&made)).await;
        assert!(!r.hub.is_manager(&t).await.unwrap());
    }
    call(
        &r.hub,
        &lead,
        "threads.follow",
        json!({ "thread": other.id }),
    )
    .await
    .unwrap();
    says(&r.hub, &other, "s1", "the otter sleeps").await;
    let heard = told_at(&r.hub, lead.machine.unwrap(), &mut runner).await;
    assert!(heard.contains(&other.id.to_string()), "{heard}");
    assert!(
        !heard.contains("otter"),
        "another project's words reached a manager as a message: {heard}"
    );

    let projects = call(&r.hub, &lead, "projects.list", json!({}))
        .await
        .unwrap();
    let home = projects.as_array().unwrap().iter();
    let home = home.clone().find(|p| p["manager"] == true).unwrap();
    let script = json!({ "project": home["name"], "script": "make tools" });
    call(&r.hub, &lead, "projects.save", script).await.unwrap();
    let home = r.hub.db().project(lead.project).await.unwrap().unwrap();
    assert_eq!(home.script, "make tools");
    let rules = json!({ "project": home.name, "rules": "Keep it short." });
    let refused = call(&r.hub, &lead, "projects.save", rules).await;
    assert!(refused.is_err(), "{refused:?}");
}

#[tokio::test]
async fn no_normal_thread_lands_on_a_managers_machine_nor_a_manager_on_theirs() {
    let r = rig().await;
    turn_ends(&r.hub, r.worker.id, "t1").await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let box_of = lead.machine.unwrap();
    let on = |project: ProjectId, m: MachineId| NewThread {
        machine: Some(m),
        ..NewThread::new(project, AgentKind::Claude)
    };
    let words = || vec![InputPart::Text { text: "hi".into() }];
    let started = r.hub.create_thread(on(r.project.id, box_of), words()).await;
    assert!(started.is_err(), "a start landed there");
    let started = r
        .hub
        .create_thread(on(lead.project, r.cloud), words())
        .await;
    assert!(started.is_err(), "a manager landed on a project's machine");

    let pointed = |m: MachineId| ProjectChange {
        default_machine: Some(m),
        ..Default::default()
    };
    let moved = r.hub.change_project(r.project.id, pointed(box_of)).await;
    assert!(moved.is_err(), "a project took the machine as its own");
    let moved = r.hub.change_project(lead.project, pointed(r.cloud)).await;
    assert!(moved.is_err(), "a manager took a project's machine");

    for settled in [false, true] {
        r.hub
            .db()
            .modify_thread(r.worker.id, move |t| {
                t.machine = Some(box_of);
                t.settled_at = settled.then_some(1);
                true
            })
            .await
            .unwrap();
        let forked = r.hub.fork_thread(r.worker.id, None).await;
        assert!(forked.is_err(), "a fork landed there");
        let reopen = ThreadChange {
            settled: Some(false),
            ..Default::default()
        };
        let reopened = r.hub.change_thread(r.worker.id, reopen).await;
        assert!(reopened.is_err(), "a reopened thread landed there");
    }
    let (_, mut runner) = (r.hub.detach_runner(box_of), attach(&r.hub, box_of).await);
    user_says(&r.hub, r.worker.id, "wake up").await;
    crate::until(&r.hub, "the message to be refused", || async {
        row(&r.hub, r.worker.id).await.status == ThreadStatus::Error
    })
    .await;
    assert_eq!(quiet_at(&r.hub, box_of, &mut runner).await, [""; 0]);
}

#[tokio::test]
async fn a_thread_made_a_manager_closes_to_who_listened_and_opens_again_when_it_ends() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.worker.id, "t1").await;
    let (_, other) = project_with_a_thread(&r, "shop").await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let start = json!({ "threads": [{ "prompt": "a" }, { "prompt": "b" }] });
    let made = call(&r.hub, &r.worker, "threads.start", start)
        .await
        .unwrap();
    let (rising, rest) = (
        started(&made),
        made["threads"][1]["thread"].as_str().unwrap().to_string(),
    );
    let mut prompts = [told(&mut r).await, told(&mut r).await].map(|p| p.trim_end().ends_with('a'));
    prompts.sort();
    assert_eq!(prompts, [false, true]);
    for t in [rising, rest.parse().unwrap()] {
        r.hub
            .set_thread_status(t, ThreadStatus::Idle)
            .await
            .unwrap();
    }
    let nested = NewThread {
        started_by: Some(rising),
        nested: true,
        machine: Some(r.cloud),
        ..NewThread::new(r.project.id, AgentKind::Claude)
    };
    let nested = r.hub.add_thread(nested, &[]).await.unwrap();
    let rest: ThreadId = rest.parse().unwrap();
    let t = row(&r.hub, rest).await;
    says(&r.hub, &t, "b1", "my half is done").await;
    let t = row(&r.hub, rising).await;
    turn_starts(&r.hub, rising, "a1").await;
    assert!(
        app(
            &r.hub,
            json!({ "op": "make_manager", "thread": rising, "place": { "on": "new", "provider": "modal" } })
        )
        .await
        .is_err(),
        "a working thread moved"
    );
    turn_says(&r.hub, rising, "a1", SECRET).await;
    r.hub.set_follower(rising, Some(other.id)).await;
    r.hub
        .runner_status(rising, ThreadStatus::Idle)
        .await
        .unwrap();
    quiet(&mut r).await;

    let place = json!({ "on": "shared", "project": lead.project });
    let hub = r.hub.clone();
    let make = app(
        &hub,
        json!({ "op": "make_manager", "thread": rising, "place": place }),
    );
    let answers = async {
        while let Some(msg) = r.runner.recv().await {
            answer(&hub, r.cloud, &msg);
        }
        unreachable!("the runner left");
    };
    let made = tokio::select! {
        made = make => made.unwrap(),
        () = answers => unreachable!(),
    };
    assert_eq!(made["project"], json!(lead.project));
    let now = row(&r.hub, rising).await;
    assert!(r.hub.is_manager(&now).await.unwrap());
    assert_eq!((now.machine, now.nested), (None, false));
    assert_eq!(row(&r.hub, nested.id).await.project, r.project.id);
    assert_eq!(r.hub.follower(rising).await, None);
    assert_eq!(r.hub.waiter(rising).await, None);
    let kept = r.hub.db().events_after(rising, 0, 100).await.unwrap();
    assert!(format!("{kept:?}").contains(SECRET));
    says(&r.hub, &t, "a2", SECRET).await;
    let heard = quiet(&mut r).await.join("\n");
    assert!(!heard.contains("heron"), "{heard}");
    let read = json!({ "thread": rising });
    assert!(
        call(&r.hub, &r.worker, "threads.read", read.clone())
            .await
            .is_err()
    );

    app(
        &r.hub,
        json!({ "op": "end_manager", "thread": rising, "project": r.project.id }),
    )
    .await
    .unwrap();
    assert_eq!(managers(&r.hub).await, [lead.id]);
    call(&r.hub, &r.worker, "threads.read", read).await.unwrap();
}

#[tokio::test]
async fn a_managers_settings_go_with_the_last_manager_that_used_them() {
    let r = rig().await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let second = manager_at(
        &r.hub,
        "second",
        json!({ "on": "shared", "project": lead.project }),
    )
    .await;
    assert_eq!(second.project, lead.project);
    for wrong in [
        json!({ "on": "shared", "project": r.project.id }),
        json!({ "on": "computer", "machine": r.cloud }),
    ] {
        let made = app(&r.hub, json!({ "op": "create_manager", "place": wrong, "agent": "claude", "settings": {}, "input": [] })).await;
        assert!(made.is_err(), "{made:?}");
    }
    for wrong in [
        json!({ "op": "delete_project", "project": lead.project }),
        json!({ "op": "move_thread", "thread": lead.id, "project": r.project.id }),
        json!({ "op": "move_thread", "thread": r.worker.id, "project": lead.project }),
        json!({ "op": "create_thread", "project": lead.project, "agent": "claude", "settings": {}, "input": [] }),
        json!({ "op": "end_manager", "thread": lead.id, "project": lead.project }),
        json!({ "op": "end_manager", "thread": r.worker.id, "project": r.project.id }),
    ] {
        assert!(app(&r.hub, wrong.clone()).await.is_err(), "{wrong}");
    }
    app(
        &r.hub,
        json!({ "op": "end_manager", "thread": second.id, "project": r.project.id }),
    )
    .await
    .unwrap();
    assert!(r.hub.db().project(lead.project).await.unwrap().is_some());
    let trash = ThreadChange {
        hidden: Some(true),
        ..Default::default()
    };
    r.hub.change_thread(lead.id, trash).await.unwrap();
    r.hub.delete_thread(lead.id).await.unwrap();
    assert!(r.hub.db().project(lead.project).await.unwrap().is_none());
    assert!(r.hub.homes().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_idle_manager_never_settles_by_itself() {
    let r = rig().await;
    turn_ends(&r.hub, r.worker.id, "t1").await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let later = now_ms() + 30 * 86_400_000;
    r.hub.auto_settle(later).await.unwrap();
    assert!(row(&r.hub, r.worker.id).await.settled_at.is_some());
    assert!(row(&r.hub, lead.id).await.settled_at.is_none());
}

#[tokio::test]
async fn two_agents_that_keep_waking_each_other_stop_until_the_user_writes() {
    let r = rig().await;
    let (lead, _) = manager(&r.hub, "lead").await;
    let (_, other) = project_with_a_thread(&r, "shop").await;
    let (hub, worker) = (r.hub.clone(), r.worker.clone());
    let send = async |from: &Thread, to: &Thread| {
        let thanks = json!({ "thread": to.id, "message": "thanks!", "queue": true });
        call(&hub, from, "threads.send", thanks).await
    };
    for _ in 0..50 {
        send(&worker, &lead).await.unwrap();
        send(&lead, &worker).await.unwrap();
    }
    assert!(send(&worker, &lead).await.is_err());
    assert!(send(&lead, &worker).await.is_err());
    send(&lead, &other).await.unwrap();
    user_says(&r.hub, other.id, "hello").await;
    assert!(send(&lead, &worker).await.is_err());
    user_says(&r.hub, lead.id, "go on").await;
    send(&lead, &worker).await.unwrap();
    send(&worker, &lead).await.unwrap();
}

async fn rules_given(
    hub: &HubRef,
    t: &Thread,
    runner: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> String {
    user_says(hub, t.id, "go on").await;
    loop {
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), runner.recv())
            .await
            .expect("the message never reached the machine")
            .unwrap();
        answer(hub, t.machine.unwrap(), &msg);
        if let HubMsg::Prompt { spec, delivery, .. } = msg {
            assert_eq!(spec.thread, t.id);
            hub.took(&delivery).await;
            return spec.rules;
        }
    }
}

#[tokio::test]
async fn managers_on_one_machine_each_have_their_own_name_and_rules_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let hub = serve(dir.path()).await;
    let laptop = machine(&hub, "laptop", EXISTING_PROVIDER, None).await.id;
    let mut made = vec![];
    for (name, rules) in [("Personal", "Ask about money."), ("Public", "Be polite.")] {
        let t = app(
            &hub,
            json!({
                "op": "create_manager", "place": { "on": "computer", "machine": laptop },
                "name": name, "rules": rules, "agent": "claude", "settings": {}, "input": []
            }),
        );
        let t: Thread = serde_json::from_value(t.await.unwrap()).unwrap();
        assert_eq!((t.title.as_str(), t.rules.as_deref()), (name, Some(rules)));
        made.push(t);
    }
    let [personal, public] = &made[..] else {
        panic!("{made:?}");
    };
    assert_eq!(personal.project, public.project);
    let mut runner = attach(&hub, laptop).await;
    assert_eq!(
        rules_given(&hub, personal, &mut runner).await,
        "Ask about money."
    );
    assert_eq!(rules_given(&hub, public, &mut runner).await, "Be polite.");
    let change = json!({ "threads": [public.id], "rules": "Be brief." });
    call(&hub, personal, "threads.change", change)
        .await
        .unwrap();
    hub.begin_shutdown();

    let hub = serve(dir.path()).await;
    let mut runner = attach(&hub, laptop).await;
    assert_eq!(rules_given(&hub, public, &mut runner).await, "Be brief.");
    assert_eq!(
        rules_given(&hub, personal, &mut runner).await,
        "Ask about money."
    );
    assert_eq!(row(&hub, personal.id).await.title, "Personal");
}

#[tokio::test]
async fn rules_stay_with_a_manager_that_moves_and_go_when_it_stops_being_one() {
    let r = rig().await;
    let new = NewThread {
        title: Some("keeps the books".into()),
        machine: Some(r.cloud),
        ..NewThread::new(r.project.id, AgentKind::Claude)
    };
    let id = r.hub.add_thread(new, &[]).await.unwrap().id;
    r.hub
        .set_thread_status(id, ThreadStatus::Idle)
        .await
        .unwrap();
    let (shop, other) = project_with_a_thread(&r, "shop").await;
    let make = |place: Value| json!({ "op": "make_manager", "thread": id, "place": place });
    let mut with_rules = make(json!({ "on": "new", "provider": "modal" }));
    with_rules["rules"] = json!("Ask before you spend.");
    app(&r.hub, with_rules).await.unwrap();
    app(&r.hub, make(json!({ "on": "new", "provider": "modal" })))
        .await
        .unwrap();
    let moved = row(&r.hub, id).await;
    assert_eq!(
        (moved.title.as_str(), moved.rules.as_deref()),
        ("keeps the books", Some("Ask before you spend."))
    );
    assert_eq!(r.hub.homes().await.unwrap().len(), 1);

    let end = json!({ "op": "end_manager", "thread": id, "project": shop.id });
    app(&r.hub, end).await.unwrap();
    assert_eq!(row(&r.hub, id).await.rules, None);
    let rules = json!({ "op": "set_manager_rules", "thread": id, "rules": "x" });
    assert!(app(&r.hub, rules).await.is_err());
    let rules = json!({ "threads": [other.id], "rules": "x" });
    assert!(call(&r.hub, &other, "threads.change", rules).await.is_err());
}
