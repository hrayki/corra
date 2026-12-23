use super::*;

const LONG: Duration = Duration::from_secs(60);

type Setup = fn(&Place, &Pulls);

struct Place {
    dir: tempfile::TempDir,
}

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn text(input: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: input.into() }]
}

fn repo(name: &str) -> Repo {
    Repo {
        name: name.into(),
        github: Some(format!("acme/{name}")),
    }
}

impl Place {
    fn new() -> Place {
        let place = Place {
            dir: tempfile::tempdir().unwrap(),
        };
        let teammate = place.teammate();
        std::fs::create_dir_all(&teammate).unwrap();
        std::fs::create_dir_all(place.root()).unwrap();
        sh(
            place.dir.path(),
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        sh(&teammate, &["init", "-q", "-b", "main"]);
        sh(&teammate, &["remote", "add", "origin", "../origin.git"]);
        place.push("a.txt", "one\n");
        sh(&place.root(), &["clone", "-q", "../origin.git", "app"]);
        place
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("project")
    }

    fn app(&self) -> PathBuf {
        self.root().join("app")
    }

    fn teammate(&self) -> PathBuf {
        self.dir.path().join("teammate")
    }

    fn push(&self, file: &str, content: &str) {
        let at = self.teammate();
        std::fs::write(at.join(file), content).unwrap();
        sh(&at, &["add", "-A", "-f"]);
        sh(&at, &["commit", "-q", "-m", file]);
        sh(&at, &["push", "-q", "-u", "origin", "HEAD"]);
    }

    fn head(&self) -> String {
        sh(&self.app(), &["rev-parse", "HEAD"])
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.app().join(file)).unwrap()
    }

    fn joins(&self, pulls: &Pulls, ours: bool) -> (ThreadId, Baseline) {
        let thread = corra_proto::new_id();
        let baseline = Baseline::default();
        let at = Workplace {
            root: self.root(),
            repos: vec![repo("app")],
            baseline: baseline.clone(),
            ours,
        };
        pulls.join(thread, at);
        (thread, baseline)
    }
}

fn pulls() -> Pulls {
    Pulls::new("", None, LONG)
}

async fn hears(pulls: &Pulls, thread: ThreadId) -> Option<String> {
    pulls.begin(thread, &text("hi")).await.map(|t| t.text)
}

#[tokio::test]
async fn a_message_finds_the_branch_moved_to_what_others_pushed() {
    let place = Place::new();
    std::fs::write(place.app().join("notes.md"), "mine\n").unwrap();
    let pulls = pulls();
    let (thread, _) = place.joins(&pulls, true);
    assert_eq!(hears(&pulls, thread).await, None);

    place.push("a.txt", "two\n");
    place.push("b.txt", "new\n");
    let old = sh(&place.app(), &["rev-parse", "--short", "HEAD"]);
    let new = sh(&place.teammate(), &["rev-parse", "--short", "HEAD"]);
    pulls.in_turn(thread, false);
    assert_eq!(hears(&pulls, thread).await, None, "fetched a moment ago");

    let later = self::pulls();
    let (thread, _) = place.joins(&later, true);
    assert_eq!(
        hears(&later, thread).await,
        Some(format!(
            "Corra pulled 2 commits into main in app: {old} → {new}."
        ))
    );
    assert_eq!(place.read("a.txt"), "two\n");
    assert_eq!(place.read("notes.md"), "mine\n");
}

