use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use corra_hub::hub::{EphemeralMachine, Hub, NewProject};
use corra_hub::providers::{CreateRequest, Description, Provider};
use corra_proto::app::AppCall;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use tokio::sync::mpsc;

#[derive(Default)]
struct FakeCloud {
    created: Mutex<Vec<MachineId>>,
    woken: Mutex<Vec<MachineId>>,
    destroyed: Mutex<Vec<String>>,
    forgotten: Mutex<Vec<String>>,
    hub: Mutex<Option<Arc<Hub>>>,
    prompted: Arc<Mutex<Vec<(MachineId, ThreadId)>>>,
    prompt: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Provider for FakeCloud {
    fn name(&self) -> &'static str {
        "fakecloud"
    }

    fn describe(&self) -> Description {
        Description {
            label: "FakeCloud",
            about: "test provider",
            keys_url: None,
            credentials: &[],
            kinds: vec![],
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        true
    }

    fn sleeps(&self) -> bool {
        true
    }

    async fn create(&self, hub: &Hub, req: CreateRequest) -> anyhow::Result<String> {
        self.created.lock().unwrap().push(req.machine);
        let id = req.machine;
        let hub_arc = self.hub.lock().unwrap().clone().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        hub.attach_runner(id, tx, Default::default()).await;
        let _ = hub.db().move_machine(id, MachineStatus::Connected).await;
        let (prompted, prompt) = (self.prompted.clone(), self.prompt.clone());
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if let HubMsg::Request { id: req_id, .. } = msg {
                    hub_arc.resolve_pending(
                        id,
                        req_id,
                        Ok(serde_json::json!({ "ok": true, "log": "" })),
                    );
                } else if let HubMsg::Prompt { spec, .. } = msg {
                    prompted.lock().unwrap().push((id, spec.thread));
                    prompt.notify_one();
                }
            }
        });
        Ok(format!("ref-{id}"))
    }

    async fn wake(
        &self,
        hub: &Hub,
        _sleep_ref: &str,
        req: CreateRequest,
    ) -> anyhow::Result<String> {
        self.woken.lock().unwrap().push(req.machine);
        self.create(hub, req).await
    }

    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> anyhow::Result<()> {
        self.destroyed
            .lock()
            .unwrap()
            .push(provider_ref.to_string());
        Ok(())
    }

    async fn forget(&self, _hub: &Hub, sleep_ref: &str) -> anyhow::Result<()> {
        self.forgotten.lock().unwrap().push(sleep_ref.to_string());
        Ok(())
    }
}

async fn owner(hub: &Hub, project: ProjectId, machine: MachineId) -> ThreadId {
    let t = Thread {
        id: new_id(),
        project,
        title: "owner".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t.id
}

#[tokio::test]
async fn fresh_machine_threads_stay_isolated_enforce_caps_wake_and_retire() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake.clone());

    let p = hub
        .create_project(NewProject {
            name: "cloudproj".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let t1 = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(2) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text { text: "one".into() }],
        )
        .await
        .unwrap();
    let m1 = t1.machine.expect("ephemeral machine reserved");
    assert!(hub.is_ephemeral(m1).await);

    let (f, h) = (&fake, &hub);
    crate::until(&hub, "m1 booting", move || async move {
        f.created.lock().unwrap().contains(&m1) && h.runner_connected(m1)
    })
    .await;

    let primary = hub.providers().start_for_project(&hub, &p).await.unwrap();
    assert_ne!(primary, m1);
    assert!(!hub.is_ephemeral(primary).await);

    let t2 = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text { text: "two".into() }],
        )
        .await
        .unwrap();
    let t3 = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text {
                text: "three".into(),
            }],
        )
        .await
        .unwrap();
    let m2 = t2.machine.unwrap();
    let m3 = t3.machine.unwrap();
    assert_ne!(m1, m2);
    assert_ne!(m2, m3);

    let over_cap = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text {
                text: "four".into(),
            }],
        )
        .await
        .unwrap_err();
    assert!(over_cap.to_string().contains("limit"));

    hub.detach_runner(m1);
    hub.db()
        .set_machine_sleep_ref(m1, Some("snap-m1"))
        .await
        .unwrap();
    hub.db()
        .move_machine(m1, MachineStatus::Asleep)
        .await
        .unwrap();
    let woken_id = hub
        .providers()
        .ensure_ephemeral(&hub, &p, m1)
        .await
        .unwrap();
    assert_eq!(woken_id, m1);
    assert!(fake.woken.lock().unwrap().contains(&m1));

    corra_hub::calls::exec_call(
        &hub,
        AppCall::UpdateThread {
            thread: t1.id,
            title: None,
            pinned: None,
            settled: Some(true),
            hidden: None,
            settings: None,
        },
    )
    .await
    .unwrap();
    let h = &hub;
    crate::until(&hub, "m1 retiring on settle", move || async move {
        h.db().machine(m1).await.unwrap().unwrap().status == MachineStatus::Destroyed
    })
    .await;
    assert!(
        fake.forgotten
            .lock()
            .unwrap()
            .contains(&"snap-m1".to_string())
    );
    assert!(!hub.is_ephemeral(m1).await);

    hub.set_ephemeral(
        m2,
        &EphemeralMachine {
            thread: t2.id,
            expires_at: now_ms() - 1000,
        },
    )
    .await
    .unwrap();
    let h = &hub;
    crate::until(&hub, "m2 and m3 starting", move || async move {
        !h.providers().is_starting(m2) && !h.providers().is_starting(m3)
    })
    .await;
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m2).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_ne!(
        hub.db().machine(m3).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
}

