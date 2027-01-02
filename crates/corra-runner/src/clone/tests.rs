use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use corra_proto::Repo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc};

use super::*;
use crate::git::fill;
use crate::testing::exits;

const HALF: usize = 300_000;
const RUNNER: &str = "clone::tests::a_runner_that_only_clones";

struct Served {
    repo: PathBuf,
    halfway: mpsc::UnboundedSender<()>,
    go_on: Semaphore,
}

async fn git_answers(served: &Served, args: &[&str], version: &str, asked: &[u8]) -> Vec<u8> {
    let mut git = Command::new("git")
        .args(["upload-pack", "--stateless-rpc"])
        .args(args)
        .arg(&served.repo)
        .env("GIT_PROTOCOL", version)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    git.stdin.take().unwrap().write_all(asked).await.unwrap();
    let mut said = vec![];
    let mut out = git.stdout.take().unwrap();
    out.read_to_end(&mut said).await.unwrap();
    said
}

fn version(headers: &HeaderMap) -> String {
    let version = headers.get("git-protocol");
    version.map_or("", |v| v.to_str().unwrap()).to_string()
}

struct Hub {
    url: String,
    served: Arc<Served>,
    halfway: mpsc::UnboundedReceiver<()>,
    _repo: tempfile::TempDir,
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

async fn hub(files: usize) -> Hub {
    let repo = tempfile::tempdir().unwrap();
    run(repo.path(), &["init", "-q", "-b", "main"]);
    let mut x = 7u32;
    for n in 0..files {
        let noise: Vec<u8> = (0..HALF)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        std::fs::write(repo.path().join(format!("{n}.bin")), noise).unwrap();
    }
    if files > 0 {
        run(repo.path(), &["add", "."]);
        run(repo.path(), &["commit", "-qm", "first"]);
    }
    let (reached, halfway) = mpsc::unbounded_channel();
    let served = Arc::new(Served {
        repo: repo.path().to_path_buf(),
        halfway: reached,
        go_on: Semaphore::new(0),
    });
    let refs = async |State(served): State<Arc<Served>>, headers: HeaderMap| {
        let mut said = b"001e# service=git-upload-pack\n0000".to_vec();
        let args = ["--http-backend-info-refs"];
        said.extend(git_answers(&served, &args, &version(&headers), b"").await);
        (
            [(
                "content-type",
                "application/x-git-upload-pack-advertisement",
            )],
            said,
        )
    };
    let pack = async |State(served): State<Arc<Served>>, headers: HeaderMap, asked: Bytes| {
        let said = git_answers(&served, &[], &version(&headers), &asked).await;
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let (first, rest) = said.split_at(HALF.min(said.len()));
            let parts = [first, rest].map(Bytes::copy_from_slice);
            for (n, part) in parts.into_iter().enumerate() {
                if n == 1 && !part.is_empty() {
                    served.halfway.send(()).unwrap();
                    served.go_on.acquire().await.unwrap().forget();
                }
                if tx.send(part).await.is_err() {
                    return;
                }
            }
        });
        let body = futures_util::stream::unfold(rx, async |mut rx| {
            let part = rx.recv().await?;
            Some((std::io::Result::Ok(part), rx))
        });
        Response::builder()
            .header("content-type", "application/x-git-upload-pack-result")
            .body(Body::from_stream(body))
            .unwrap()
    };
    let app = axum::Router::new()
        .route("/git/acme/app.git/info/refs", axum::routing::get(refs))
        .route(
            "/git/acme/app.git/git-upload-pack",
            axum::routing::post(pack),
        )
        .with_state(served.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Hub {
        url,
        served,
        halfway,
        _repo: repo,
    }
}

impl Hub {
    fn lets_clones_finish(&self) {
        self.served.go_on.add_permits(1000);
    }

    fn github(&self) -> String {
        format!("{}/git", self.url)
    }

    fn origin(&self) -> String {
        format!("{}/acme/app.git", self.github())
    }

    async fn fill(&self, root: &Path, name: &str) -> Vec<String> {
        fill(root, &self.github(), &repo(name), 1).await
    }
}

fn repo(name: &str) -> [Repo; 1] {
    [Repo {
        name: name.into(),
        github: Some("acme/app".into()),
    }]
}

