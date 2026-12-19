use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::{
    CreateRequest, Description, DiskSizeSpec, DiskSpec, Kind, Limits, Provider, ProviderStatus,
    Size,
};
use corra_proto::*;

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    disks: Mutex<Vec<u32>>,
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
                        sizes: &[],
                        disk: Some(DiskSpec {
                            min_gb: 2,
                            max_gb: 100,
                            default_gb: 40,
                            sizes: &[DiskSizeSpec {
                                size: "2x4",
                                min_gb: 2,
                                max_gb: 60,
                                default_gb: 40,
                            }],
                        }),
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
                        disk: None,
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
        self.disks.lock().unwrap().push(req.disk_gb);
        Ok("new".into())
    }
    async fn wake(&self, _hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.calls.lock().unwrap().push(format!(
            "wake {sleep_ref} {} {}x{}",
            req.kind, req.size.cpu, req.size.memory_gb
        ));
        self.disks.lock().unwrap().push(req.disk_gb);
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
        .place_project(&mut p, None, Some("huge".into()), None, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("big, small"), "{err}");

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
            .place_project(&mut p, None, None, Some(bad.into()), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("1, 2, 4, 8, 16, 32"), "{bad}: {err}");
        assert_eq!(p.size, "4x8");
    }
    hub.place_project(
        &mut p,
        None,
        Some("container".into()),
        Some("32x2".into()),
        None,
    )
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
async fn agent37_refuses_shapes_it_does_not_accept() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let mut p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("agent37".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!((p.kind.as_deref(), p.size.as_str()), (Some("vm"), "4x8"));
    for bad in ["4x4", "8x8", "2x64", "lots"] {
        let err = hub
            .place_project(&mut p, None, None, Some(bad.into()), None)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("2x4, 2x8, 4x8, 4x16, 4x32, 8x32, 8x64"),
            "{bad}: {err}"
        );
        assert_eq!(p.size, "4x8");
    }
    hub.place_project(&mut p, None, None, Some("8x32".into()), None)
        .unwrap();
    assert_eq!(p.size, "8x32");
    hub.place_project(
        &mut p,
        None,
        Some("container".into()),
        Some("8x32".into()),
        None,
    )
    .unwrap_err();
    hub.place_project(
        &mut p,
        None,
        Some("container".into()),
        Some("2x8".into()),
        None,
    )
    .unwrap_err();
    for good in ["2x4", "4x8", "4x16", "4x32"] {
        hub.place_project(&mut p, None, None, Some(good.into()), None)
            .unwrap();
        assert_eq!(p.size, good);
    }
    let mut old = hub
        .create_project(NewProject {
            name: "old".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.place_project(&mut old, None, None, Some("8x8".into()), None)
        .unwrap();
    hub.place_project(&mut old, Some("agent37".into()), None, None, None)
        .unwrap();
    assert_eq!(
        (
            old.provider.as_str(),
            old.kind.as_deref(),
            old.size.as_str()
        ),
        ("agent37", Some("vm"), "8x32")
    );
}

#[tokio::test]
async fn agent37_takes_performance_and_disks_within_each_kinds_shape() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "perf".into(),
            provider: Some("agent37".into()),
            kind: Some("performance".into()),
            size: Some("8x64".into()),
            disk_gb: Some(100),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (p.kind.as_deref(), p.size.as_str(), p.disk_gb),
        (Some("performance"), "8x64", Some(100))
    );
    assert!(
        hub.create_project(NewProject {
            name: "bad-shape".into(),
            provider: Some("agent37".into()),
            kind: Some("performance".into()),
            size: Some("8x32".into()),
            ..Default::default()
        })
        .await
        .is_err()
    );
    assert!(
        hub.create_project(NewProject {
            name: "bad-disk".into(),
            provider: Some("agent37".into()),
            kind: Some("performance".into()),
            size: Some("8x64".into()),
            disk_gb: Some(101),
            ..Default::default()
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn agent37_checks_disk_ranges_and_daytona_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let mut c = hub
        .create_project(NewProject {
            name: "defaults".into(),
            provider: Some("agent37".into()),
            kind: Some("container".into()),
            size: Some("2x4".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(c.disk_gb, Some(12));
    hub.place_project(&mut c, None, None, Some("4x8".into()), Some(20))
        .unwrap();
    assert_eq!((c.size.as_str(), c.disk_gb), ("4x8", Some(20)));
    assert!(
        hub.place_project(&mut c, None, None, Some("4x32".into()), Some(81))
            .is_err()
    );
    assert_eq!((c.size.as_str(), c.disk_gb), ("4x8", Some(20)));
    hub.place_project(&mut c, None, None, Some("4x32".into()), Some(80))
        .unwrap();
    assert_eq!(c.disk_gb, Some(80));
    hub.place_project(&mut c, None, None, Some("2x4".into()), None)
        .unwrap();
    assert_eq!(c.disk_gb, Some(12));
    hub.place_project(&mut c, Some("modal".into()), None, None, None)
        .unwrap();
    assert_eq!(c.disk_gb, None);
    assert!(
        hub.place_project(&mut c, None, None, None, Some(40))
            .is_err()
    );
    let daytona = hub
        .create_project(NewProject {
            name: "daytona".into(),
            provider: Some("daytona".into()),
            disk_gb: Some(20),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (daytona.kind.as_deref(), daytona.disk_gb),
        (Some("sandbox"), Some(20))
    );
    assert!(
        hub.create_project(NewProject {
            name: "daytona-bad".into(),
            provider: Some("daytona".into()),
            disk_gb: Some(257),
            ..Default::default()
        })
        .await
        .is_err()
    );
    let daytona_default = hub
        .create_project(NewProject {
            name: "daytona-default".into(),
            provider: Some("daytona".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(daytona_default.disk_gb, Some(256));
}

#[tokio::test]
async fn only_providers_that_take_a_disk_offer_a_disk_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = setup(dir.path()).await;
    let infos = hub.providers().info(&hub).await;
    let kinds = |provider: &str| -> Vec<KindInfo> {
        infos
            .iter()
            .find(|p| p.name == provider)
            .unwrap()
            .kinds
            .clone()
    };
    for provider in ["modal", "sprites", "e2b"] {
        for kind in kinds(provider) {
            assert!(
                kind.limits.as_ref().and_then(|l| l.disk.as_ref()).is_none(),
                "{provider} {} offered a disk",
                kind.name
            );
        }
    }
    for (provider, names) in [
        ("agent37", &["vm", "container", "performance"][..]),
        ("daytona", &["sandbox"][..]),
    ] {
        let offered = kinds(provider);
        for name in names {
            let kind = offered.iter().find(|k| k.name == *name).unwrap();
            assert!(
                kind.limits.as_ref().and_then(|l| l.disk.as_ref()).is_some(),
                "{provider} {name} offered no disk"
            );
        }
    }
}

#[tokio::test]
async fn a_projects_chosen_disk_reaches_the_providers_create_request() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake) = setup(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            kind: Some("big".into()),
            size: Some("8x64".into()),
            disk_gb: Some(80),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(hub.providers().start_for_project(&hub, &p).await.is_err());
    assert_eq!(*fake.disks.lock().unwrap(), [80]);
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
        disk_gb: 0,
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
    assert_eq!(*fake.calls.lock().unwrap(), ["wake snap small 2x4"]);
    let after = hub.db().machine(m.id).await.unwrap().unwrap();
    assert_eq!(
        (after.kind.as_deref(), after.size.as_str()),
        (Some("small"), "2x4")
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
async fn an_old_kind_machine_stays_for_its_open_threads_and_goes_once_they_settle() {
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