#[tokio::test]
async fn a_removed_machine_keeps_no_token_sleep_or_temporary_state() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake.clone());
    let p = hub
        .create_project(NewProject {
            name: "cloudproj".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let token = corra_hub::hub::new_token("cm");
    let cloud = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "cloud".into(),
            provider: "fakecloud".into(),
            project: Some(p.id),
            size: "2x4".into(),
            token_hash: corra_hub::hub::hash_token(&token),
            provider_ref: Some("ref-cloud".into()),
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(cloud.id, Some("sleep-cloud"))
        .await
        .unwrap();
    hub.db()
        .set_machine_awake(cloud.id, Some(now_ms()))
        .await
        .unwrap();
    hub.set_ephemeral(
        cloud.id,
        &EphemeralMachine {
            thread: owner(&hub, p.id, cloud.id).await,
            expires_at: now_ms() + 3_600_000,
        },
    )
    .await
    .unwrap();

    corra_hub::lifecycle::delete_machine(&hub, cloud.id)
        .await
        .unwrap();
    assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-cloud"]);
    assert_eq!(*fake.forgotten.lock().unwrap(), ["sleep-cloud"]);
    let m = hub.db().machine(cloud.id).await.unwrap().unwrap();
    assert_eq!(m.status, MachineStatus::Destroyed);
    assert!(!m.ephemeral && hub.ephemeral_info(cloud.id).await.is_none());
    assert_eq!(hub.db().machine_sleep_ref(cloud.id).await.unwrap(), None);
    assert_eq!(hub.db().machine_since(cloud.id).await.unwrap().awake, None);
    assert_eq!(hub.db().machine_provider_ref(cloud.id).await.unwrap(), None);
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    let again = corra_hub::lifecycle::delete_machine(&hub, cloud.id).await;
    assert!(again.is_err(), "deleted a removed machine again");
    assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-cloud"]);

    let token = corra_hub::hub::new_token("cm");
    let laptop = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            token_hash: corra_hub::hub::hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    let removed = hub.subscribe_removed();
    corra_hub::lifecycle::remove_paired(&hub, laptop.id)
        .await
        .unwrap();
    assert!(removed.has_changed().unwrap());
    assert_eq!(
        hub.db().machine(laptop.id).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    assert!(
        corra_hub::lifecycle::remove_paired(&hub, laptop.id)
            .await
            .is_err()
    );
    assert_eq!(fake.destroyed.lock().unwrap().len(), 1);
}

struct Gone {
    _dir: tempfile::TempDir,
    hub: Arc<Hub>,
    project: Project,
    primary: MachineId,
    rx: mpsc::UnboundedReceiver<HubMsg>,
}

async fn gone_setup() -> Gone {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake);
    let project = hub
        .create_project(NewProject {
            name: "cloudproj".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let primary = cloud_machine(&hub, project.id, "primary", MachineStatus::Connected).await;
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(primary, tx, Default::default()).await;
    hub.mark_prepared(primary, project.id);
    Gone {
        _dir: dir,
        hub,
        project,
        primary,
        rx,
    }
}

async fn cloud_machine(
    hub: &Hub,
    project: ProjectId,
    name: &str,
    status: MachineStatus,
) -> MachineId {
    hub.db()
        .insert_machine(corra_hub::db::NewMachine {
            name: name.into(),
            provider: "fakecloud".into(),
            project: Some(project),
            size: "4x8".into(),
            token_hash: format!("h-{name}"),
            provider_ref: Some(format!("ref-{name}")),
            status,
            kind: None,
        })
        .await
        .unwrap()
        .id
}

async fn on_fresh(g: &Gone, status: MachineStatus, expires_at: i64) -> (ThreadId, MachineId) {
    let fresh = cloud_machine(&g.hub, g.project.id, &new_id().to_string(), status).await;
    let t = owner(&g.hub, g.project.id, fresh).await;
    g.hub
        .db()
        .modify_thread(t, |t| {
            t.session_id = Some(format!("s-{}", t.id));
            t.cwd = "~/elsewhere".into();
            true
        })
        .await
        .unwrap();
    g.hub
        .set_ephemeral(
            fresh,
            &EphemeralMachine {
                thread: t,
                expires_at,
            },
        )
        .await
        .unwrap();
    (t, fresh)
}

#[tokio::test]
async fn a_thread_whose_fresh_machine_is_gone_continues_on_its_projects_machine() {
    let mut g = gone_setup().await;
    let hour = 3_600_000;
    let expired = on_fresh(&g, MachineStatus::Asleep, now_ms() - hour).await;
    let failed = on_fresh(&g, MachineStatus::Failed, now_ms() + hour).await;
    let deleted = on_fresh(&g, MachineStatus::Connected, now_ms() + hour).await;
    corra_hub::lifecycle::retire(&g.hub, deleted.1, None)
        .await
        .unwrap();
    for (t, _) in [expired, failed, deleted] {
        g.hub
            .send(
                t,
                vec![InputPart::Text {
                    text: "go on".into(),
                }],
                None,
                false,
            )
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(2), g.rx.recv())
            .await
            .expect("nothing reached the project's machine")
            .unwrap();
        let HubMsg::Prompt { spec, .. } = msg else {
            panic!("expected a prompt, got {msg:?}");
        };
        let cwd = Hub::project_cwd(&g.project);
        assert_eq!(
            (spec.thread, spec.resume_session, spec.cwd),
            (t, Some(format!("s-{t}")), cwd.clone())
        );
        let now = g.hub.db().thread(t).await.unwrap().unwrap();
        assert_eq!((now.machine, now.cwd), (Some(g.primary), cwd));
    }
}

#[tokio::test]
async fn a_thread_whose_fresh_machine_is_gone_keeps_apart_from_manager_threads() {
    let g = gone_setup().await;
    let ops = g
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("fakecloud".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    owner(&g.hub, ops.id, g.primary).await;
    let (t, fresh) = on_fresh(&g, MachineStatus::Failed, now_ms() + 3_600_000).await;
    let mut apps = g.hub.subscribe();
    g.hub
        .send(
            t,
            vec![InputPart::Text {
                text: "go on".into(),
            }],
            None,
            false,
        )
        .await
        .unwrap();
    let said = loop {
        let out = tokio::time::timeout(Duration::from_secs(3), apps.recv())
            .await
            .expect("the send never ended")
            .unwrap();
        if let corra_hub::hub::Outbound::Thread(_, app::HubToApp::Events { events, .. }) = &*out
            && let Some(text) = events.iter().find_map(|e| {
                if let Event::Notice { text, .. } = &e.event {
                    Some(text.clone())
                } else {
                    None
                }
            })
        {
            break text;
        }
    };
    assert!(said.contains("manager threads"), "{said}");
    assert_eq!(
        g.hub.db().thread(t).await.unwrap().unwrap().machine,
        Some(fresh)
    );
}

struct Reach {
    _dir: tempfile::TempDir,
    hub: Arc<Hub>,
    fake: Arc<FakeCloud>,
    caller: ThreadId,
    caller_machine: MachineId,
    home: Project,
    laptop_rx: mpsc::UnboundedReceiver<HubMsg>,
}

async fn reach_setup() -> Reach {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake.clone());
    let alpha = hub
        .create_project(NewProject {
            name: "alpha".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let caller_machine = cloud_machine(&hub, alpha.id, "alpha-box", MachineStatus::Connected).await;
    let caller = owner(&hub, alpha.id, caller_machine).await;
    let laptop = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            status: MachineStatus::Connected,
            project: None,
            size: String::new(),
            token_hash: "laptop-hash".into(),
            provider_ref: None,
        })
        .await
        .unwrap();
    let (tx, laptop_rx) = mpsc::unbounded_channel();
    hub.attach_runner(laptop.id, tx, Default::default()).await;
    let home = hub.computer_project(laptop.id).await.unwrap();
    hub.mark_prepared(laptop.id, home.id);
    Reach {
        _dir: dir,
        hub,
        fake,
        caller,
        caller_machine,
        home,
        laptop_rx,
    }
}

#[tokio::test]
async fn a_named_machine_is_woken_or_refused_never_swapped_for_the_projects_computer() {
    let mut r = reach_setup().await;
    let alpha = r.hub.db().project_by_name("alpha").await.unwrap().unwrap();
    let sleepy = cloud_machine(&r.hub, alpha.id, "sleepy", MachineStatus::Asleep).await;
    let dead = cloud_machine(&r.hub, alpha.id, "dead", MachineStatus::Failed).await;
    let refused = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        r.caller,
        "t1",
        "threads.start",
        serde_json::json!({ "on": "dead", "prompt": "hi", "wake": "never" }),
    )
    .await
    .unwrap_err();
    assert!(refused.to_string().contains("dead is gone"), "{refused}");
    assert!(
        r.hub
            .db()
            .threads()
            .await
            .unwrap()
            .iter()
            .all(|t| t.machine != Some(dead))
    );

    let started = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        r.caller,
        "t1",
        "threads.start",
        serde_json::json!({ "project": r.home.name, "on": "sleepy", "prompt": "hi", "wake": "never" }),
    )
    .await
    .unwrap();
    let child: ThreadId = started["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let prompt = r.fake.prompt.clone();
    let landed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                msg = r.laptop_rx.recv() => {
                    if let Some(HubMsg::Prompt { spec, .. }) = msg {
                        break ("laptop", spec.thread);
                    }
                }
                _ = prompt.notified() => {
                    if let Some(&(m, t)) = r.fake.prompted.lock().unwrap().last() {
                        assert_eq!(m, sleepy);
                        break ("sleepy", t);
                    }
                }
            }
        }
    })
    .await
    .expect("the prompt went nowhere");
    assert_eq!(landed, ("sleepy", child));
    assert!(r.fake.created.lock().unwrap().contains(&sleepy));
    assert_eq!(
        r.hub.db().thread(child).await.unwrap().unwrap().machine,
        Some(sleepy)
    );
}

