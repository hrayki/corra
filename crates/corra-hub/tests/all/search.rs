use corra_hub::hub::{HubRef, NewProject};
use corra_hub::search::{Ask, FoundThreads, search};
use corra_proto::app::{AppCall, Searched, Speaker};
use corra_proto::*;
use serde_json::{Value, json};

async fn hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn project(hub: &HubRef, name: &str) -> ProjectId {
    hub.create_project(NewProject {
        name: name.into(),
        ..Default::default()
    })
    .await
    .unwrap()
    .id
}

async fn thread(hub: &HubRef, project: ProjectId, title: &str) -> ThreadId {
    let id = new_id();
    let now = now_ms();
    hub.db()
        .insert_thread(&Thread {
            id,
            project,
            title: title.into(),
            agent: AgentKind::Claude,
            machine: None,
            session_id: Some(id.to_string()),
            cwd: "~".into(),
            settings: AgentSettings::default(),
            status: ThreadStatus::Idle,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            nested: false,
            worktree: None,
        })
        .await
        .unwrap();
    id
}

async fn add_at(hub: &HubRef, thread: ThreadId, ts: i64, event: Value) -> i64 {
    let event: Event = serde_json::from_value(event).unwrap();
    hub.append(thread, None, ts, event).await.unwrap();
    hub.db().thread(thread).await.unwrap().unwrap().last_seq
}

async fn add(hub: &HubRef, thread: ThreadId, event: Value) -> i64 {
    add_at(hub, thread, now_ms(), event).await
}

fn asks(turn: &str, text: &str) -> Value {
    json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": text }] })
}

fn item(turn: &str, id: &str, body: Value) -> Value {
    let mut item = body;
    item["id"] = json!(id);
    json!({ "kind": "item_completed", "turn": turn, "item": item })
}

fn says(turn: &str, text: &str) -> Value {
    item(
        turn,
        &new_id().to_string(),
        json!({ "type": "agent_message", "text": text }),
    )
}

async fn turn(hub: &HubRef, thread: ThreadId, ask: &str, answer: &str) -> (i64, i64) {
    let id = new_id().to_string();
    let asked = add(hub, thread, asks(&id, ask)).await;
    let echo = json!({ "type": "user_message", "content": [{ "type": "text", "text": ask }] });
    add(hub, thread, item(&id, &format!("{id}:input"), echo)).await;
    let answered = add(hub, thread, says(&id, answer)).await;
    add(
        hub,
        thread,
        json!({ "kind": "turn_completed", "turn": id, "outcome": "completed" }),
    )
    .await;
    (asked, answered)
}

async fn find(hub: &HubRef, query: &str) -> Searched {
    let answer = corra_hub::calls::exec_call(
        hub,
        AppCall::Search {
            query: query.into(),
        },
    )
    .await
    .unwrap();
    serde_json::from_value(answer).unwrap()
}

fn hits(found: &Searched) -> Vec<(ThreadId, i64)> {
    found
        .threads
        .iter()
        .flat_map(|t| t.hits.iter().map(|h| (t.thread, h.seq)))
        .collect()
}

