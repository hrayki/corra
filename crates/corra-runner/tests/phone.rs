use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use corra_proto::PhoneOp;
use corra_proto::runner::RunnerMsg;
use corra_runner::phone::Phone;
use corra_runner::tunnel::Tunnels;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

async fn env_lock() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

struct Guard {
    saved: Vec<(String, Option<std::ffi::OsString>)>,
}

impl Guard {
    fn set(&mut self, key: &str, value: impl AsRef<std::ffi::OsStr>) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::set_var(key, value) };
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        for (key, value) in self.saved.iter().rev() {
            match value {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

fn write_exec(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

fn make_png(path: &Path) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, 2, 2);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[255; 12]).unwrap();
}

fn logs(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn fake_bin(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("adb.log");
    let png = dir.join("screen.png");
    make_png(&png);
    let anim = dir.join("bootanim-stopped");
    let window = dir.join("window-focused");
    std::fs::write(&anim, "").unwrap();
    std::fs::write(&window, "").unwrap();
    let xml = r#"<hierarchy><node text="OK" content-desc="" hint="" class="android.widget.Button" resource-id="com.app:id/ok" clickable="true" bounds="[10,20][30,40]" /></hierarchy>"#;
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
case "$*" in
  "-e shell wm size"*) echo "Physical size: 100x200";;
  "-e exec-out screencap -p") cat "{png}";;
  "-e exec-out uiautomator"*) printf '%s' '{xml}';;
  "-e install"*) echo "Success";;
  "-e shell getprop init.svc.bootanim"*) if [ -f "{anim}" ]; then echo stopped; else echo running; fi;;
  "-e shell dumpsys window"*) if [ -f "{window}" ]; then echo "mCurrentFocus=Window{{abc u0 com.android.launcher3/.Launcher}}"; else echo "mCurrentFocus=null"; fi;;
  "-e forward tcp:0 "*) cat "$CORRA_TEST_FORWARD_PORT_FILE";;
esac
exit 0
"#,
        log = log.display(),
        png = png.display(),
        xml = xml,
        anim = anim.display(),
        window = window.display(),
    );
    write_exec(&bin.join("adb"), &script);
    write_exec(
        &bin.join("android-wait"),
        &format!(
            "#!/bin/sh\nprintf 'wait %s\\n' \"$*\" >> \"{}\"\n",
            log.display()
        ),
    );
    (bin, log)
}