#[tokio::test]
async fn work_for_a_thread_on_a_dead_fresh_machine_is_checked_where_it_will_run() {
    let r = reach_setup().await;
    let beta = r
        .hub
        .create_project(NewProject {
            name: "beta".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let ops = r
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("fakecloud".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let beta_box = cloud_machine(&r.hub, beta.id, "beta-box", MachineStatus::Connected).await;
    owner(&r.hub, ops.id, beta_box).await;
    assert!(r.hub.holds_github(beta_box).await.unwrap());
    let hour = 3_600_000;
    let mut on_fresh = vec![];
    for (name, expires_at) in [("expired", now_ms() - hour), ("live", now_ms() + hour)] {
        let fresh = cloud_machine(&r.hub, beta.id, name, MachineStatus::Asleep).await;
        let t = owner(&r.hub, beta.id, fresh).await;
        r.hub
            .set_ephemeral(
                fresh,
                &EphemeralMachine {
                    thread: t,
                    expires_at,
                },
            )
            .await
            .unwrap();
        on_fresh.push(t);
    }
    let send = |t: ThreadId| {
        corra_hub::tools::call(
            &r.hub,
            r.caller_machine,
            r.caller,
            "t1",
            "threads.send",
            serde_json::json!({ "thread": t.to_string(), "message": "go on" }),
        )
    };
    let refused = send(on_fresh[0]).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("holding the hub's GitHub sign-in"),
        "{refused}"
    );
    send(on_fresh[1]).await.unwrap();
}

#[tokio::test]
async fn a_message_checked_for_a_fresh_machine_that_expires_before_it_goes_is_refused() {
    let mut r = reach_setup().await;
    let alpha = r.hub.db().project_by_name("alpha").await.unwrap().unwrap();
    let fleeting = cloud_machine(&r.hub, alpha.id, "fleeting", MachineStatus::Asleep).await;
    let target = owner(&r.hub, r.home.id, fleeting).await;
    let expires = |expires_at: i64| {
        let hub = r.hub.clone();
        async move {
            hub.set_ephemeral(
                fleeting,
                &EphemeralMachine {
                    thread: target,
                    expires_at,
                },
            )
            .await
        }
    };
    expires(now_ms() + 3_600_000).await.unwrap();
    let turn = |event: Event| r.hub.append(target, None, now_ms(), event);
    turn(Event::TurnStarted {
        turn: "t1".into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    })
    .await
    .unwrap();
    corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        r.caller,
        "t1",
        "threads.send",
        serde_json::json!({ "thread": target.to_string(), "message": "go on", "queue": true }),
    )
    .await
    .unwrap();
    assert_eq!(r.hub.queued(target).await.len(), 1);

    expires(now_ms() - 1).await.unwrap();
    let mut apps = r.hub.subscribe();
    turn(Event::TurnCompleted {
        turn: "t1".into(),
        outcome: TurnOutcome::Completed,
        error: None,
        usage: None,
        anchor: None,
        resets_at: None,
        summary: None,
    })
    .await
    .unwrap();
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                msg = r.laptop_rx.recv() => {
                    if let Some(HubMsg::Prompt { spec, .. }) = msg {
                        panic!("the message went to the laptop for {}", spec.thread);
                    }
                }
                out = apps.recv() => {
                    if let Ok(out) = out
                        && let corra_hub::hub::Outbound::Thread(t, app::HubToApp::Events { events, .. }) = &*out
                        && *t == target
                        && let Some(text) = events.iter().find_map(|e| {
                            if let Event::Notice { text, .. } = &e.event {
                                Some(text.clone())
                            } else {
                                None
                            }
                        })
                    {
                        break text;
                    }
                }
            }
        }
    })
    .await
    .expect("the queued message neither went nor was refused");
    assert!(refused.contains("would now run on laptop"), "{refused}");
    assert_eq!(
        r.hub.db().thread(target).await.unwrap().unwrap().machine,
        Some(fleeting)
    );
}