fn inside(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn hidden_in(folder: &Path) -> Vec<String> {
    let mut names = inside(folder);
    names.retain(|n| n.starts_with(HIDDEN));
    names
}

fn using(folder: &Path) -> Vec<i32> {
    let processes = std::fs::read_dir("/proc").unwrap().flatten();
    let pids = processes.filter_map(|p| p.file_name().to_str()?.parse().ok());
    let me = std::process::id() as i32;
    pids.filter(|pid| *pid != me)
        .filter(|pid| {
            let said = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let open = std::fs::read_dir(format!("/proc/{pid}/fd"));
            let mut open = open.into_iter().flatten().flatten();
            let inside =
                |link: PathBuf| std::fs::read_link(link).is_ok_and(|to| to.starts_with(folder));
            String::from_utf8_lossy(&said).contains(folder.to_str().unwrap())
                || inside(format!("/proc/{pid}/cwd").into())
                || open.any(|fd| inside(fd.path()))
        })
        .collect()
}

async fn kill_all_in(folder: &Path) {
    loop {
        let pids = using(folder);
        if pids.is_empty() {
            return;
        }
        for pid in &pids {
            unsafe { libc::kill(*pid, libc::SIGKILL) };
        }
        for pid in pids {
            assert!(exits(pid).await);
        }
    }
}

#[tokio::test]
async fn a_runner_that_only_clones() {
    let Ok(root) = std::env::var("CLONES_INTO") else {
        return;
    };
    let from = std::env::var("CLONES_FROM").unwrap();
    let name = std::env::var("CLONES_AS").unwrap();
    fill(Path::new(&root), &from, &repo(&name), 1).await;
}

fn another_runner(hub: &Hub, root: &Path, name: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", RUNNER])
        .env("CLONES_INTO", root)
        .env("CLONES_FROM", hub.github())
        .env("CLONES_AS", name)
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn a_clone_killed_halfway_leaves_no_repo_and_the_next_start_clears_it_once_unused() {
    let long = "n".repeat(255);
    for (name, folder_there) in [
        ("app", false),
        (long.as_str(), false),
        ("app", true),
        (".", true),
    ] {
        let mut hub = hub(3).await;
        let above = tempfile::tempdir().unwrap();
        let root = above.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let target = if name == "." {
            root.clone()
        } else {
            root.join(name)
        };
        let beside = target.parent().unwrap().to_path_buf();
        if folder_there {
            std::fs::create_dir_all(&target).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o750)).unwrap();
        }

        let mut runner = another_runner(&hub, &root, name);
        hub.halfway.recv().await.unwrap();
        runner.kill().unwrap();
        runner.wait().unwrap();
        assert!(!target.join(".git").exists());
        let cut_off = hidden_in(&beside);
        assert_eq!(cut_off.len(), 1);
        let left = using(&beside.join(&cut_off[0]));
        assert!(
            !left.is_empty(),
            "git goes on without the runner that started it"
        );

        sweep(&beside);
        assert_eq!(
            hidden_in(&beside),
            cut_off,
            "a clone still running was cleared"
        );
        kill_all_in(&beside.join(&cut_off[0])).await;

        hub.lets_clones_finish();
        assert_eq!(hub.fill(&root, name).await, Vec::<String>::new());
        assert_eq!(inside(&target), [".git", "0.bin", "1.bin", "2.bin"]);
        assert_eq!(run(&target, &["status", "--porcelain"]), "");
        assert_eq!(hidden_in(&beside), Vec::<String>::new());
        if folder_there {
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o750);
        }
    }
}

#[tokio::test]
async fn files_put_in_the_folder_while_it_is_cloned_stay_and_are_told() {
    let mut hub = hub(3).await;
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app");
    let at = root.path().to_path_buf();
    let (from, wanted) = (hub.github(), repo("app"));
    let filling = tokio::spawn(async move { fill(&at, &from, &wanted, 1).await });
    hub.halfway.recv().await.unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("mine"), "mine").unwrap();
    hub.lets_clones_finish();
    let problems = filling.await.unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(inside(&target), ["mine"]);
    assert_eq!(inside(root.path()), ["app"]);
}

async fn cut_off_in_place(hub: &mut Hub, target: &Path) -> std::process::Child {
    let cloning = std::process::Command::new("git")
        .args(["clone", "-q", &hub.origin()])
        .arg(target)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    hub.halfway.recv().await.unwrap();
    cloning
}

