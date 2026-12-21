use std::path::Path;
use std::sync::Once;

use tokio::sync::mpsc;

pub fn no_home() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe { std::env::set_var("HOME", "/dev/null") });
}

pub fn fifo(path: &Path) {
    let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
}

pub fn pids_written(fifo: &Path, runs: usize) -> mpsc::UnboundedReceiver<i32> {
    let (tx, rx) = mpsc::unbounded_channel();
    let fifo = fifo.to_path_buf();
    tokio::task::spawn_blocking(move || {
        for _ in 0..runs {
            let pid = std::fs::read_to_string(&fifo).unwrap();
            tx.send(pid.trim().parse().unwrap()).unwrap();
        }
    });
    rx
}

pub async fn exits(pid: i32) -> bool {
    tokio::task::spawn_blocking(move || {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
        if fd < 0 {
            return true;
        }
        let mut p = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut p, 1, 5_000) };
        unsafe { libc::close(fd) };
        ready == 1
    })
    .await
    .unwrap()
}