#[tokio::test]
async fn a_batch_of_fresh_threads_that_wont_all_fit_starts_none_of_them() {
    let r = reach_setup().await;
    let before_threads = r.hub.db().threads().await.unwrap().len();
    let before_machines = r.hub.db().machines().await.unwrap().len();
    let refused = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        r.caller,
        "t1",
        "threads.start",
        serde_json::json!({
            "workspace": "fresh",
            "wake": "never",
            "threads": [
                { "prompt": "one" },
                { "prompt": "two" },
                { "prompt": "three" },
                { "prompt": "four" }
            ]
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("limit 3"), "{refused}");
    assert!(refused.contains("limit 6"), "{refused}");
    assert!(
        refused.contains("has 0 temporary machines in use"),
        "{refused}"
    );
    assert!(refused.contains("Corra has 0 in all"), "{refused}");
    assert_eq!(r.hub.db().threads().await.unwrap().len(), before_threads);
    assert_eq!(r.hub.db().machines().await.unwrap().len(), before_machines);

    let started = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        r.caller,
        "t1",
        "threads.start",
        serde_json::json!({
            "workspace": "fresh",
            "wake": "never",
            "threads": [{ "prompt": "one" }, { "prompt": "two" }]
        }),
    )
    .await
    .unwrap();
    let made = started["threads"].as_array().unwrap();
    assert_eq!(made.len(), 2, "{started}");
    assert!(made.iter().all(|t| t.get("error").is_none()), "{started}");
    assert_eq!(
        r.hub.db().threads().await.unwrap().len(),
        before_threads + 2
    );
}