#[tokio::test]
async fn a_branch_corra_must_not_move_stays_and_the_agent_hears_why() {
    let cases: [(&str, bool, Setup, &str); 8] = [
        (
            "changed",
            true,
            |p, _| std::fs::write(p.app().join("a.txt"), "mine\n").unwrap(),
            "main in app is 1 commit behind origin/main. Corra left it there because it has uncommitted changes.",
        ),
        (
            "untracked in the way",
            true,
            |p, _| std::fs::write(p.app().join("b.txt"), "mine\n").unwrap(),
            "main in app is 1 commit behind origin/main. Corra left it there because files git doesn't track are in the way.",
        ),
        (
            "ignored in the way",
            true,
            |p, _| {
                std::fs::write(p.app().join(".git/info/exclude"), "b.txt\n").unwrap();
                std::fs::write(p.app().join("b.txt"), "mine\n").unwrap();
            },
            "main in app is 1 commit behind origin/main. Corra left it there because files git doesn't track are in the way.",
        ),
        (
            "diverged",
            true,
            |p, _| {
                std::fs::write(p.app().join("c.txt"), "mine\n").unwrap();
                sh(&p.app(), &["add", "-A"]);
                sh(&p.app(), &["commit", "-q", "-m", "mine"]);
            },
            "main in app is 1 commit behind origin/main and 1 ahead. Corra left it there because it has commits of its own.",
        ),
        (
            "merging",
            true,
            |p, _| {
                let head = p.head();
                std::fs::write(p.app().join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
            },
            "main in app is 1 commit behind origin/main. Corra left it there because a merge is in progress.",
        ),
        (
            "bisecting",
            true,
            |p, _| {
                sh(&p.app(), &["bisect", "start"]);
            },
            "main in app is 1 commit behind origin/main. Corra left it there because a bisect is in progress.",
        ),
        (
            "someone else's turn",
            true,
            |p, pulls| {
                let (other, _) = p.joins(pulls, true);
                pulls.in_turn(other, true);
            },
            "main in app is 1 commit behind origin/main. Corra left it there because another thread is working in this folder.",
        ),
        (
            "a paired computer",
            false,
            |_, _| {},
            "main in app is 1 commit behind origin/main. Corra left it there because it only fetches on a paired computer.",
        ),
    ];
    for (name, ours, setup, line) in cases {
        let place = Place::new();
        let pulls = pulls();
        setup(&place, &pulls);
        place.push("b.txt", "theirs\n");
        let before = (place.head(), sh(&place.app(), &["status", "--porcelain"]));
        let (thread, _) = place.joins(&pulls, ours);
        assert_eq!(hears(&pulls, thread).await.as_deref(), Some(line), "{name}");
        let after = (place.head(), sh(&place.app(), &["status", "--porcelain"]));
        assert_eq!(after, before, "{name}");
    }
}

#[tokio::test]
async fn nothing_moves_and_nothing_is_said_without_a_branch_behind_its_upstream() {
    let cases: [(&str, Setup); 4] = [
        ("detached", |p, _| {
            sh(&p.app(), &["checkout", "-q", "--detach"]);
        }),
        ("no upstream", |p, _| {
            sh(&p.app(), &["branch", "--unset-upstream"]);
        }),
        ("a local upstream", |p, _| {
            sh(
                &p.app(),
                &["checkout", "-q", "-b", "topic", "--track", "main"],
            );
        }),
        ("a deleted upstream", |p, _| {
            sh(&p.app(), &["config", "fetch.prune", "true"]);
            sh(&p.teammate(), &["push", "-q", "origin", "HEAD:topic"]);
            sh(&p.app(), &["fetch", "-q"]);
            sh(&p.app(), &["checkout", "-q", "topic"]);
            sh(&p.teammate(), &["push", "-q", "origin", ":topic"]);
        }),
    ];
    for (name, setup) in cases {
        let place = Place::new();
        let pulls = pulls();
        setup(&place, &pulls);
        place.push("b.txt", "theirs\n");
        let before = place.head();
        let (thread, _) = place.joins(&pulls, true);
        assert_eq!(hears(&pulls, thread).await, None, "{name}");
        assert_eq!(place.head(), before, "{name}");
    }
}

#[tokio::test]
async fn a_shallow_clone_moves_forward_too() {
    let place = Place::new();
    place.push("a.txt", "two\n");
    std::fs::remove_dir_all(place.app()).unwrap();
    let origin = format!("file://{}", place.dir.path().join("origin.git").display());
    sh(&place.root(), &["clone", "-q", "--depth=1", &origin, "app"]);
    place.push("a.txt", "three\n");
    let pulls = pulls();
    let (thread, _) = place.joins(&pulls, true);
    assert!(
        hears(&pulls, thread)
            .await
            .unwrap()
            .contains("pulled 1 commit")
    );
    assert_eq!(place.read("a.txt"), "three\n");
}

#[tokio::test]
async fn turns_no_message_starts_and_repos_out_of_the_project_fetch_nothing() {
    let place = Place::new();
    place.push("b.txt", "theirs\n");
    let pulls = pulls();
    let (thread, _) = place.joins(&pulls, true);
    for said in [
        "/compact",
        "[corra] Reminder: look",
        corra_core::notes::CONTINUE,
    ] {
        assert_eq!(pulls.begin(thread, &text(said)).await, None, "{said}");
        assert!(!pulls.starts_turn(thread), "{said}");
        pulls.in_turn(thread, false);
    }
    pulls.project_repos(thread, &[repo("other")]);
    assert_eq!(hears(&pulls, thread).await, None);
    assert_eq!(
        sh(&place.app(), &["rev-parse", "origin/main"]),
        place.head(),
        "something was fetched"
    );
}

#[tokio::test]
async fn a_fetch_that_hangs_lets_the_turn_go_and_finishes_by_itself() {
    let place = Place::new();
    place.push("b.txt", "theirs\n");
    let gate = place.dir.path().join("gate");
    crate::testing::fifo(&gate);
    let slow = place.dir.path().join("slow-upload-pack");
    let script = format!(
        "#!/bin/sh\ncat '{}'\nexec git-upload-pack \"$@\"\n",
        gate.display()
    );
    std::fs::write(&slow, script).unwrap();
    std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let slow = format!("PATH=\"$(git --exec-path):$PATH\" {}", slow.display());
    sh(&place.app(), &["config", "remote.origin.uploadpack", &slow]);

    let pulls = Pulls::new("", None, Duration::ZERO);
    let (thread, _) = place.joins(&pulls, true);
    assert_eq!(hears(&pulls, thread).await, None);

    let mut fetch = pulls
        .fetches
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert!(!*fetch.done.borrow());
    std::fs::write(&gate, "").unwrap();
    fetch.done.wait_for(|done| *done).await.unwrap();
    pulls.in_turn(thread, false);
    assert!(
        hears(&pulls, thread)
            .await
            .unwrap()
            .contains("pulled 1 commit")
    );
}

#[tokio::test]
async fn a_refused_fetch_through_the_proxy_names_its_thread_and_the_turn_goes_on() {
    let place = Place::new();
    let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let hub = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let header = |name: &str| {
            let value = req.headers().get(name)?;
            Some(value.to_str().ok()?.to_string())
        };
        tx.send((header("x-corra-thread"), header("authorization")))
            .unwrap();
        async { axum::http::StatusCode::FORBIDDEN }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_url = format!("http://{}", listener.local_addr().unwrap());
    let served = tokio::spawn(async move { axum::serve(listener, hub).await });
    let token = crate::git_proxy::Token::new("cg_live".to_string().into());
    let proxy = crate::git_proxy::GitProxy::start(hub_url.clone(), token)
        .await
        .unwrap();
    let origin = format!("{hub_url}/git/acme/app.git");
    sh(&place.app(), &["remote", "set-url", "origin", &origin]);

    let pulls = Pulls::new(&hub_url, Some(proxy.url()), LONG);
    let (thread, _) = place.joins(&pulls, true);
    assert_eq!(hears(&pulls, thread).await, None);
    assert_eq!(
        asked.recv().await.unwrap(),
        (Some(thread.to_string()), Some("Bearer cg_live".to_string()))
    );
    served.abort();
}

#[tokio::test]
async fn two_threads_that_start_together_share_one_pull() {
    let place = Place::new();
    place.push("b.txt", "theirs\n");
    let pulls = pulls();
    let ((a, _), (b, _)) = (place.joins(&pulls, true), place.joins(&pulls, true));
    let (a, b) = tokio::join!(hears(&pulls, a), hears(&pulls, b));
    assert_eq!([&a, &b].into_iter().flatten().count(), 1, "{a:?} {b:?}");
    assert_eq!(place.read("b.txt"), "theirs\n");
}

#[tokio::test]
async fn two_idle_threads_shown_as_running_before_their_pull_dont_hold_each_other_back() {
    let place = Place::new();
    place.push("b.txt", "theirs\n");
    let pulls = pulls();
    let ((a, _), (b, _)) = (place.joins(&pulls, true), place.joins(&pulls, true));
    for thread in [a, b] {
        assert!(pulls.starts_turn(thread));
        pulls.in_turn(thread, true);
    }
    let (a, b) = tokio::join!(hears(&pulls, a), hears(&pulls, b));
    assert_eq!([&a, &b].into_iter().flatten().count(), 1, "{a:?} {b:?}");
    assert_eq!(place.read("b.txt"), "theirs\n");
}

#[tokio::test]
async fn what_corra_pulled_is_no_agents_change_and_a_rewind_keeps_it() {
    let place = Place::new();
    for file in ["both.txt", "mine.txt"] {
        place.push(file, "start\n");
    }
    sh(&place.app(), &["pull", "-q"]);
    let first = pulls();
    let (thread, baseline) = place.joins(&first, true);
    let (_, idle) = place.joins(&first, true);
    let start = git::snapshot(&place.app()).await.unwrap();
    *baseline.lock().await = vec![("app".into(), start.clone())];
    *idle.lock().await = vec![("app".into(), start)];
    let id = thread.to_string();
    let ends = async |turn: &str, baseline: &Baseline| {
        let mut b = baseline.lock().await;
        let done = git::checkpoint_all(&place.root(), &id, turn, &b).await;
        *b = vec![("app".into(), done[0].after.clone())];
        let files = done[0].files.iter().map(|f| f.path.clone());
        files.collect::<Vec<_>>()
    };

    let write = |file: &str, content: &str| {
        std::fs::write(place.app().join(file), content).unwrap();
    };
    write("both.txt", "agent\n");
    write("mine.txt", "agent\n");
    sh(&place.app(), &["commit", "-qam", "agent"]);
    sh(&place.app(), &["push", "-q"]);
    assert_eq!(ends("t1", &baseline).await, ["both.txt", "mine.txt"]);

    sh(&place.teammate(), &["pull", "-q"]);
    place.push("both.txt", "agent, then a teammate\n");
    place.push("theirs.txt", "teammate\n");
    assert!(hears(&first, thread).await.is_some());
    write("both.txt", "agent again\n");
    write("last.txt", "agent\n");
    assert_eq!(ends("t2", &baseline).await, ["both.txt", "last.txt"]);
    assert_eq!(ends("t3", &idle).await, ["both.txt", "last.txt"]);

    let turns = ["t1".to_string(), "t2".to_string()];
    git::rewind_all(&place.root(), &id, "t1", &turns)
        .await
        .unwrap();
    assert_eq!(place.read("mine.txt"), "start\n");
    assert_eq!(place.read("both.txt"), "agent, then a teammate\n");
    assert_eq!(place.read("theirs.txt"), "teammate\n");
    assert!(!place.app().join("last.txt").exists());
}

#[tokio::test]
async fn a_pull_waits_for_the_checkpoint_of_the_turn_before_it() {
    let place = Place::new();
    place.push("b.txt", "theirs\n");
    let pulls = std::sync::Arc::new(pulls());
    let (thread, baseline) = place.joins(&pulls, true);
    let old = place.head();
    let checkpoint = baseline.lock_owned().await;
    pulls.refresh(&place.root(), &[repo("app")]).await;
    let turn = tokio::spawn({
        let pulls = pulls.clone();
        async move { hears(&pulls, thread).await }
    });
    while pulls.moving.try_lock().is_ok() {
        tokio::task::yield_now().await;
    }
    assert_eq!(place.head(), old);
    drop(checkpoint);
    assert!(turn.await.unwrap().is_some());
    assert_ne!(place.head(), old);
}

#[tokio::test]
async fn a_worktree_starts_from_the_upstream_only_when_the_branch_is_just_behind() {
    let place = Place::new();
    place.push("b.txt", "theirs\n");
    let theirs = sh(&place.teammate(), &["rev-parse", "HEAD"]);
    let old = place.head();
    std::fs::write(place.app().join("a.txt"), "uncommitted\n").unwrap();
    pulls().refresh(&place.root(), &[repo("app")]).await;
    let base = async |name: &str| {
        let dest = place.dir.path().join(name);
        crate::worktree::add(&place.root(), &dest, name)
            .await
            .unwrap();
        sh(&dest.join("app"), &["rev-parse", "HEAD"])
    };
    assert_eq!(base("behind").await, theirs);
    assert_eq!(place.head(), old);
    sh(&place.app(), &["commit", "-qam", "mine"]);
    assert_eq!(base("diverged").await, place.head());
}