#[tokio::test]
async fn a_topic_is_found_from_words_that_were_not_the_ones_used() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let talks = [
        (
            "Nightly copies",
            "Can we restore the database from last night's backup?",
            "The bucket keeps thirty backups. Restoring one takes about a minute.",
        ),
        (
            "Picker polish",
            "The colour picker jumps when I open it on my phone",
            "Fixed: the picker's height was only known after its swatches loaded.",
        ),
        (
            "Slow start",
            "Why does the first page take so long to load?",
            "Two requests wait for each other. `loadProfile` now runs beside `load_settings`.",
        ),
        (
            "Sauvegardes",
            "Où sont gardées les sauvegardes chiffrées ?",
            "Elles sont dans le compartiment, sous `archives/2026`.",
        ),
        (
            "Lagerbestand",
            "Die Prüfung der Bestände schlägt nachts fehl",
            "Die Straße in der Adresse war zu lang für das Feld.",
        ),
        (
            "検索",
            "検索結果の並び順を新しい順にしたい",
            "並び順を日付で決めるようにしました。",
        ),
        (
            "بحث",
            "كيف نبحث في المحادثات القديمة؟",
            "أضفت فهرسًا للكلمات في قاعدة البيانات.",
        ),
        (
            "Import job",
            "The importer in crates/shop/src/import.rs drops rows",
            "`parseRow` returned early on an empty `sku_code`.",
        ),
        (
            "Weekly report",
            "Send the weekly report on Mondays",
            "The report now goes out at eight on Mondays.",
        ),
        (
            "Напоминания",
            "Напоминания приходят дважды",
            "Два планировщика отправляли одно и то же напоминание.",
        ),
    ];
    let mut ids = vec![];
    for (title, ask, answer) in talks {
        let t = thread(&hub, p, title).await;
        turn(&hub, t, ask, answer).await;
        ids.push((title, t));
    }
    for (query, wanted) in [
        ("restore backup", "Nightly copies"),
        ("backups restored database", "Nightly copies"),
        ("databse backup", "Nightly copies"),
        ("back up restore", "Nightly copies"),
        ("restor", "Nightly copies"),
        ("phone color picker jumping", "Picker polish"),
        ("load profile", "Slow start"),
        ("loadprofile", "Slow start"),
        ("load_settings", "Slow start"),
        ("loadSettings", "Slow start"),
        ("sauvegarde chiffree", "Sauvegardes"),
        ("prufung bestand", "Lagerbestand"),
        ("strasse adresse", "Lagerbestand"),
        ("並び順", "検索"),
        ("محادثة قديمة", "بحث"),
        ("shop/src/import.rs", "Import job"),
        ("sku code empty", "Import job"),
        ("weekly reports monday", "Weekly report"),
        ("reprot weekly", "Weekly report"),
        ("напоминание", "Напоминания"),
    ] {
        let found = find(&hub, query).await;
        let first = found.threads.first().map(|t| t.thread);
        let title = ids.iter().find(|i| Some(i.1) == first).map(|i| i.0);
        assert_eq!(title, Some(wanted), "searching for {query:?}");
    }
    assert!(find(&hub, "zeppelin").await.threads.is_empty());
    assert!(find(&hub, "\"' OR *) -").await.threads.is_empty());
}

#[tokio::test]
async fn the_closest_newest_and_the_users_own_words_come_first() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let day = 86_400_000;
    let scattered = thread(&hub, p, "One").await;
    let filler = "and then we looked at several other things for a while ".repeat(8);
    turn(
        &hub,
        scattered,
        "Hello",
        &format!("The invoice came. {filler} The currency was fine."),
    )
    .await;
    let close = thread(&hub, p, "Two").await;
    turn(&hub, close, "Hello", "The invoice currency is wrong.").await;
    let found = find(&hub, "invoice currency").await;
    assert_eq!(
        found.threads[0].thread, close,
        "words said together should win"
    );

    let old = thread(&hub, p, "Three").await;
    add_at(
        &hub,
        old,
        now_ms() - 200 * day,
        says("a", "The lighthouse audit passed."),
    )
    .await;
    let new = thread(&hub, p, "Four").await;
    add(&hub, new, says("a", "The lighthouse audit passed.")).await;
    assert_eq!(find(&hub, "lighthouse audit").await.threads[0].thread, new);

    let mine = thread(&hub, p, "Five").await;
    turn(&hub, mine, "Try the harbor idea again", "Sure.").await;
    let theirs = thread(&hub, p, "Six").await;
    turn(&hub, theirs, "Go on", "Try the harbor idea again").await;
    let found = find(&hub, "harbor idea").await;
    assert_eq!(found.threads[0].thread, mine);
    assert_eq!(found.threads[0].hits[0].who, Speaker::User);
    assert_eq!(found.threads[1].hits[0].who, Speaker::Agent);
}

