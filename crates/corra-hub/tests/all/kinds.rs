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

    let err = hub
        .place_project(&mut p, None, Some("huge".into()), None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("big, small"), "{err}");

    p.default_machine = Some(new_id());
    hub.place_project(&mut p, None, Some("small".into()), None)
        .unwrap();
    assert_eq!(p.kind.as_deref(), Some("small"));
    assert_eq!(p.size, "4x8");
    assert_eq!(p.default_machine, None);

    hub.place_project(&mut p, Some("modal".into()), None, Some("8x16".into()))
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
            kind: Some("small".into()),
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
    }
    let _ = hub.providers().start_for_project(&hub, &p).await;
    assert_eq!(*fake.calls.lock().unwrap(), ["create small"]);

    let mut p = p;
    hub.place_project(&mut p, None, Some("big".into()), None)
        .unwrap();
    fake.calls.lock().unwrap().clear();
    let _ = hub.providers().start_for_project(&hub, &p).await;
    assert_eq!(*fake.calls.lock().unwrap(), ["wake snap big 4x8"]);
}

#[tokio::test]
async fn modal_refuses_a_size_it_does_not_offer() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let mut p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(p.size, "4x8");
    for bad in ["6x12", "4x128", "64x8", "0x8", "lots", "4"] {
        let err = hub
            .place_project(&mut p, None, None, Some(bad.into()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("1, 2, 4, 8, 16, 32"), "{bad}: {err}");
        assert_eq!(p.size, "4x8");
    }
    hub.place_project(&mut p, None, Some("container".into()), Some("32x2".into()))
        .unwrap();
    assert_eq!(
        (p.kind.as_deref(), p.size.as_str()),
        (Some("container"), "32x2")
    );
    assert!(
        hub.create_project(NewProject {
            name: "q".into(),
            provider: Some("modal".into()),
            size: Some("3x3".into()),
            ..Default::default()
        })
        .await
        .is_err()
    );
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
        env: vec![],
    };
    let v = serde_json::to_value(corra_hub::providers::modal_create_request(
        "im-1", &req, "hub",
    ))
    .unwrap();
    assert_eq!(v["cpu_limit"], 4.0);
    assert_eq!(v["memory_limit_mib"], 8192);
    assert_eq!(v["runtime"], "vm");
    assert_eq!(v["cpu"], 0.25);
    assert_eq!(v["memory_mib"], 1024);

    let req = CreateRequest {
        kind: "container".into(),
        ..req
    };
    let v = serde_json::to_value(corra_hub::providers::modal_create_request(
        "im-1", &req, "hub",
    ))
    .unwrap();
    assert_eq!(v["runtime"], "gvisor");
}

#[tokio::test]
async fn a_kind_and_size_change_reach_the_same_disk_at_its_next_wake() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup_with(
        dir.path(),
        Fake {
            shares: true,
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

    hub.place_project(&mut p, None, Some("small".into()), Some("2x4".into()))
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
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        hub.db().machine(m.id).await.unwrap().unwrap().status,
        MachineStatus::Asleep
    );

    let _ = hub.providers().start_for_project(&hub, &p).await;
    assert_eq!(*fake.calls.lock().unwrap(), ["wake snap small 2x4"]);
    let after = hub.db().machine(m.id).await.unwrap().unwrap();
    assert_eq!(
        (after.kind.as_deref(), after.size.as_str()),
        (Some("small"), "2x4")
    );
}

#[tokio::test]
async fn threads_leave_a_machine_of_the_old_kind_without_waking_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("small".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let old = hub
        .db()
        .insert_machine(NewMachine {
            name: "old".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: Some("big".into()),
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(old.id, Some("snap"))
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(old.id),
        session_id: Some("s-1".into()),
        cwd: "~/projects/p/api".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Waiting,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();

    let mut apps = hub.subscribe();
    corra_hub::lifecycle::retire_replaced(&hub, p.id).await;
    loop {
        let out = tokio::time::timeout(std::time::Duration::from_secs(3), apps.recv())
            .await
            .expect("the old machine was never retired")
            .unwrap();
        if let corra_hub::hub::Outbound::All(app::HubToApp::Machine { machine }) = &*out
            && machine.id == old.id
            && machine.status == MachineStatus::Destroyed
        {
            break;
        }
    }
    let after = hub.db().thread(t.id).await.unwrap().unwrap();
    assert_eq!(
        (
            after.machine,
            after.cwd.as_str(),
            after.session_id.as_deref(),
            after.status
        ),
        (None, "~/projects/p", Some("s-1"), ThreadStatus::Idle)
    );
    assert!(
        !fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("wake")),
        "{:?}",
        fake.calls.lock().unwrap()
    );
}
