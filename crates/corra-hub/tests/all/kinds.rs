use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::{
    CreateRequest, Description, Kind, Limits, Provider, ProviderStatus, Size,
};
use corra_proto::*;

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    shares: bool,
    fixed: bool,
}

#[async_trait]
impl Provider for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn describe(&self) -> Description {
        Description {
            label: "Fake",
            about: "",
            keys_url: None,
            credentials: &[],
            kinds: vec![
                Kind {
                    name: "big",
                    label: "Big",
                    about: "",
                    limits: Some(Limits {
                        cpus: &[2, 4, 8],
                        memory_gb: &[4, 8, 64],
                        sizes: &[],
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: &[],
                    }),
                    sleeps: "",
                    max_hours: None,
                }
                .into(),
                Kind {
                    name: "small",
                    label: "Small",
                    about: "",
                    limits: Some(Limits {
                        cpus: &[2, 4],
                        memory_gb: &[4, 8],
                        sizes: &[],
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: &[],
                    }),
                    sleeps: "",
                    max_hours: None,
                }
                .into(),
            ],
            listed: true,
        }
    }
    fn creates_machines(&self) -> bool {
        true
    }
    fn sleeps(&self) -> bool {
        true
    }
    fn kinds_share_disk(&self) -> bool {
        self.shares
    }
    fn resizes_on_wake(&self) -> bool {
        !self.fixed
    }
    async fn create(&self, _hub: &Hub, req: CreateRequest) -> Result<String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("create {}", req.kind));
        Ok("new".into())
    }
    async fn wake(&self, _hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.calls.lock().unwrap().push(format!(
            "wake {sleep_ref} {} {}x{}",
            req.kind, req.size.cpu, req.size.memory_gb
        ));
        Ok(sleep_ref.into())
    }
    async fn status(&self, _hub: &Hub, _provider_ref: &str) -> Result<ProviderStatus> {
        Ok(ProviderStatus::Gone)
    }
}

async fn setup(dir: &std::path::Path) -> (HubRef, Arc<Fake>) {
    setup_with(dir, Fake::default()).await
}

async fn setup_with(dir: &std::path::Path, fake: Fake) -> (HubRef, Arc<Fake>) {
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let fake = Arc::new(fake);
    hub.providers().add(fake.clone());
    hub.providers()
        .set_status_every(std::time::Duration::from_millis(50));
    (hub, fake)
}

#[tokio::test]
async fn a_project_gets_a_kind_and_a_size_the_kind_offers() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let mut p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            size: Some("8x64".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(p.kind.as_deref(), Some("big"));
    assert_eq!(p.size, "8x64");

    hub.place_project(&mut p, None, Some("huge".into()), None, None)
        .unwrap_err();

    p.default_machine = Some(new_id());
    hub.place_project(&mut p, None, Some("small".into()), None, None)
        .unwrap();
    assert_eq!(p.kind.as_deref(), Some("small"));
    assert_eq!(p.size, "4x8");
    assert_eq!(p.default_machine, None);

    hub.place_project(
        &mut p,
        Some("modal".into()),
        None,
        Some("8x16".into()),
        None,
    )
    .unwrap();
    assert_eq!(
        (p.provider.as_str(), p.kind.as_deref()),
        ("modal", Some("vm"))
    );
    assert_eq!(p.size, "8x16");
}

#[tokio::test]
async fn a_machine_asleep_as_another_kind_is_not_woken() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    for kind in [None, Some("big")] {
        let m = hub
            .db()
            .insert_machine(NewMachine {
                name: format!("old-{kind:?}"),
                provider: "fake".into(),
                project: Some(p.id),
                size: "4x8".into(),
                disk_gb: None,
                token_hash: format!("h{kind:?}"),
                provider_ref: None,
                status: MachineStatus::Asleep,
                kind: kind.map(String::from),
            })
            .await
            .unwrap();
        hub.db()
            .set_machine_sleep_ref(m.id, Some("snap"))
            .await
            .unwrap();
        open_thread(&hub, p.id, m.id).await;
    }
    let p = to_small(&hub, p.id).await;
    let _ = hub.providers().start_for_project(&hub, &p).await;
    assert_eq!(*fake.calls.lock().unwrap(), ["create small"]);

    let mut p = p;
    hub.place_project(&mut p, None, Some("big".into()), None, None)
        .unwrap();
    fake.calls.lock().unwrap().clear();
    let _ = hub.providers().start_for_project(&hub, &p).await;
    assert_eq!(*fake.calls.lock().unwrap(), ["wake snap big 4x8"]);
}