#[tokio::test]
async fn a_word_still_being_typed_keeps_finding_the_words_it_begins() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let whole = thread(&hub, p, "One").await;
    turn(&hub, whole, "We go back tomorrow", "Good.").await;
    let begun: Vec<ThreadId> = {
        let mut ids = vec![];
        for i in 0..12 {
            let t = thread(&hub, p, &format!("Copy {i}")).await;
            turn(&hub, t, "Is there a backup?", "Yes.").await;
            ids.push(t);
        }
        ids
    };
    let found = find(&hub, "back").await;
    assert_eq!(found.threads[0].thread, whole);
    for t in begun {
        assert!(found.threads.iter().any(|f| f.thread == t), "{found:?}");
    }
}

#[tokio::test]
async fn words_nearly_every_message_holds_are_not_marked() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let common = thread(&hub, p, "Common").await;
    let said: Vec<StoredEvent> = (1..=30_000)
        .map(|seq| StoredEvent {
            seq,
            ts: 1,
            event: serde_json::from_value(says("a", "the")).unwrap(),
        })
        .collect();
    hub.db().insert_imported_events(common, said).await.unwrap();
    hub.index_messages().await.unwrap();
    let t = thread(&hub, p, "Rare").await;
    turn(&hub, t, "Restore the backup, then the disk", "Yes.").await;
    let found = find(&hub, "restore the backup").await;
    assert_eq!(found.threads[0].thread, t);
    let marked: Vec<&str> = found.threads[0].hits[0]
        .context
        .iter()
        .filter(|p| p.marked)
        .map(|p| p.text.as_str())
        .collect();
    assert_eq!(marked, ["Restore", "backup"]);
}

#[tokio::test]
async fn only_what_people_and_agents_said_is_found_and_each_message_once() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let t = thread(&hub, p, "Child").await;
    let (asked, _) = turn(&hub, t, "Look into the walrus", "Looking.").await;
    let id = new_id().to_string();
    add(
        &hub,
        t,
        asks(&id, "[corra] The thread \"walrus\" finished its turn."),
    )
    .await;
    add(
        &hub,
        t,
        item(
            &id,
            "r1",
            json!({ "type": "reasoning", "text": "walrus thought" }),
        ),
    )
    .await;
    add(&hub, t, item(&id, "t1", json!({
        "type": "tool_call", "name": "Bash", "input": { "command": "grep walrus" }, "status": "completed",
        "output": { "text": "walrus.rs", "is_error": false },
    }))).await;
    add(
        &hub,
        t,
        item(
            &id,
            "s1",
            json!({ "type": "agent_message", "text": "walrus from a subagent", "parent": "t1" }),
        ),
    )
    .await;
    turn(
        &hub,
        t,
        "/compact keep the walrus",
        "Summary: we looked into the walrus.",
    )
    .await;
    let late = new_id().to_string();
    let content = json!([{ "type": "text", "text": "and the walrus tusks" }]);
    add(
        &hub,
        t,
        item(
            &id,
            &format!("{late}:input"),
            json!({ "type": "user_message", "content": content }),
        ),
    )
    .await;
    let own = add(&hub, t, asks(&late, "and the walrus tusks")).await;

    let found = find(&hub, "walrus").await;
    let mut seqs = hits(&found);
    seqs.sort_unstable();
    assert_eq!(seqs, [(t, asked), (t, own)]);
}

fn words_kept(dir: &std::path::Path) -> (i64, i64) {
    let c = rusqlite::Connection::open(dir.join("corra.db")).unwrap();
    let count = |sql: &str| c.query_row(sql, [], |r| r.get(0)).unwrap();
    (
        count("SELECT COUNT(*) FROM search_words"),
        count("SELECT COUNT(*) FROM search_vocab WHERE term LIKE 'okapi%'"),
    )
}