#[tokio::test]
async fn an_empty_folder_someone_works_in_is_filled_and_not_replaced() {
    let hub = hub(1).await;
    hub.lets_clones_finish();
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app");
    std::fs::create_dir(&target).unwrap();
    let folder = || std::fs::metadata(&target).unwrap().ino();
    let before = folder();
    let mut someone = std::process::Command::new("sleep")
        .arg("600")
        .current_dir(&target)
        .spawn()
        .unwrap();
    let problems = hub.fill(root.path(), "app").await;
    someone.kill().unwrap();
    someone.wait().unwrap();
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(inside(&target), [".git", "0.bin"]);
    assert_eq!(folder(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_half_made_repo_from_before_is_cloned_again_only_when_it_is_nobodys() {
    let mut hub = hub(3).await;
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app");
    let mut cloning = cut_off_in_place(&mut hub, &target).await;
    let busy = hub.fill(root.path(), "app").await;
    assert!(busy[0].contains("cut off"), "{busy:?}");
    assert!(
        target.join(".git").exists(),
        "a clone still running was cleared"
    );
    kill_all_in(&target).await;
    cloning.wait().unwrap();

    let header = format!("http.{}/.extraHeader", hub.url);
    run(&target, &["config", &header, "Authorization: Bearer old"]);
    let checked = crate::git::checkpoint_all(root.path(), "t1", "turn", &[]).await;
    assert_eq!(checked.len(), 1);
    let copy = tempfile::tempdir().unwrap();
    let made = |name: &str, change: &dyn Fn(&Path)| {
        let other = copy.path().join(name);
        std::fs::create_dir_all(&other).unwrap();
        let copied = std::process::Command::new("cp")
            .arg("-a")
            .arg(&target)
            .arg(&other)
            .status();
        assert!(copied.unwrap().success());
        change(&other.join("app"));
        other
    };
    let theirs = [
        made("file", &|r| std::fs::write(r.join("notes"), "x").unwrap()),
        made("staged", &|r| {
            std::fs::write(r.join("a"), "x").unwrap();
            run(r, &["add", "a"]);
            std::fs::remove_file(r.join("a")).unwrap();
        }),
        made("setting", &|r| drop(run(r, &["config", "user.name", "me"]))),
        made("hook", &|r| {
            std::fs::write(r.join(".git/hooks/pre-commit"), "x").unwrap()
        }),
        made("checkpoint", &|r| {
            std::fs::write(r.join("a"), "x").unwrap();
            run(r, &["add", "a"]);
            let tree = run(r, &["write-tree"]);
            let kept = run(r, &["commit-tree", &tree, "-m", "x"]);
            run(r, &["update-ref", "refs/corra/t1/later", &kept]);
            std::fs::remove_file(r.join("a")).unwrap();
            std::fs::remove_file(r.join(".git/index")).unwrap();
        }),
    ];
    hub.lets_clones_finish();
    run(&target, &["fetch", "-q", "--no-write-fetch-head", "origin"]);
    for other in theirs {
        let before = inside(&other.join("app/.git"));
        let problems = hub.fill(&other, "app").await;
        assert!(problems[0].contains("cut off"), "{other:?} {problems:?}");
        assert_eq!(inside(&other.join("app/.git")), before);
    }

    assert_eq!(hub.fill(root.path(), "app").await, Vec::<String>::new());
    assert_eq!(inside(&target), [".git", "0.bin", "1.bin", "2.bin"]);
    assert_eq!(inside(root.path()), ["app"]);
}

#[tokio::test]
async fn a_complete_clone_of_an_empty_repo_and_a_persons_own_repo_are_left_alone() {
    let hub = hub(0).await;
    hub.lets_clones_finish();
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app");
    let own = root.path().join("own");
    std::fs::create_dir(&own).unwrap();
    run(&own, &["init", "-q"]);
    run(
        &own,
        &["remote", "add", "origin", "https://github.com/acme/app.git"],
    );
    let which = |folder: &Path| std::fs::metadata(folder.join(".git")).unwrap().ino();
    assert_eq!(hub.fill(root.path(), "app").await, Vec::<String>::new());
    let before = (which(&target), which(&own));
    for name in ["app", "own"] {
        assert_eq!(hub.fill(root.path(), name).await, Vec::<String>::new());
    }
    assert_eq!((which(&target), which(&own)), before);
}