async fn wait_for_lines(log: &Path, line: &str, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if logs(log).iter().filter(|l| l.as_str() == line).count() >= count {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the phone never checked the screen");
}

async fn two_more_checks(log: &Path) {
    let line = "-e shell dumpsys window";
    let so_far = logs(log).iter().filter(|l| l.as_str() == line).count();
    wait_for_lines(log, line, so_far + 2).await;
}

fn path_with(bin: &Path) -> std::ffi::OsString {
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let mut new_path = bin.as_os_str().to_os_string();
    new_path.push(":");
    new_path.push(&old_path);
    new_path
}

fn phone_for_test_parts() -> (Phone, Tunnels, mpsc::UnboundedReceiver<RunnerMsg>) {
    let (tx, rx) = mpsc::unbounded_channel::<RunnerMsg>();
    let tunnels = Tunnels::new(tx.clone());
    let poll = std::time::Duration::from_millis(1);
    (Phone::new(tx, tunnels.clone(), poll), tunnels, rx)
}

fn phone_for_test() -> Phone {
    phone_for_test_parts().0
}

#[tokio::test]
async fn a_fake_adb_drives_the_phone_controls() {
    let _lock = env_lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (bin, log) = fake_bin(dir.path());
    let mut env = Guard { saved: vec![] };
    env.set("PATH", path_with(&bin));
    let phone = phone_for_test();
    let ui = phone.handle(PhoneOp::Ui).await.unwrap();
    assert!(ui.as_str().unwrap().contains("20,30"), "{ui}");
    for (op, sent) in [
        (
            PhoneOp::TapText {
                text: "OK".into(),
                index: 0,
            },
            "-e shell input tap 20 30",
        ),
        (PhoneOp::Tap { x: 5, y: 6 }, "-e shell input tap 5 6"),
        (
            PhoneOp::Swipe {
                x1: 1,
                y1: 2,
                x2: 3,
                y2: 4,
                ms: Some(250),
            },
            "-e shell input swipe 1 2 3 4 250",
        ),
        (
            PhoneOp::Text {
                text: "hello world".into(),
            },
            "-e shell input text 'hello%sworld'",
        ),
        (
            PhoneOp::Key {
                key: "enter".into(),
            },
            "-e shell input keyevent 66",
        ),
    ] {
        phone.handle(op).await.unwrap();
        let lines = logs(&log);
        assert!(lines.iter().any(|l| l == sent), "{sent}: {lines:?}");
    }
}

#[tokio::test]
async fn boot_waits_until_android_draws_a_focused_window() {
    let _lock = env_lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (bin, log) = fake_bin(dir.path());
    let mut env = Guard { saved: vec![] };
    env.set("PATH", path_with(&bin));
    let anim = dir.path().join("bootanim-stopped");
    let window = dir.path().join("window-focused");
    std::fs::remove_file(&anim).unwrap();
    std::fs::remove_file(&window).unwrap();
    let phone = phone_for_test();
    let boot = tokio::spawn({
        let phone = phone.clone();
        async move { phone.handle(PhoneOp::Boot).await }
    });
    wait_for_lines(&log, "-e shell dumpsys window", 1).await;
    std::fs::write(&window, "").unwrap();
    two_more_checks(&log).await;
    assert!(!boot.is_finished(), "boot finished before bootanim stopped");
    std::fs::remove_file(&window).unwrap();
    std::fs::write(&anim, "").unwrap();
    two_more_checks(&log).await;
    assert!(
        !boot.is_finished(),
        "boot finished without a focused window"
    );
    std::fs::write(&window, "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), boot)
        .await
        .expect("boot didn't finish after the screen was ready")
        .unwrap()
        .unwrap();
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the test only expects the first tunnel message to be an open"
)]
#[tokio::test]
async fn a_fake_adb_shoots_installs_and_forwards() {
    let _lock = env_lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (bin, log) = fake_bin(dir.path());
    let mut env = Guard { saved: vec![] };
    env.set("PATH", path_with(&bin));
    env.set("HOME", dir.path());
    let (phone, tunnels, mut out) = phone_for_test_parts();
    let shot = phone.handle(PhoneOp::Shot).await.unwrap();
    assert_eq!(shot["width"], 2);
    assert_eq!(shot["height"], 2);
    assert_eq!(shot["image"]["mime"], "image/jpeg");
    assert!(!shot["image"]["data"].as_str().unwrap().is_empty());
    let uploads = corra_runner::paths::corra_dir().join("uploads/thread");
    std::fs::create_dir_all(&uploads).unwrap();
    let apk = uploads.join("app.apk");
    std::fs::write(&apk, b"apk").unwrap();
    phone
        .handle(PhoneOp::Install {
            paths: vec![apk.to_string_lossy().into_owned()],
        })
        .await
        .unwrap();
    assert!(!apk.exists());
    let outside = dir.path().join("outside.apk");
    std::fs::write(&outside, b"apk").unwrap();
    let refused = phone
        .handle(PhoneOp::Install {
            paths: vec![outside.to_string_lossy().into_owned()],
        })
        .await;
    assert!(refused.is_err());
    assert!(outside.exists());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    phone.handle(PhoneOp::Forward { port }).await.unwrap();
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let id = match tokio::time::timeout(std::time::Duration::from_secs(5), out.recv())
        .await
        .expect("the forward didn't accept a connection")
        .expect("the runner channel closed")
    {
        RunnerMsg::TunnelOpen { id, port: got } => {
            assert_eq!(got, port);
            id
        }
        other => panic!("expected TunnelOpen, got {other:?}"),
    };
    stream.write_all(b"ping").await.unwrap();
    let data = tokio::time::timeout(std::time::Duration::from_secs(5), out.recv())
        .await
        .expect("the forward didn't carry data to the hub")
        .expect("the runner channel closed");
    assert!(
        matches!(&data, RunnerMsg::TunnelData { id: got, data } if got == &id && data == "cGluZw=="),
        "{data:?}"
    );
    tunnels.data(&id, "cG9uZw==");
    let mut got = [0u8; 4];
    stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"pong");
    let lines = logs(&log);
    let has = |want: &str| lines.iter().any(|l| l == want);
    assert!(
        has(&format!("-e install -r {}", apk.display())),
        "{lines:?}"
    );
    assert!(
        has(&format!("-e reverse tcp:{port} tcp:{port}")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn a_stream_stopped_while_starting_never_goes_live() {
    let _lock = env_lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (bin, _log) = fake_bin(dir.path());
    let mut env = Guard { saved: vec![] };
    env.set("PATH", path_with(&bin));
    env.set("HOME", dir.path());
    let jar = corra_runner::paths::scrcpy_server("5.0.1");
    std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
    std::fs::write(jar, b"fake server jar").unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let port_file = dir.path().join("forward-port");
    std::fs::write(&port_file, port.to_string()).unwrap();
    env.set("CORRA_TEST_FORWARD_PORT_FILE", &port_file);
    let (phone, _tunnels, _out) = phone_for_test_parts();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (outcome_tx, outcome_rx) = tokio::sync::oneshot::channel();
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let server = tokio::spawn({
        let release = release.clone();
        async move {
            let (mut video, _) = listener.accept().await.unwrap();
            video.write_all(&[0]).await.unwrap();
            let (mut control, _) = listener.accept().await.unwrap();
            ready_tx.send(()).unwrap();
            release.notified().await;
            video
                .write_all(&0x6832_3634u32.to_be_bytes())
                .await
                .unwrap();
            let mut buf = [0u8; 64];
            let n = control.read(&mut buf).await.unwrap_or(0);
            outcome_tx.send(n).unwrap();
        }
    });
    let stream = tokio::spawn({
        let phone = phone.clone();
        async move { phone.handle(PhoneOp::Stream).await }
    });
    ready_rx.await.unwrap();
    phone.stop();
    release.notify_one();
    stream.await.unwrap().unwrap();
    phone.send(corra_proto::PhoneInput::Key { key: "home".into() });
    let written = outcome_rx.await.unwrap();
    assert_eq!(written, 0, "a stopped panel's stream stayed live");
    server.await.unwrap();
}

#[tokio::test]
async fn data_for_a_tunnel_is_kept_while_its_local_connection_opens() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, _rx) = mpsc::unbounded_channel::<RunnerMsg>();
    let tunnels = Tunnels::new(tx);
    let id = "t1".to_string();
    tunnels.open(id.clone(), port);
    tunnels.data(&id, "aGk=");
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut got = [0u8; 2];
    stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"hi");
}

