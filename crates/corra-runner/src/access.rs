use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};

const LOOK_EVERY: Duration = Duration::from_secs(5);
const HALF_WRITTEN: &str = "half-";

pub fn dir() -> PathBuf {
    crate::paths::expand(corra_proto::ACCESS_DIR)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uptime {
    pub boot: String,
    pub ms: u64,
}

impl Uptime {
    pub fn now() -> Uptime {
        let mut t = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let read = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut t) };
        let ms = if read == 0 {
            t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
        } else {
            0
        };
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        Uptime {
            boot: boot.trim().to_string(),
            ms,
        }
    }

    fn holds(&self, first_line: &str) -> bool {
        let mut words = first_line.strip_prefix("# ").unwrap_or_default().split(' ');
        let (boot, until) = (words.next(), words.next().and_then(|w| w.parse().ok()));
        boot == Some(self.boot.as_str()) && until.is_some_and(|until: u64| self.ms < until)
    }
}

fn variable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn give(
    dir: &Path,
    file: &str,
    env: &[(String, String)],
    left_ms: u64,
    now: &Uptime,
) -> Result<()> {
    if left_ms == 0 {
        bail!("that access has ended");
    }
    let until = now.ms.saturating_add(left_ms);
    let mut text = format!("# {} {until}\n", now.boot);
    for (var, value) in env {
        if !variable(var) {
            bail!("{var} can't be an env var's name");
        }
        text.push_str(&format!(
            "export {var}='{}'\n",
            value.replace('\'', r"'\''")
        ));
    }
    if !crate::secrets::valid_name(file) {
        bail!("{file} can't be a file's name");
    }
    let half = crate::secrets::write(dir, &format!("{HALF_WRITTEN}{file}"), &text)?;
    std::fs::rename(half, dir.join(file))?;
    Ok(())
}

fn delete(dir: &Path, gone: impl Fn(&str, &Path) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if gone(&e.file_name().to_string_lossy(), &e.path())
            && let Err(e) = std::fs::remove_file(e.path())
        {
            tracing::warn!("couldn't delete an access file: {e}");
        }
    }
}

pub fn end(dir: &Path, file: &str) {
    delete(dir, |f, _| f == file);
}

pub fn keep_only(dir: &Path, files: &[String]) {
    delete(dir, |f, _| !files.iter().any(|k| k == f));
}

pub fn sweep(dir: &Path, now: &Uptime) {
    delete(dir, |_, path| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        !now.holds(text.lines().next().unwrap_or_default())
    });
}

pub async fn keep_swept() {
    let mut look = tokio::time::interval(LOOK_EVERY);
    loop {
        look.tick().await;
        sweep(&dir(), &Uptime::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(ms: u64) -> Uptime {
        Uptime {
            boot: "boot-1".into(),
            ms,
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut all: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn one_command_reads_the_exact_values_from_a_file_only_its_user_reads() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("access");
        let odd = "it's $HOME `id` \"q\" \\ \nsecond line";
        let env = [
            ("CLOUD_KEY".to_string(), odd.to_string()),
            ("CLOUD_ID".to_string(), "42".to_string()),
        ];
        give(&dir, "a.env", &env, 1000, &up(1000)).unwrap();
        let path = dir.join("a.env");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg("( . \"$1\" && printf '%s|%s|' \"$CLOUD_KEY\" \"$CLOUD_ID\" && env | grep -c '^CLOUD_' ); printf '[%s]' \"$CLOUD_ID\"")
            .arg("sh")
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{odd}|42|2\n[]")
        );
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&path)), (0o700, 0o600));
        assert_eq!(files(&dir), ["a.env"]);
    }

    #[test]
    fn a_name_that_would_run_as_shell_or_leave_the_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("access");
        for var in ["A;id", "A B", "1A", "", "A$(id)"] {
            let env = [(var.to_string(), "v".to_string())];
            assert!(give(&dir, "a.env", &env, 1000, &up(0)).is_err(), "{var:?}");
        }
        for file in ["../x", "a/b", ""] {
            assert!(give(&dir, file, &[], 1000, &up(0)).is_err(), "{file:?}");
        }
        assert!(give(&dir, "a.env", &[], 0, &up(0)).is_err());
        assert!(!dir.join("a.env").exists());
    }

    #[test]
    fn a_file_lasts_the_time_it_was_given_whatever_the_clock_says_and_no_longer_than_the_boot() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        give(dir, "a.env", &[], 1000, &up(5000)).unwrap();
        give(dir, "b.env", &[], 3000, &up(5000)).unwrap();
        sweep(dir, &up(5999));
        assert_eq!(files(dir), ["a.env", "b.env"]);
        sweep(dir, &up(6000));
        assert_eq!(files(dir), ["b.env"]);
        std::fs::write(dir.join("half-c.env"), "export A='1").unwrap();
        sweep(dir, &up(6001));
        assert_eq!(files(dir), ["b.env"]);
        let next_boot = Uptime {
            boot: "boot-2".into(),
            ms: 10,
        };
        sweep(dir, &next_boot);
        assert!(files(dir).is_empty());
        let now = Uptime::now();
        assert!(!now.boot.is_empty() && now.ms > 0);
    }

    #[test]
    fn files_go_when_the_hub_ends_them_or_no_longer_lists_them() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for file in ["b.env", "c.env", "d.env"] {
            give(dir, file, &[], 1000, &up(0)).unwrap();
        }
        end(dir, "b.env");
        keep_only(dir, &["d.env".into()]);
        assert_eq!(files(dir), ["d.env"]);
        keep_only(dir, &[]);
        assert!(files(dir).is_empty());
    }
}