#[tokio::test]
async fn the_index_follows_rewinds_forks_and_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let t = thread(&hub, p, "Zoo").await;
    let kept = turn(&hub, t, "Feed the okapi", "Fed.").await;
    let dropped = turn(&hub, t, "Wash the okapi", "Washed the okapi.").await;
    assert_eq!(hits(&find(&hub, "wash okapi").await)[0], (t, dropped.0));

    hub.db()
        .delete_events_after(t, dropped.0 - 1)
        .await
        .unwrap();
    assert_eq!(hits(&find(&hub, "okapi").await), [(t, kept.0)]);
    assert_eq!(
        words_kept(dir.path()).0,
        2,
        "rewound messages stayed indexed"
    );
    let again = turn(&hub, t, "Brush it", "Brushed the okapi.").await;
    let mut seqs = hits(&find(&hub, "okapi").await);
    seqs.sort_unstable();
    assert_eq!(seqs, [(t, kept.0), (t, again.1)]);

    let fork = thread(&hub, p, "Zoo (fork)").await;
    hub.db().copy_events(t, fork, kept.1).await.unwrap();
    hub.index_messages().await.unwrap();
    let found = find(&hub, "feed okapi").await;
    assert!(hits(&found).contains(&(fork, kept.0)), "{found:?}");

    for gone in [t, fork] {
        hub.db().delete_thread(gone).await.unwrap();
    }
    assert!(find(&hub, "okapi").await.threads.is_empty());
    hub.tidy_search().await.unwrap();
    assert_eq!(
        words_kept(dir.path()),
        (0, 0),
        "a deleted thread left words behind"
    );
}

#[tokio::test]
async fn messages_from_before_the_index_are_found_once_it_catches_up_and_results_say_so_until_then()
{
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let t = thread(&hub, p, "Long").await;
    let filler: Event = serde_json::from_value(
        json!({ "kind": "notice", "level": "info", "text": "x".repeat(4000) }),
    )
    .unwrap();
    let first = turn(&hub, t, "The narwhal plan", "Noted.").await;
    let behind = |c: &rusqlite::Connection| {
        c.execute_batch(
            "INSERT INTO search_words(search_words) VALUES ('delete-all'); UPDATE search_threads SET indexed_to = 0;",
        )
        .unwrap();
    };
    let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    behind(&c);
    let found = find(&hub, "narwhal").await;
    assert!(found.threads.is_empty());
    assert_eq!(found.indexed, Some(0));
    let during = turn(&hub, t, "Another narwhal", "Noted.").await;
    hub.index_messages().await.unwrap();
    let found = find(&hub, "narwhal").await;
    let mut seqs = hits(&found);
    seqs.sort_unstable();
    assert_eq!(seqs, [(t, first.0), (t, during.0)]);
    assert_eq!(found.indexed, None);

    behind(&c);
    let batch = corra_hub::search::index::next_batches(&c)
        .unwrap()
        .remove(0);
    hub.db().delete_events_after(t, during.0 - 1).await.unwrap();
    let mut writer = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    let tx = writer.transaction().unwrap();
    assert!(
        !corra_hub::search::index::keep(&tx, &batch).unwrap(),
        "words read before a rewind were kept after it"
    );
    tx.commit().unwrap();
    hub.append(t, None, 1, filler).await.unwrap();
    hub.index_messages().await.unwrap();
    assert_eq!(hits(&find(&hub, "narwhal").await), [(t, first.0)]);
}

#[tokio::test]
async fn an_unreadable_event_or_a_broken_index_never_holds_up_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let t = thread(&hub, p, "Torn").await;
    let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    let id = new_id().to_string();
    add(&hub, t, asks(&id, "torn")).await;
    c.execute("UPDATE events SET data = '{\"kind' WHERE seq = 1", [])
        .unwrap();
    let echo =
        json!({ "type": "user_message", "content": [{ "type": "text", "text": "the pangolin" }] });
    let kept = add(&hub, t, item(&id, &format!("{id}:input"), echo)).await;
    assert_eq!(hits(&find(&hub, "pangolin").await), [(t, kept)]);

    c.execute_batch("ALTER TABLE search_words RENAME TO search_words_away")
        .unwrap();
    let later = add(&hub, t, says(&id, "A second pangolin")).await;
    c.execute_batch("ALTER TABLE search_words_away RENAME TO search_words")
        .unwrap();
    hub.index_messages().await.unwrap();
    let mut seqs = hits(&find(&hub, "pangolin").await);
    seqs.sort_unstable();
    assert_eq!(seqs, [(t, kept), (t, later)]);
}