async fn fresh_thread(hub: &Arc<Hub>, project: ProjectId, prompt: &str) -> anyhow::Result<Thread> {
    hub.add_thread(
        corra_hub::hub::NewThread {
            fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
            ..corra_hub::hub::NewThread::new(project, AgentKind::Claude)
        },
        &[InputPart::Text {
            text: prompt.into(),
        }],
    )
    .await
}

#[tokio::test]
async fn a_batch_over_the_total_that_fits_its_project_starts_none_of_them() {
    let r = reach_setup().await;
    let beta = r
        .hub
        .create_project(NewProject {
            name: "beta".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesTotal(1))
        .await
        .unwrap();
    fresh_thread(&r.hub, beta.id, "in beta").await.unwrap();
    let before_threads = r.hub.db().threads().await.unwrap().len();
    let refused = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        r.caller,
        "t1",
        "threads.start",
        serde_json::json!({
            "workspace": "fresh",
            "wake": "never",
            "threads": [{ "prompt": "one" }, { "prompt": "two" }]
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("has 0 temporary machines in use (limit 3)"),
        "{refused}"
    );
    assert!(
        refused.contains("Corra has 1 in all (limit 1)"),
        "{refused}"
    );
    assert_eq!(r.hub.db().threads().await.unwrap().len(), before_threads);
}

#[tokio::test]
async fn a_changed_temporary_machine_limit_applies_at_once_and_bounds_are_validated() {
    let r = reach_setup().await;
    let alpha = r.hub.db().project_by_name("alpha").await.unwrap().unwrap();
    assert_eq!(r.hub.settings().temporary_machines_per_project, 3);
    assert_eq!(r.hub.settings().temporary_machines_total, 6);
    for n in 0..3 {
        fresh_thread(&r.hub, alpha.id, &format!("fresh {n}"))
            .await
            .unwrap();
    }
    let refused = fresh_thread(&r.hub, alpha.id, "one too many")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("has 3 temporary machines in use (limit 3)"),
        "{refused}"
    );
    assert!(
        refused.contains("Corra has 3 in all (limit 6)"),
        "{refused}"
    );

    for (change, why) in [
        (
            corra_proto::app::SettingChange::TemporaryMachinesPerProject(0),
            "temporary machines per project is from 1 to 100",
        ),
        (
            corra_proto::app::SettingChange::TemporaryMachinesPerProject(101),
            "temporary machines per project is from 1 to 100",
        ),
        (
            corra_proto::app::SettingChange::TemporaryMachinesTotal(0),
            "temporary machines in all is from 1 to 1000",
        ),
        (
            corra_proto::app::SettingChange::TemporaryMachinesTotal(1001),
            "temporary machines in all is from 1 to 1000",
        ),
    ] {
        let refused = r.hub.change_setting(change).await.unwrap_err().to_string();
        assert!(refused.contains(why), "{refused}");
        assert_eq!(r.hub.settings().temporary_machines_per_project, 3);
        assert_eq!(r.hub.settings().temporary_machines_total, 6);
    }

    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesPerProject(4))
        .await
        .unwrap();
    assert_eq!(r.hub.settings().temporary_machines_per_project, 4);
    fresh_thread(&r.hub, alpha.id, "the fourth").await.unwrap();

    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesPerProject(3))
        .await
        .unwrap();
    let refused = fresh_thread(&r.hub, alpha.id, "over again")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("has 4 temporary machines in use (limit 3)"),
        "{refused}"
    );

    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesPerProject(10))
        .await
        .unwrap();
    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesTotal(4))
        .await
        .unwrap();
    let refused = fresh_thread(&r.hub, alpha.id, "over the total")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("Corra has 4 in all (limit 4)"),
        "{refused}"
    );

    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesTotal(6))
        .await
        .unwrap();
    fresh_thread(&r.hub, alpha.id, "fits again").await.unwrap();

    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesPerProject(100))
        .await
        .unwrap();
    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesTotal(
            1000,
        ))
        .await
        .unwrap();
    assert_eq!(r.hub.settings().temporary_machines_per_project, 100);
    assert_eq!(r.hub.settings().temporary_machines_total, 1000);
}

