use std::time::Duration;

const LOOK_EVERY: Duration = Duration::from_secs(1);

pub(super) struct Left {
    pid: u32,
    started: u64,
}

impl Left {
    pub(super) fn find(pid: u32, env: &str) -> Option<Left> {
        let theirs = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        if !theirs.split(|b| *b == 0).any(|v| v == env.as_bytes()) {
            return None;
        }
        Some(Left {
            pid,
            started: started(pid)?,
        })
    }

    pub(super) async fn ended(self) {
        while started(self.pid) == Some(self.started) {
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }
}

fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}