#[tokio::test]
async fn no_text_breaks_a_search() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let caller = thread(&hub, p, "Caller").await;
    let ahead = |space: &str, n: usize| {
        let fillers = [
            "🙂",
            "e\u{301}",
            "漢字の本",
            "ไทย",
            "word",
            "بَحث",
            "👩\u{200d}👧",
        ];
        let filler = |i: usize| format!("{}{space}", fillers[i % fillers.len()]);
        (0..n).map(filler).collect::<String>()
    };
    let mut asked = vec![];
    for (space, i) in ["\u{3000}", "\u{a0}", "\u{202f}", "\u{2003}", "\u{85}"]
        .into_iter()
        .zip(0_u8..)
    {
        let t = thread(&hub, p, &format!("{space}Torn{space}")).await;
        for n in 0..14_u8 {
            let letters = [b'a' + i, b'a' + n].map(char::from);
            let word = format!("pangolin{}", String::from_iter(letters));
            let text = format!(
                "{}{word}{space}{}",
                ahead(space, n.into()),
                ahead(space, 200)
            );
            turn(&hub, t, &text, "Yes.").await;
            asked.push((t, word));
        }
    }
    for (t, word) in &asked {
        assert_eq!(find(&hub, word).await.threads[0].thread, *t, "{word}");
        let input = json!({ "query": word });
        let found = corra_hub::tools::call(&hub, new_id(), caller, "t", "threads.search", input)
            .await
            .unwrap();
        assert_eq!(found["threads"][0]["id"], t.to_string(), "{word}");
    }
    let odd = [
        "\u{3000}",
        "🙂🙂",
        "e\u{301}",
        "\u{301}\u{301}",
        "漢",
        "字の",
        "ไ",
        "_",
        "__a__",
        "ß",
        "\u{0}",
        "\"",
        "a\u{3000}b",
    ];
    for query in odd {
        find(&hub, query).await;
    }
    for long in [
        "a".repeat(100_000),
        "漢".repeat(30_000),
        "aB1_".repeat(20_000),
        "ab ".repeat(30_000),
    ] {
        let t = thread(&hub, p, "Long").await;
        turn(&hub, t, &format!("{long} armadillo"), &long).await;
        assert_eq!(find(&hub, "armadillo").await.threads[0].thread, t);
        find(&hub, &long).await;
        hub.db().delete_thread(t).await.unwrap();
    }
    let most = json!({ "query": "pangolin", "page": u64::MAX, "since": "9999-12-31", "until": "-009999-01-01" });
    let call = corra_hub::tools::call(&hub, new_id(), caller, "t", "threads.search", most).await;
    assert!(!format!("{call:?}").contains("panic"), "{call:?}");
}

#[tokio::test]
async fn a_thread_started_by_another_before_senders_were_kept_says_so_of_its_first_message() {
    let dir = super::schema::fixture_of("corra-v66.db");
    let hub = super::schema::migrate(dir.path()).await;
    hub.index_messages().await.unwrap();
    let threads = hub.db().threads().await.unwrap();
    let found = find(&hub, "build it").await;
    let who = |started: bool| -> Vec<Speaker> {
        let of = |id: ThreadId| threads.iter().find(|t| t.id == id).unwrap();
        found
            .threads
            .iter()
            .filter(|t| of(t.thread).started_by.is_some() == started)
            .flat_map(|t| t.hits.iter().map(|h| h.who))
            .filter(|w| *w != Speaker::Agent)
            .collect()
    };
    assert_eq!(who(true), [Speaker::Thread]);
    assert!(!who(false).contains(&Speaker::Thread));
}

async fn search_as_if(
    hub: &HubRef,
    dir: &std::path::Path,
    hidden: &[ThreadId],
    query: &str,
) -> FoundThreads {
    let mut among = hub.db().threads().await.unwrap();
    among.retain(|t| !hidden.contains(&t.id));
    let c = rusqlite::Connection::open(dir.join("corra.db")).unwrap();
    search(
        &c,
        &among,
        &Ask {
            query: query.into(),
            page: 1,
            per_page: 1,
            hits: 3,
            room: 200,
            now: 2_000_000_000_000,
            ..Default::default()
        },
    )
    .unwrap()
}