async fn refused_fresh(hub: &Arc<Hub>, project: ProjectId, prompt: &str) -> String {
    fresh_thread(hub, project, prompt)
        .await
        .unwrap_err()
        .to_string()
}

fn assert_one_in_project(refused: &str) {
    assert!(
        refused.contains("has 1 temporary machines in use (limit 1)"),
        "{refused}"
    );
}

async fn move_ok(hub: &Arc<Hub>, machine: MachineId, to: MachineStatus) {
    assert!(hub.db().move_machine(machine, to).await.unwrap());
}

async fn ephemeral_in(
    hub: &Arc<Hub>,
    project: ProjectId,
    name: &str,
    status: MachineStatus,
) -> MachineId {
    let machine = cloud_machine(hub, project, name, status).await;
    let thread = owner(hub, project, machine).await;
    hub.set_ephemeral(
        machine,
        &EphemeralMachine {
            thread,
            expires_at: now_ms() + 3_600_000,
        },
    )
    .await
    .unwrap();
    machine
}

#[tokio::test]
async fn what_counts_toward_the_temporary_machine_limits_stays_as_it_was() {
    let r = reach_setup().await;
    let alpha = r.hub.db().project_by_name("alpha").await.unwrap().unwrap();
    let beta = r
        .hub
        .create_project(NewProject {
            name: "beta".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesPerProject(1))
        .await
        .unwrap();
    r.hub
        .change_setting(corra_proto::app::SettingChange::TemporaryMachinesTotal(10))
        .await
        .unwrap();

    ephemeral_in(&r.hub, alpha.id, "failed-counted", MachineStatus::Failed).await;
    let made = fresh_thread(&r.hub, alpha.id, "failed does not count")
        .await
        .unwrap();
    let made_machine = made.machine.unwrap();
    let refused = refused_fresh(&r.hub, alpha.id, "creating counts").await;
    assert_one_in_project(&refused);
    assert!(
        refused.contains("Corra has 1 in all (limit 10)"),
        "{refused}"
    );

    move_ok(&r.hub, made_machine, MachineStatus::Connected).await;
    assert_one_in_project(&refused_fresh(&r.hub, alpha.id, "connected counts").await);

    move_ok(&r.hub, made_machine, MachineStatus::Asleep).await;
    assert_one_in_project(&refused_fresh(&r.hub, alpha.id, "asleep counts").await);

    fresh_thread(&r.hub, beta.id, "at home in beta")
        .await
        .unwrap();

    move_ok(&r.hub, made_machine, MachineStatus::Destroying).await;
    let again = fresh_thread(&r.hub, alpha.id, "destroying does not count")
        .await
        .unwrap();
    let again_machine = again.machine.unwrap();
    move_ok(&r.hub, again_machine, MachineStatus::Destroying).await;
    move_ok(&r.hub, again_machine, MachineStatus::Destroyed).await;
    fresh_thread(&r.hub, alpha.id, "destroyed does not count")
        .await
        .unwrap();
}

#[tokio::test]
async fn a_manager_sees_the_temporary_machine_limits_and_counts_before_starting() {
    let r = reach_setup().await;
    let alpha = r.hub.db().project_by_name("alpha").await.unwrap().unwrap();
    let beta = r
        .hub
        .create_project(NewProject {
            name: "beta".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let ops = r
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("fakecloud".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let manager = owner(&r.hub, ops.id, r.caller_machine).await;
    fresh_thread(&r.hub, alpha.id, "in alpha").await.unwrap();
    fresh_thread(&r.hub, beta.id, "in beta").await.unwrap();

    let listed = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        manager,
        "t1",
        "machines.list",
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(listed["temporary_machines"]["in_use_total"], 2, "{listed}");
    assert_eq!(listed["temporary_machines"]["limit_total"], 6, "{listed}");
    assert_eq!(
        listed["temporary_machines"]["limit_per_project"], 3,
        "{listed}"
    );
    assert_eq!(
        listed["temporary_machines"]["in_use_by_project"]["alpha"], 1,
        "{listed}"
    );
    assert_eq!(
        listed["temporary_machines"]["in_use_by_project"]["beta"], 1,
        "{listed}"
    );
    let machines = listed["machines"].as_array().unwrap();
    assert_eq!(
        machines.iter().filter(|m| m["fresh"] == true).count(),
        2,
        "{listed}"
    );

    let projects = corra_hub::tools::call(
        &r.hub,
        r.caller_machine,
        manager,
        "t1",
        "projects.list",
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let rows = projects.as_array().unwrap();
    let alpha_row = rows.iter().find(|p| p["name"] == "alpha").unwrap();
    assert_eq!(alpha_row["temporary_machines_in_use"], 1, "{alpha_row}");
    assert_eq!(
        alpha_row["temporary_machines_limit_per_project"], 3,
        "{alpha_row}"
    );
    assert_eq!(
        alpha_row["temporary_machines_in_use_total"], 2,
        "{alpha_row}"
    );
    assert_eq!(
        alpha_row["temporary_machines_limit_total"], 6,
        "{alpha_row}"
    );
    let beta_row = rows.iter().find(|p| p["name"] == "beta").unwrap();
    assert_eq!(beta_row["temporary_machines_in_use"], 1, "{beta_row}");
    assert_eq!(beta_row["temporary_machines_in_use_total"], 2, "{beta_row}");
}