#[tokio::test]
async fn a_project_keeps_a_disk_its_kind_and_size_allow() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let mut p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("agent37".into()),
            kind: Some("container".into()),
            size: Some("4x32".into()),
            disk_gb: Some(80),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(p.disk_gb, Some(80));
    let too_big = corra_hub::hub::ProjectChange {
        disk_gb: Some(81),
        ..Default::default()
    };
    hub.change_project(p.id, too_big).await.unwrap_err();
    assert_eq!(
        hub.db().project(p.id).await.unwrap().unwrap().disk_gb,
        Some(80)
    );
    hub.place_project(&mut p, None, None, Some("2x4".into()), None)
        .unwrap();
    assert_eq!(p.disk_gb, Some(12));
}

#[tokio::test]
async fn an_old_modal_project_gets_its_whole_size_as_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let mut p = hub
        .create_project(NewProject {
            name: "old".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    p.kind = None;
    p.size = "4x8".into();
    let row = p.clone();
    hub.db()
        .change_project(p.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();
    let p = hub.db().project(p.id).await.unwrap().unwrap();
    let kind = hub.providers().kind_name(&p.provider, p.kind.as_deref());
    assert_eq!(kind, "vm");
    let req = CreateRequest {
        name: "m".into(),
        machine: new_id(),
        kind,
        size: Size::parse(&p.size),
        disk_gb: None,
        env: vec![],
    };
    let v = serde_json::to_value(corra_hub::providers::modal_create_request(
        "im-1", &req, "hub",
    ))
    .unwrap();
    assert_eq!(v["cpu_limit"], 4.0);
    assert_eq!(v["memory_limit_mib"], 8192);
    assert_eq!(v["runtime"], "vm");
}

#[tokio::test]
async fn a_changed_kind_and_size_reach_a_kept_machine_only_where_its_provider_can_resize_it() {
    for (fixed, woken, after) in [
        (false, "wake snap small 2x4", "small 2x4"),
        (true, "wake snap big 4x8", "big 4x8"),
    ] {
        assert_eq!(
            woken_after_a_change(fixed).await,
            (woken.into(), after.into())
        );
    }
}

async fn woken_after_a_change(fixed: bool) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup_with(
        dir.path(),
        Fake {
            shares: true,
            fixed,
            ..Default::default()
        },
    )
    .await;
    let mut p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: Some("big".into()),
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("snap"))
        .await
        .unwrap();
    p.default_machine = Some(m.id);
    let row = p.clone();
    hub.db()
        .change_project(p.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();

    hub.place_project(&mut p, None, Some("small".into()), Some("2x4".into()), None)
        .unwrap();
    let row = p.clone();
    hub.db()
        .change_project(p.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();
    assert_eq!(p.default_machine, Some(m.id));
    corra_hub::lifecycle::retire_replaced(&hub, p.id).await;
    let (h, id) = (&hub, m.id);
    crate::until(&hub, "the replaced machine sleeping", move || async move {
        h.db().machine(id).await.unwrap().unwrap().status == MachineStatus::Asleep
    })
    .await;

    let _ = hub.providers().start_for_project(&hub, &p).await;
    let after = hub.db().machine(m.id).await.unwrap().unwrap();
    let calls = fake.calls.lock().unwrap().join(", ");
    (calls, format!("{} {}", after.kind.unwrap(), after.size))
}

#[tokio::test]
async fn a_machine_that_died_starts_at_the_size_its_project_has_now() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            size: Some("8x64".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: Some("big".into()),
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("snap"))
        .await
        .unwrap();
    let woken = hub.providers().wake_own(&hub, &p, &m).await;
    assert!(woken.is_err(), "the pretend machine never connects");
    assert_eq!(
        fake.calls.lock().unwrap().first().map(String::as_str),
        Some("wake snap big 8x64")
    );
}

async fn old_machine(hub: &HubRef, p: ProjectId, name: &str) -> MachineId {
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: "fake".into(),
            project: Some(p),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: format!("h-{name}"),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: Some("big".into()),
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some(&format!("snap-{name}")))
        .await
        .unwrap();
    m.id
}

