use std::path::{Path, PathBuf};

const FOLDER: &str = "corra-title-";

pub fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("{FOLDER}{}", uuid::Uuid::now_v7()))
}

pub fn is_folder(path: &str) -> bool {
    Path::new(path)
        .strip_prefix(std::env::temp_dir())
        .ok()
        .and_then(|rest| rest.components().next())
        .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with(FOLDER))
}

pub fn clean_title(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .trim_start_matches(|c: char| c == '#' || c.is_whitespace())
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '“' | '”'))
        .trim_end_matches('.')
        .trim();
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim();
    (!line.is_empty() && line.chars().count() <= 80).then(|| line.to_string())
}

#[cfg(test)]
mod title_tests {
    use super::clean_title;

    #[test]
    fn a_title_comes_out_bare_however_the_model_wraps_it() {
        assert_eq!(
            clean_title("\"Split the session store\"\n").as_deref(),
            Some("Split the session store")
        );
        assert_eq!(
            clean_title("Title: Fix the flaky login test.").as_deref(),
            Some("Fix the flaky login test")
        );
        assert_eq!(
            clean_title("**Web Push on Android**").as_deref(),
            Some("Web Push on Android")
        );
        assert_eq!(clean_title("\n\n  "), None);
        assert_eq!(clean_title(&"x".repeat(81)), None);
    }
}

#[cfg(test)]
mod folder_tests {
    use super::{folder, is_folder};

    #[test]
    fn only_a_title_sessions_own_folder_counts_as_one() {
        let made = folder();
        assert!(is_folder(&made.to_string_lossy()));
        assert!(is_folder(&made.join("src").to_string_lossy()));
        let tmp = std::env::temp_dir();
        assert!(!is_folder(&tmp.join("corra-titles").to_string_lossy()));
        assert!(!is_folder(
            &tmp.join("work/corra-title-x").to_string_lossy()
        ));
        assert!(!is_folder("/home/me/corra-title-x"));
    }
}