const WINDOW: u64 = 1 << 20;

fn free_port() -> u16 {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    taken.local_addr().unwrap().port()
}

async fn within<T>(what: &str, wait: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(20), wait)
        .await
        .unwrap_or_else(|_| panic!("{what}"))
}

#[tokio::test]
async fn a_tunnel_waits_for_a_slow_reader_and_loses_nothing() {
    use base64::Engine;
    let body: Vec<u8> = (0..24u32 << 20).map(|i| (i ^ (i >> 9)) as u8).collect();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let served = server.local_addr().unwrap().port();
    let sent_body = body.clone();
    tokio::spawn(async move {
        let (mut stream, _) = server.accept().await.unwrap();
        stream.write_all(&sent_body).await.unwrap();
        stream.shutdown().await.unwrap();
    });
    let (near_tx, mut from_near) = mpsc::unbounded_channel();
    let (far_tx, mut from_far) = mpsc::unbounded_channel();
    let (near, far) = (Tunnels::new(near_tx), Tunnels::new(far_tx));
    let port = free_port();
    near.listen(port).await.unwrap();
    let mut reader = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let (full, wait_full) = tokio::sync::oneshot::channel();
    let hub = tokio::spawn(async move {
        let (mut on_its_way, mut full) = (0u64, Some(full));
        loop {
            tokio::select! {
                Some(msg) = from_near.recv() => {
                    if let RunnerMsg::TunnelOpen { id, .. } = msg {
                        far.open(id, served);
                    } else if let RunnerMsg::TunnelTook { id, bytes } = msg {
                        on_its_way -= bytes;
                        far.took(&id, bytes);
                    }
                }
                Some(msg) = from_far.recv() => {
                    if let RunnerMsg::TunnelData { id, data } = msg {
                        let bytes = base64::engine::general_purpose::STANDARD.decode(&data).unwrap();
                        on_its_way += bytes.len() as u64;
                        assert!(on_its_way <= WINDOW, "{on_its_way} bytes on their way");
                        near.data(&id, &data);
                        if on_its_way > WINDOW - (32 << 10)
                            && let Some(full) = full.take()
                        {
                            full.send(()).unwrap();
                        }
                    } else if let RunnerMsg::TunnelClose { id } = msg {
                        near.close(&id);
                    }
                }
                else => return,
            }
        }
    });
    within(
        "the sender never filled what it may have on its way",
        wait_full,
    )
    .await
    .unwrap();
    let mut got = vec![];
    within("the rest never came", reader.read_to_end(&mut got))
        .await
        .unwrap();
    assert!(
        got == body,
        "{} of {} bytes came whole",
        got.len(),
        body.len()
    );
    hub.abort();
}

#[tokio::test]
async fn losing_the_hub_ends_a_tunnel_that_waits() {
    let (tx, mut out) = mpsc::unbounded_channel();
    let tunnels = Tunnels::new(tx);
    let port = free_port();
    tunnels.listen(port).await.unwrap();
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let writes = vec![7u8; WINDOW as usize];
    stream.write_all(&writes).await.unwrap();
    let mut carried = 0;
    while carried <= WINDOW as usize - (32 << 10) {
        if let RunnerMsg::TunnelData { data, .. } =
            within("the tunnel carried too little", out.recv())
                .await
                .unwrap()
        {
            carried += data.len() / 4 * 3 - data.matches('=').count();
        }
    }
    tunnels.close_all();
    let mut rest = vec![];
    within("the local end stayed open", stream.read_to_end(&mut rest))
        .await
        .unwrap();
    assert!(rest.is_empty());
}