#[tokio::test]
async fn a_thread_that_may_not_be_read_leaves_no_trace_in_results() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = project(&hub, "orchard").await;
    let open = [thread(&hub, p, "A").await, thread(&hub, p, "B").await];
    turn(&hub, open[0], "The telescope arrived", "Good.").await;
    turn(
        &hub,
        open[1],
        "Clean the telescope lens",
        "Cleaned the lens.",
    )
    .await;
    turn(&hub, open[1], "Tune the harpsicords", "Tuned.").await;
    let secret = thread(&hub, p, "Telescope telescoping").await;
    turn(&hub, secret, "The harpsichord is a decoy", "Yes.").await;
    for _ in 0..12 {
        turn(
            &hub,
            secret,
            "The telescope code is in the xylophone",
            "A telescope, a lens, a xylophone.",
        )
        .await;
    }
    let queries = [
        "telescope",
        "telescope lens",
        "xylophone",
        "xylophome",
        "xylo",
        "telescoping lens",
        "harpsichordd",
    ];
    let mut hidden = vec![];
    for q in queries {
        hidden.push(search_as_if(&hub, dir.path(), &[secret], q).await);
    }
    assert!(hidden[2].threads.is_empty() && hidden[2].pages == 0);
    assert_eq!(hidden[0].pages, 2);
    hub.db().delete_thread(secret).await.unwrap();
    hub.tidy_search().await.unwrap();
    for (q, hidden) in queries.iter().zip(hidden) {
        assert_eq!(
            hidden,
            search_as_if(&hub, dir.path(), &[], q).await,
            "searching for {q:?}"
        );
    }
}

#[tokio::test]
async fn agents_page_and_filter_results_and_open_them_with_threads_read() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (orchard, harbor) = (
        project(&hub, "orchard").await,
        project(&hub, "harbor").await,
    );
    let caller = thread(&hub, orchard, "Caller").await;
    let t = thread(&hub, orchard, "Tides").await;
    turn(&hub, t, "When is the tide lowest?", "At noon.").await;
    turn(&hub, t, "/compact", "Compacted.").await;
    turn(&hub, t, "And tomorrow?", "At one.").await;
    for i in 0..11 {
        let other = thread(&hub, harbor, &format!("Boat {i}")).await;
        add_at(
            &hub,
            other,
            1_700_000_000_000,
            says("a", "Wait for the tide."),
        )
        .await;
    }
    let call = |action: &'static str, input: Value| {
        let hub = hub.clone();
        async move { corra_hub::tools::call(&hub, new_id(), caller, "t", action, input).await }
    };
    let found = call(
        "threads.search",
        json!({ "query": "lowest tide", "project": "orchard" }),
    )
    .await
    .unwrap();
    let one = &found["threads"][0];
    assert_eq!(one["id"], t.to_string());
    assert_eq!(one["project"], "orchard");
    let hit = &one["matches"][0];
    assert_eq!(hit["said_by"], "user");
    assert_eq!(hit["text"], "When is the tide lowest?");
    let read = call(
        "threads.read",
        json!({ "thread": one["id"], "turn": hit["turn"] }),
    )
    .await
    .unwrap();
    assert_eq!(read["asked"], "When is the tide lowest?");

    let mut seen = std::collections::HashSet::new();
    for page in [1, 2] {
        let found = call("threads.search", json!({ "query": "tide", "page": page }))
            .await
            .unwrap();
        assert_eq!(found["pages"], 2);
        for one in found["threads"].as_array().unwrap() {
            assert!(seen.insert(one["id"].to_string()), "{one} came twice");
        }
    }
    assert_eq!(seen.len(), 12);
    let old = call(
        "threads.search",
        json!({ "query": "tide", "until": "2023-11-14" }),
    )
    .await
    .unwrap();
    assert_eq!(old["threads"].as_array().unwrap().len(), 10);
    let none = call(
        "threads.search",
        json!({ "query": "tide", "until": "2023-11-13" }),
    )
    .await
    .unwrap();
    assert_eq!(none["threads"], json!([]));
    let new = call(
        "threads.search",
        json!({ "query": "tide", "since": "2024-01-01" }),
    )
    .await
    .unwrap();
    assert_eq!(new["threads"].as_array().unwrap().len(), 1);
}