async fn open_thread(hub: &HubRef, p: ProjectId, m: MachineId) -> Thread {
    let id = new_id();
    let t = Thread {
        id,
        project: p,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(m),
        session_id: Some(format!("s-{id}")),
        cwd: "~/projects/p/api".into(),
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
        started_in: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn to_small(hub: &HubRef, p: ProjectId) -> Project {
    hub.change_project(
        p,
        corra_hub::hub::ProjectChange {
            kind: Some("small".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn status_of(hub: &HubRef, m: MachineId) -> MachineStatus {
    hub.db().machine(m).await.unwrap().unwrap().status
}

#[tokio::test]
async fn open_threads_follow_their_project_once_they_stop_working() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let old = old_machine(&hub, p.id, "old").await;
    let idle = open_thread(&hub, p.id, old).await;
    let busy = open_thread(&hub, p.id, old).await;
    let edit = |id: ThreadId, change: fn(&mut Thread)| {
        let hub = hub.clone();
        async move {
            hub.db()
                .modify_thread(id, move |t| {
                    change(t);
                    true
                })
                .await
                .unwrap();
        }
    };
    edit(idle.id, |t| t.session_id = None).await;
    edit(busy.id, |t| {
        t.session_id = None;
        t.status = ThreadStatus::Waiting;
    })
    .await;
    to_small(&hub, p.id).await;
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status_of(&hub, old).await, MachineStatus::Asleep);

    edit(busy.id, |t| t.status = ThreadStatus::Idle).await;
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status_of(&hub, old).await, MachineStatus::Destroyed);
    let kept = hub.db().thread(idle.id).await.unwrap().unwrap();
    assert!(kept.settled_at.is_none());
}

#[tokio::test]
async fn a_machine_an_older_hub_promised_to_keep_stays_until_its_threads_settle() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let old = old_machine(&hub, p.id, "old").await;
    let t = open_thread(&hub, p.id, old).await;
    hub.db()
        .modify_thread(t.id, |t| {
            t.session_id = None;
            true
        })
        .await
        .unwrap();
    hub.db()
        .change_project(p.id, |p| {
            p.kind = Some("small".into());
            Ok(Some(()))
        })
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status_of(&hub, old).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn an_old_kind_machine_stays_while_a_session_is_only_there_and_goes_once_it_settles() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut apps = hub.subscribe();
    let spare = old_machine(&hub, p.id, "spare").await;
    let old = old_machine(&hub, p.id, "old").await;
    let t = open_thread(&hub, p.id, old).await;
    let p = to_small(&hub, p.id).await;

    while status_of(&hub, spare).await != MachineStatus::Destroyed {
        tokio::time::timeout(std::time::Duration::from_secs(3), apps.recv())
            .await
            .expect("the unused old machine was never retired")
            .unwrap();
    }
    assert_eq!(status_of(&hub, old).await, MachineStatus::Asleep);
    assert_eq!(hub.approve(Some(old), &p).await.unwrap().machines, [old]);
    assert!(!hub.approve(None, &p).await.unwrap().machines.contains(&old));

    hub.send(
        t.id,
        vec![InputPart::Text {
            text: "go on".into(),
        }],
        None,
        false,
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while matches!(
        hub.db().thread(t.id).await.unwrap().unwrap().status,
        ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting
    ) || !fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("wake"))
    {
        let left = deadline - tokio::time::Instant::now();
        tokio::time::timeout(left, apps.recv())
            .await
            .expect("the message never ended")
            .unwrap();
    }
    assert_eq!(
        fake.calls.lock().unwrap().first().map(String::as_str),
        Some("wake snap-old big 4x8")
    );

    crate::all_quiet().await;
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_ne!(status_of(&hub, old).await, MachineStatus::Destroyed);
    hub.change_thread(
        t.id,
        corra_hub::hub::ThreadChange {
            settled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status_of(&hub, old).await, MachineStatus::Destroyed);
}
