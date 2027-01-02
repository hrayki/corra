use corra_hub::blobs::sha256_hex;
use corra_hub::db::{NewMachine, SCHEMA_VERSION};
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::*;
use serde_json::json;

use super::schema::{copy_tree, fixture_of, migrate, old};

fn thread_row(
    project: ProjectId,
    machine: Option<MachineId>,
    title: &str,
    parent: Option<ThreadId>,
) -> Thread {
    Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine,
        session_id: Some(format!("session-{title}").replace(' ', "-")),
        cwd: "~/projects/fixture".into(),
        settings: AgentSettings {
            model: Some("opus".into()),
            ..Default::default()
        },
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1_764_000_000_000,
        updated_at: 1_764_000_000_000,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: parent,
        started_in: parent.map(|_| "t1".into()),
        nested: parent.is_some(),
        worktree: parent.map(|_| Worktree {
            path: "~/worktrees/builder".into(),
            branch: "corra/builder".into(),
        }),
        rules: None,
    }
}

async fn thread(
    hub: &HubRef,
    project: ProjectId,
    machine: Option<MachineId>,
    title: &str,
) -> Thread {
    let t = thread_row(project, machine, title, None);
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn nested_thread(
    hub: &HubRef,
    project: ProjectId,
    machine: Option<MachineId>,
    title: &str,
    parent: ThreadId,
) -> Thread {
    let t = thread_row(project, machine, title, Some(parent));
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn fixture_project(hub: &HubRef) -> Project {
    hub.secrets()
        .set("exa.api_key", "fixture-exa-key")
        .await
        .unwrap();
    crate::sign_in_to_github(hub, "fixture-github-sign-in").await;
    hub.secrets().set("env.FOO", "bar").await.unwrap();
    hub.set_pick(
        AgentKind::Claude,
        &AgentSettings {
            model: Some("opus".into()),
            effort: Some("high".into()),
            permission_mode: None,
            account: None,
        },
    )
    .await
    .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "fixture".into(),
            repos: vec!["o/r".into()],
            provider: Some("modal".into()),
            kind: Some("vm".into()),
            size: Some("4x8".into()),
            rules: "Run the checks before pushing.".into(),
            script: "cargo fetch\n".into(),
            env: vec!["FOO".into()],
            permission_mode: Some("acceptEdits".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.set_project_icon(p.id, crate::icon_png([0xd9, 0x48, 0x0f, 0xff]))
        .await
        .unwrap()
}

async fn fixture_machines(hub: &HubRef, project: ProjectId) -> (Machine, Machine) {
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: "fixture-token-hash-1".into(),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    let sleeper = hub
        .db()
        .insert_machine(NewMachine {
            name: "sleeper".into(),
            provider: "modal".into(),
            project: Some(project),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "fixture-token-hash-2".into(),
            provider_ref: Some("sb-fixture".into()),
            status: MachineStatus::Asleep,
            kind: Some("vm".into()),
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(sleeper.id, Some("im-fixture"))
        .await
        .unwrap();
    (laptop, sleeper)
}

async fn fixture_nested(hub: &HubRef, lead: &Thread, worker: &Thread) {
    hub.wait_on(lead.id, vec![worker.id]).await.unwrap();
}

async fn fixture_turns(hub: &HubRef, lead: &Thread, worker: &Thread) {
    let started = |turn: &str, text: &str| Event::TurnStarted {
        turn: turn.into(),
        input: vec![InputPart::Text { text: text.into() }],
        settings: AgentSettings {
            model: Some("opus".into()),
            ..Default::default()
        },
        cause: None,
    };
    let notice = serde_json::from_value(
        json!({ "kind": "notice", "level": "info", "text": "started a swarm" }),
    )
    .unwrap();
    let completed = Event::TurnCompleted {
        turn: "t1".into(),
        outcome: TurnOutcome::Completed,
        usage: Some(Usage {
            input_tokens: 1_200,
            output_tokens: 300,
            cache_read_tokens: 5_000,
            cache_write_tokens: 400,
            cost_usd: Some(0.0125),
            duration_ms: Some(4_000),
            ..Default::default()
        }),
        error: None,
        anchor: None,
        resets_at: None,
        summary: None,
        session_lost: false,
    };
    let listed = Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: "call-1".into(),
            parent: None,
            body: ItemBody::ToolCall {
                name: "corra.threads_list".into(),
                input: json!({ "project": "fixture" }),
                output: None,
                status: ToolStatus::Completed,
                subagent: None,
            },
        },
    };
    for (i, (thread, event)) in [
        (lead.id, started("t1", "split the fixture work")),
        (lead.id, listed),
        (lead.id, notice),
        (lead.id, completed),
        (worker.id, started("w1", "build it")),
    ]
    .into_iter()
    .enumerate()
    {
        hub.append(
            thread,
            (i == 0).then_some(1),
            1_764_000_001_000 + i as i64,
            event,
        )
        .await
        .unwrap();
    }
}

async fn fixture_thread_records(hub: &HubRef, lead: &Thread, worker: &Thread) {
    hub.enqueue(
        lead.id,
        vec![InputPart::Text {
            text: "after this".into(),
        }],
        Some("queued-fixture".into()),
    )
    .await
    .unwrap();
    hub.note_sent(lead.id).await;
    hub.set_resume_at(worker.id, "msg-fixture").await.unwrap();
    hub.fork_thread(lead.id, None).await.unwrap();
    corra_hub::schedule::plan_continue(hub, lead.id, 4_102_444_800_000).await;
    corra_hub::schedule::note_cache_use(hub, lead.id, 150_000, 1_764_000_003_000).await;
}

async fn fixture_manager(hub: &HubRef, worker: ThreadId) {
    let home = hub
        .create_project(NewProject {
            name: "manager".into(),
            provider: Some("modal".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let manager = thread(hub, home.id, None, "runs the fixture").await;
    hub.set_manager_rules(manager.id, "Hand out the work.".into())
        .await
        .unwrap();
    let ask = vec![InputPart::Text {
        text: "how far are you?".into(),
    }];
    hub.send_from(manager.id, worker, ask, true).await.unwrap();
}

async fn fixture_mcp(hub: &HubRef, project: ProjectId, thread: ThreadId) {
    for (name, to) in [
        ("desk", McpHolder::Project(project)),
        ("shelf", McpHolder::Thread(thread)),
    ] {
        let new = corra_hub::hub::mcp::NewMcp {
            url: format!("http://127.0.0.1:1/{name}"),
            name: name.into(),
            key: McpKey::None,
        };
        let server = hub.add_mcp(new).await.unwrap().id;
        hub.give_mcp(server, to, true).await.unwrap();
        hub.switch_mcp_tool(server, "wipe".into(), false)
            .await
            .unwrap();
    }
}

async fn fixture_machine_records(hub: &HubRef, p: &Project, laptop: &Machine, lead: &Thread) {
    hub.set_machine_prefs(
        laptop.id,
        corra_hub::hub::MachinePrefs {
            use_hub_logins: true,
            apply_setup: false,
        },
    )
    .await
    .unwrap();
    hub.db()
        .set_machine_computer_id(laptop.id, Some(&"0123456789abcdef".repeat(4)))
        .await
        .unwrap();
    hub.computer_project(laptop.id).await.unwrap();
    hub.save_setup(
        p.id,
        &SetupLog {
            machine: laptop.id,
            ok: true,
            at: 1_764_000_004_000,
            log: "installed".into(),
            dismissed: false,
        },
    )
    .await
    .unwrap();
    let temporary = hub
        .db()
        .insert_machine(NewMachine {
            name: "temporary".into(),
            provider: "modal".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "fixture-token-hash-3".into(),
            provider_ref: Some("sb-temporary".into()),
            status: MachineStatus::Connected,
            kind: Some("vm".into()),
        })
        .await
        .unwrap();
    hub.set_ephemeral(
        temporary.id,
        &corra_hub::hub::EphemeralMachine {
            thread: lead.id,
            expires_at: 4_102_444_800_000,
        },
    )
    .await
    .unwrap();
    hub.db()
        .set_machine_awake(temporary.id, Some(1_764_000_005_000))
        .await
        .unwrap();
    hub.db()
        .queue_sleep_cleanup("modal", "im-left-behind", 1_764_000_006_000)
        .await
        .unwrap();
    hub.db()
        .set_provider_env("agent37", "inst-fixture", "env-fixture")
        .await
        .unwrap();
}

async fn fixture_field_clocks_and_gone(
    hub: &HubRef,
    project: ProjectId,
    machine: Option<MachineId>,
) {
    let edited = thread(hub, project, machine, "an edited fixture thread").await;
    hub.change_thread(
        edited.id,
        corra_hub::hub::ThreadChange {
            title: Some("an edited fixture thread".into()),
            settings: Some(AgentSettings {
                model: Some("sonnet".into()),
                effort: Some("high".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let work = hub
        .add_account(
            AgentKind::Claude,
            "Work",
            "claude.token",
            Some("fixture-token"),
        )
        .await
        .unwrap();
    let switched = thread(hub, project, machine, "a switched fixture thread").await;
    hub.update_settings(
        switched.id,
        AgentSettings {
            account: Some(work.id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.switch_agent(switched.id, AgentKind::Codex, AgentSettings::default())
        .await
        .unwrap();
    let removed = thread(hub, project, machine, "a deleted fixture thread").await;
    hub.db().delete_thread(removed.id).await.unwrap();
}

async fn fixture_hub_records(hub: &HubRef) {
    let token = corra_hub::auth::create_device_session(hub.db(), "fixture phone")
        .await
        .unwrap();
    corra_hub::notify::subscribe(
        hub,
        &corra_hub::hub::hash_token(&token),
        &corra_hub::notify::Device::default(),
        "https://push.example.com/fixture",
        &corra_hub::webpush::b64(&[4; 65]),
        &corra_hub::webpush::b64(&[1; 16]),
    )
    .await
    .unwrap();
    hub.save_env(None, "Fixture key", "FIXTURE_KEY", Some("fixture"))
        .await
        .unwrap();
    hub.set_skill(
        "review",
        vec![corra_proto::app::SkillFile {
            path: "SKILL.md".into(),
            data: "LS0tCm5hbWU6IHJldmlldwotLS0K".into(),
            executable: false,
        }],
    )
    .await
    .unwrap();
    for change in [
        corra_proto::app::SettingChange::AgentRules("Answer plainly.".into()),
        corra_proto::app::SettingChange::GitIdentity {
            name: "Fixture".into(),
            email: "fixture@example.com".into(),
        },
    ] {
        hub.change_setting(change).await.unwrap();
    }
    assert!(hub.first_send("fixture-send").await);
    corra_hub::usage::ingest_usage(
        hub,
        "machine:".into(),
        AgentUsage {
            source: None,
            account: None,
            agent: AgentKind::Claude,
            updated_at: 1_764_000_000_000,
            windows: vec![],
            error: None,
            refreshable: false,
            complete: false,
        },
    )
    .await;
}

async fn fixture_image(hub: &HubRef, lead: &Thread) {
    let shot = b"\x89PNG\r\n\x1a\nthe fixture's screenshot".to_vec();
    let thumb = b"\xff\xd8\xffthe fixture's thumbnail".to_vec();
    let (shot_sha, thumb_sha) = (sha256_hex(&shot), sha256_hex(&thumb));
    for (sha, bytes) in [(&shot_sha, &shot), (&thumb_sha, &thumb)] {
        hub.put_image_blob(sha, bytes.clone().into()).await.unwrap();
    }
    hub.append(
        lead.id,
        None,
        1_764_000_000_500,
        Event::ItemCompleted {
            turn: "t1".into(),
            item: serde_json::from_value(json!({
                "id": "t1:shot",
                "type": "user_message",
                "content": [{
                    "type": "stored_image",
                    "media_type": "image/png",
                    "sha256": shot_sha,
                    "size": shot.len(),
                    "name": "shot.png",
                    "width": 1600,
                    "height": 900,
                    "path": "~/shots/shot.png",
                    "thumb": { "media_type": "image/jpeg", "sha256": thumb_sha, "size": thumb.len() },
                }],
            }))
            .unwrap(),
        },
    )
    .await
    .unwrap();
}

async fn fixture_disk(hub: &HubRef) {
    let disk_project = hub
        .create_project(NewProject {
            name: "fixture-disk".into(),
            provider: Some("agent37".into()),
            kind: Some("performance".into()),
            size: Some("4x16".into()),
            disk_gb: Some(80),
            ..Default::default()
        })
        .await
        .unwrap();
    let disk_machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "fixture-disk-machine".into(),
            provider: "agent37".into(),
            project: Some(disk_project.id),
            size: "4x16".into(),
            disk_gb: Some(80),
            token_hash: "fixture-token-hash-4".into(),
            provider_ref: Some("inst-fixture".into()),
            status: MachineStatus::Asleep,
            kind: Some("performance".into()),
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(disk_machine.id, Some("inst-fixture"))
        .await
        .unwrap();
}

pub fn fixture_session(version: Option<&str>) -> Event {
    Event::Session {
        session_id: "session-lead-the-fixture-work".into(),
        model: Some("claude-opus-5-6".into()),
        cwd: "~/projects/fixture".into(),
        tools: vec![],
        slash_commands: vec![],
        permission_mode: None,
        models: vec![Choice {
            id: "opus".into(),
            name: "Opus".into(),
            resolved_model: Some("claude-opus-5-6".into()),
            ..Default::default()
        }],
        efforts: vec![],
        modes: vec![],
        harness: None,
        version: version.map(String::from),
    }
}

#[tokio::test]
#[ignore]
async fn make_the_schema_fixture() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(old().join("master.key"), dir.path().join("master.key")).unwrap();
    let hub = migrate(dir.path()).await;
    let p = fixture_project(&hub).await;
    let (laptop, sleeper) = fixture_machines(&hub, p.id).await;
    let lead = thread(&hub, p.id, Some(sleeper.id), "lead the fixture work").await;
    let worker = nested_thread(&hub, p.id, Some(sleeper.id), "build the fixture", lead.id).await;
    let mut done = thread(&hub, p.id, Some(laptop.id), "an old settled thread").await;
    done.settled_at = Some(1_764_000_100_000);
    done.pinned_at = Some(1_764_000_050_000);
    let row = done.clone();
    hub.db()
        .modify_thread(done.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    fixture_nested(&hub, &lead, &worker).await;
    fixture_turns(&hub, &lead, &worker).await;
    hub.db()
        .record_exa_call(
            lead.id,
            p.id,
            1_764_000_002_000,
            "web_search_exa".into(),
            0.007,
        )
        .await
        .unwrap();
    fixture_image(&hub, &lead).await;
    hub.append(
        lead.id,
        None,
        1_764_000_003_000,
        fixture_session(Some("2.1.9")),
    )
    .await
    .unwrap();
    let long = super::session_files::said("t1:long", &"it goes on and on. ".repeat(300));
    let long = serde_json::from_value(long).unwrap();
    hub.append(lead.id, None, 1_764_000_003_500, long)
        .await
        .unwrap();
    super::session_files::save_file(&hub, lead.id, "s.jsonl", b"{}\n").await;
    let packed = b"{\"said\":\"again\"}\n".repeat(5000);
    super::session_files::save_file(&hub, lead.id, "packed.db", &packed).await;
    let later = corra_proto::now_ms() + 2 * 24 * 3600 * 1000;
    assert_eq!(hub.pack_session_files(later).await.unwrap(), 1);
    corra_hub::reminders::schedule(
        &hub,
        lead.id,
        4_102_531_200_000,
        "check on the builder",
        4_102_444_800_000,
    )
    .await
    .unwrap();
    fixture_thread_records(&hub, &lead, &worker).await;
    let away = thread(&hub, p.id, Some(laptop.id), "a message for the laptop").await;
    hub.send(
        away.id,
        vec![InputPart::Text {
            text: "when you're back".into(),
        }],
        None,
        false,
    )
    .await
    .unwrap();
    assert_eq!(hub.queued(away.id).await[0].waits_for, Some(laptop.id));
    let from_lead = vec![InputPart::Text {
        text: "and then tell me".into(),
    }];
    hub.send_from(lead.id, away.id, from_lead, false)
        .await
        .unwrap();
    fixture_machine_records(&hub, &p, &laptop, &lead).await;
    fixture_field_clocks_and_gone(&hub, p.id, Some(laptop.id)).await;
    fixture_hub_records(&hub).await;
    for change in [
        corra_proto::app::SettingChange::RetentionDays(Some(10)),
        corra_proto::app::SettingChange::AutoCompactWindow(corra_proto::app::AutoCompact::Tokens(
            600_000,
        )),
        corra_proto::app::SettingChange::Notify(corra_proto::app::NotifyKinds {
            needs: true,
            done: false,
            failed: true,
        }),
        corra_proto::app::SettingChange::Phone(true),
        corra_proto::app::SettingChange::PhoneSize("4x16".into()),
        corra_proto::app::SettingChange::IdleMinutes(20),
        corra_proto::app::SettingChange::MaxTemporaryMachinesPerProject(4),
        corra_proto::app::SettingChange::MaxTemporaryMachinesTotal(9),
        corra_proto::app::SettingChange::MaxRentedServers(3),
        corra_proto::app::SettingChange::MaxRentalCost(80),
    ] {
        hub.change_setting(change).await.unwrap();
    }

    fixture_manager(&hub, away.id).await;
    fixture_mcp(&hub, p.id, lead.id).await;
    fixture_disk(&hub).await;
    fixture_modes(&hub, p.id).await;

    let out = old().join(format!("corra-v{SCHEMA_VERSION}.db"));
    if out.exists() {
        std::fs::remove_file(&out).unwrap();
    }
    let blobs = old().join(format!("corra-v{SCHEMA_VERSION}.blobs"));
    if blobs.exists() {
        std::fs::remove_dir_all(&blobs).unwrap();
    }
    copy_tree(&dir.path().join("blobs"), &blobs);
    let c = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    c.execute(
        "INSERT INTO tool_calls_to_upgrade (thread) VALUES (?1)",
        [lead.id.to_string()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO agent_updates_wanted (machine, agent) VALUES (?1, 'codex')",
        [laptop.id.to_string()],
    )
    .unwrap();
    c.execute_batch(
        "INSERT INTO hub_notes (id, thread, text, at, reopens, state)
           SELECT 'note-fixture', id, '[corra] a note', 1764000000000, 0, 'held' FROM threads WHERE title = 'runs the fixture';
         INSERT INTO given_back (id, stop, thread, input, at, nth, kept_at)
           SELECT 'given-back-fixture', 'stop-fixture', id, '[{\"type\":\"text\",\"text\":\"taken back\"}]', 1764000000000, 0, 1764000000000 FROM threads WHERE title = 'runs the fixture';
         INSERT INTO untold (thread, seq) SELECT thread, MAX(seq) FROM events WHERE kind = 'turn_completed' GROUP BY thread LIMIT 1;",
    )
    .unwrap();
    c.execute(
        r#"INSERT INTO outside_threads (machine, looked_at, count, asks, missed)
           SELECT id, 1764000000000, 12, 1, '[{"agent":"antigravity","error":"Antigravity needs a sign-in","sign_in":true}]'
             FROM machines WHERE name = 'laptop'"#,
        [],
    )
    .unwrap();
    c.execute(
        r#"UPDATE mcp_servers SET sign_in_failed = 'it was refused', wants_more = '{"since":1764000000000,"scopes":["notes:write"]}' WHERE name = 'desk'"#,
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO mcp_tasks (machine, call, thread, turn, server, task)
           SELECT m.id, 7, t.id, 't1', s.id, 'task-fixture' FROM machines m, threads t, mcp_servers s
            WHERE m.name = 'laptop' AND t.title = 'lead the fixture work' AND s.name = 'desk'",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO brought_from (thread, repo) SELECT id, 'acme/shop' FROM threads WHERE title = 'lead the fixture work'",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT OR REPLACE INTO worktree_chores (machine, path, branch, root, remove, at) SELECT id, '/work/shop', 'corra/shop', '~/projects/shop', 1, 1764000000000 FROM machines LIMIT 1",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO dictation_left (heard, word) VALUES ('kora', 'corra')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO ci_waits (reminder, repo, sha, ref, next_at) SELECT id, 'acme/shop', 'abc1234', 'main', 1764000000000 FROM reminders LIMIT 1",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO servers (id, name, token_hash, joined, created_at, facts, rented, rental)
           VALUES ('01a00000-0000-7000-8000-000000000001', 'Studio', 'hash', 1, 1764000000000, ?1, ?2, ?3)",
        [
            json!({ "os": "Debian GNU/Linux 13 (trixie)", "cpus": 4, "memory_mb": 7947, "disk_mb": 161059, "disk_free_mb": 140039 }).to_string(),
            json!({ "from": "digitalocean", "label": "DigitalOcean", "region": "Amsterdam 3", "plan": "s-4vcpu-8gb", "monthly": 48.0, "hourly": 0.0714, "currency": "USD" }).to_string(),
            "7".to_string(),
        ],
    )
    .unwrap();
    c.execute(
        "INSERT INTO servers (id, name, joined, created_at, rented, rental, leaving_at, leaving_why)
           VALUES ('01a00000-0000-7000-8000-000000000002', 'Swarm', 0, 1764000000001, ?1, '8', 1764000000002, 'still deleting it')",
        [json!({ "from": "hetzner", "label": "Hetzner", "region": "Falkenstein, DE", "plan": "CPX42", "monthly": 70.0, "hourly": 0.1122, "currency": "EUR" }).to_string()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO agent_rentals (server, project, thread, cpus, memory_gb, disk_gb, ordered_at, ends_at, stage, quiet_since)
         SELECT '01a00000-0000-7000-8000-000000000001', project, id, 4, 8.0, 80, 1764000000000, 1764100000000, 'ready', 1764000000500
           FROM threads ORDER BY id LIMIT 1",
        [],
    )
    .unwrap();
    c.execute("VACUUM INTO ?1", [out.to_string_lossy().to_string()])
        .unwrap();
}

#[tokio::test]
async fn an_older_database_gets_the_limits_and_disks_it_had_no_columns_for() {
    let dir = fixture_of("corra-v55.db");
    let hub = migrate(dir.path()).await;
    let settings = hub.settings();
    assert_eq!(settings.idle_minutes, 15);
    assert_eq!(settings.max_temporary_machines_per_project, 3);
    assert_eq!(settings.max_temporary_machines_total, 6);

    let dir = fixture_of("corra-v56.db");
    let hub = migrate(dir.path()).await;
    let projects = hub.db().projects().await.unwrap();
    assert!(!projects.is_empty());
    assert!(projects.iter().all(|p| p.disk_gb.is_none()));
    let machines = hub.db().machines().await.unwrap();
    assert!(machines.iter().all(|m| m.disk_gb.is_none()));
}

#[tokio::test]
async fn a_server_rented_before_hourly_prices_gets_one() {
    let dir = fixture_of("corra-v83.db");
    let hub = migrate(dir.path()).await;
    let servers = hub.servers().await;
    let rented = servers[0].rented.as_ref().unwrap();
    assert_eq!(rented.monthly, 48.0);
    assert!((rented.hourly - 0.071_428).abs() < 1e-5);
    assert!(servers[0].by_agent.is_none());
}

#[tokio::test]
async fn everything_the_current_fixture_stores_still_opens() {
    let dir = fixture_of(&format!("corra-v{SCHEMA_VERSION}.db"));
    let hub = migrate(dir.path()).await;

    let mut laptop = hub
        .db()
        .machines()
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.name == "laptop")
        .unwrap();
    corra_hub::import::remember(&hub).await.unwrap();
    hub.decorate_machine(&mut laptop);
    let outside = laptop.outside.unwrap();
    assert_eq!((outside.count, outside.asks), (12, true));
    assert_eq!(outside.missed[0].agent, AgentKind::Antigravity);

    let servers = hub.servers().await;
    assert_eq!(servers[0].name, "Studio");
    assert_eq!(servers[0].facts.as_ref().unwrap().cpus, 4);
    assert_eq!(servers[0].rented.as_ref().unwrap().hourly, 0.0714);
    assert_eq!(servers[0].by_agent.as_ref().unwrap().ends_at, 1764100000000);
    assert!(servers[1].leaving);
    let rentals = hub.rentals().await.unwrap();
    assert_eq!((rentals.len(), rentals[0].wanted.needs.cpus), (1, 4));

    let settings = hub.settings();
    assert_eq!(settings.idle_minutes, 20);
    assert_eq!(settings.max_temporary_machines_per_project, 4);
    assert_eq!(settings.max_temporary_machines_total, 9);
    assert_eq!(settings.max_rented_servers, 3);
    assert_eq!(settings.max_rental_cost, 80);

    let p = hub.db().project_by_name("fixture-disk").await.unwrap();
    let p = p.unwrap();
    assert_eq!(
        (p.kind.as_deref(), p.size.as_str(), p.disk_gb),
        (Some("performance"), "4x16", Some(80))
    );
    let machines = hub.db().machines().await.unwrap();
    let m = machines.iter().find(|m| m.name == "fixture-disk-machine");
    assert_eq!(m.unwrap().disk_gb, Some(80));

    let threads = hub.db().threads().await.unwrap();
    let titled = |title: &str| threads.iter().find(|t| t.title == title).unwrap();
    for (title, mode) in [
        ("a codex thread in auto review", "agent"),
        ("an opencode thread in a custom agent", "docs"),
    ] {
        let kept = titled(title).settings.permission_mode.as_deref();
        assert_eq!(kept, Some(mode), "{title}");
    }

    let mut offered = vec![];
    for t in &threads {
        offered.extend(hub.left_behind(t.id, now_ms()).await.unwrap());
    }
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].messages[0].id, "given-back-fixture");

    let manager = titled("runs the fixture");
    assert!(hub.is_manager(manager).await.unwrap());
    assert_eq!(manager.rules.as_deref(), Some("Hand out the work."));
    let sent = crate::db_file(dir.path());
    let sent = sent.query_row("SELECT SUM(sent) FROM exchanges", [], |r| {
        r.get::<_, i64>(0)
    });
    assert_eq!(sent.unwrap(), 2);
}

async fn fixture_modes(hub: &HubRef, project: ProjectId) {
    for (agent, mode, title) in [
        (AgentKind::Codex, "agent", "a codex thread in auto review"),
        (
            AgentKind::Opencode,
            "docs",
            "an opencode thread in a custom agent",
        ),
    ] {
        let mut t = thread_row(project, None, title, None);
        t.agent = agent;
        t.settings = AgentSettings {
            permission_mode: Some(mode.into()),
            ..Default::default()
        };
        hub.db().insert_thread(&t).await.unwrap();
    }
    hub.set_pick(
        AgentKind::Opencode,
        &AgentSettings {
            permission_mode: Some("docs".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

async fn modes_by_title(hub: &HubRef) -> Vec<(String, Option<String>)> {
    let mut all: Vec<(String, Option<String>)> = hub
        .db()
        .threads()
        .await
        .unwrap()
        .into_iter()
        .filter(|t| (1_764_100_000_000..1_764_100_000_100).contains(&t.created_at))
        .map(|t| (t.title, t.settings.permission_mode))
        .collect();
    all.sort();
    all
}

#[tokio::test]
async fn stored_modes_move_onto_ones_their_harness_offers() {
    let dir = fixture_of("corra-v59.db");
    let hub = migrate(dir.path()).await;
    let want: Vec<(String, Option<String>)> = [
        ("a claude thread in plan", "plan"),
        ("a claude thread with codex's read-only", "default"),
        (
            "a claude thread with codex's workspace access",
            "acceptEdits",
        ),
        ("a codex thread with claude's accept edits", "read-only"),
        ("a codex thread with claude's auto", "agent"),
        ("a codex thread with no mode", "agent"),
        ("a codex thread with workspace access", "workspace-write"),
        ("an antigravity thread with opencode's build", "acceptEdits"),
        ("an opencode thread in a custom docs agent", "docs"),
        ("an opencode thread with claude's default", "build"),
    ]
    .into_iter()
    .map(|(t, m)| (t.to_string(), Some(m.to_string())))
    .collect();
    assert_eq!(modes_by_title(&hub).await, want);
    let picks = hub.picks().await;
    assert_eq!(picks.len(), 4);
    assert!(picks.iter().all(|p| p.settings.permission_mode.is_none()));
}
