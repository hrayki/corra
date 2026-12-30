use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub(super) const ASK: &str = "askFirst";
pub(super) const EDITS: &str = "acceptEdits";
pub(super) const PLAN: &str = "plan";
pub(super) const BUILD: &str = "build";
pub(super) const BYPASS: &str = "bypassPermissions";

const FREE: &[&str] = &[
    "read",
    "glob",
    "grep",
    "question",
    "skill",
    "subagent",
    "execute",
    "webfetch",
    "websearch",
    "external_directory",
    "opencode_list_mcp_resources",
    "opencode_read_mcp_resource",
    "corra_*",
];

const NO_CHANGE: &[&str] = &[
    ":",
    "[",
    "arch",
    "basename",
    "cal",
    "cat",
    "cksum",
    "cmp",
    "comm",
    "cut",
    "date",
    "df",
    "diff",
    "dir",
    "dirname",
    "du",
    "echo",
    "egrep",
    "expr",
    "false",
    "fgrep",
    "file",
    "fmt",
    "fold",
    "free",
    "getent",
    "grep",
    "groups",
    "head",
    "hexdump",
    "id",
    "jq",
    "locale",
    "ls",
    "lsblk",
    "lscpu",
    "md5sum",
    "nl",
    "nproc",
    "od",
    "paste",
    "pgrep",
    "printenv",
    "printf",
    "ps",
    "pwd",
    "readlink",
    "realpath",
    "rev",
    "seq",
    "sha1sum",
    "sha256sum",
    "stat",
    "strings",
    "tac",
    "tail",
    "test",
    "tr",
    "true",
    "uname",
    "uptime",
    "wc",
];

pub(super) fn asks(mode: &str) -> bool {
    matches!(mode, ASK | EDITS | PLAN)
}

pub(super) fn agent_of(mode: &str) -> &str {
    match mode {
        ASK | EDITS | BYPASS => BUILD,
        other => other,
    }
}

fn rule(action: &str, resource: &str, effect: &str) -> Value {
    json!({ "action": action, "resource": resource, "effect": effect })
}

pub(super) fn rules(mode: &str, agent: &Value, folder: &Path, dirs: &[PathBuf]) -> Vec<Value> {
    if !asks(mode) {
        return vec![];
    }
    let mut out = vec![rule("*", "*", "ask")];
    out.extend(FREE.iter().map(|a| rule(a, "*", "allow")));
    if mode == EDITS {
        out.push(rule("edit", "*", "allow"));
        out.push(rule("edit", "/*", "ask"));
        out.push(rule("edit", "../*", "ask"));
        for dir in std::iter::once(folder).chain(dirs.iter().map(PathBuf::as_path)) {
            let all = format!("{}/*", dir.to_string_lossy().trim_end_matches('/'));
            out.push(rule("edit", &all, "allow"));
        }
        out.push(rule("edit", ".git/*", "ask"));
        out.push(rule("edit", "*/.git/*", "ask"));
    }
    let theirs = kept(agent);
    out.extend(theirs);
    out
}

fn kept(agent: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for r in agent["permissions"].as_array().into_iter().flatten() {
        let (action, resource) = (&r["action"], &r["resource"]);
        let open = r["effect"] == "allow" && resource == "*";
        if !open {
            out.push(r.clone());
        } else if out.iter().any(|k| k["action"] == *action) {
            let mut asked = r.clone();
            asked["effect"] = json!("ask");
            out.push(asked);
        }
    }
    out
}

pub(super) fn only_reads(command: &str) -> bool {
    let Some(words) = words(command) else {
        return false;
    };
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let program = program
        .strip_prefix("/usr/bin/")
        .or_else(|| program.strip_prefix("/bin/"))
        .unwrap_or(program);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let flag = |bad: &[&str]| {
        args.iter().any(|a| {
            bad.iter().any(|b| match b.strip_prefix("--") {
                Some(_) => a.starts_with(b),
                None => a.starts_with(b) && !a.starts_with("--"),
            })
        })
    };
    let unsure = args.iter().any(|a| a.contains(['$', '`']));
    match program {
        "date" => !flag(&["-s", "--set"]) && !unsure && !args.iter().any(|a| digits(a)),
        "hostname" => args.iter().all(|a| ["-f", "-i", "-I", "-s"].contains(a)),
        "sort" => !flag(&["-o", "-T", "-S", "--output", "--compress-program"]) && !unsure,
        "uniq" => args.iter().filter(|a| !a.starts_with('-')).count() < 2 && !unsure,
        "tree" => !flag(&["-o", "--output"]) && !unsure,
        "find" => {
            let runs = [
                "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf",
                "-fls",
            ];
            !args.iter().any(|a| runs.contains(a)) && !unsure
        }
        "rg" => !flag(&["--pre", "--hostname-bin"]) && !unsure,
        "fd" | "fdfind" => !flag(&["-x", "-X", "--exec"]) && !unsure,
        "which" | "type" | "whoami" | "sw_vers" => !unsure,
        "command" => matches!(args.first(), Some(&("-v" | "-V"))),
        "sed" => prints_lines(&args),
        "git" => git_reads(&args) && !unsure,
        other => NO_CHANGE.contains(&other),
    }
}

fn digits(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit())
}

fn prints_lines(args: &[&str]) -> bool {
    let [first, script, files @ ..] = args else {
        return false;
    };
    let plain = |s: &str| {
        s.split(';').all(|one| {
            one.trim()
                .strip_suffix('p')
                .is_some_and(|at| !at.is_empty() && at.chars().all(|c| "0123456789,$".contains(c)))
        })
    };
    *first == "-n" && plain(script) && files.iter().all(|f| !f.starts_with('-'))
}

fn git_reads(args: &[&str]) -> bool {
    let mut rest = args;
    while let ["--no-pager" | "-P", more @ ..] | ["-C", _, more @ ..] = rest {
        rest = more;
    }
    let Some((what, args)) = rest.split_first() else {
        return false;
    };
    let writes = ["--output", "--ext-diff", "--open-files-in-pager", "-O"];
    if args.iter().any(|a| writes.iter().any(|w| a.starts_with(w))) {
        return false;
    }
    let only = |allowed: &[&str]| args.iter().all(|a| allowed.contains(a));
    match *what {
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "ls-tree" | "blame"
        | "describe" | "shortlog" | "cat-file" | "grep" | "for-each-ref" | "merge-base"
        | "rev-list" | "name-rev" | "whatchanged" | "count-objects" | "var" => true,
        "branch" => only(&[
            "-a",
            "-r",
            "-v",
            "-vv",
            "--all",
            "--remotes",
            "--list",
            "-l",
            "--show-current",
            "--verbose",
        ]),
        "tag" => only(&["-l", "--list", "-n"]),
        "remote" => only(&["-v", "--verbose"]) || matches!(args.first(), Some(&"get-url")),
        "stash" | "worktree" => matches!(args.first(), Some(&"list")) && args.len() < 3,
        "reflog" => args.is_empty() || matches!(args.first(), Some(&"show")),
        "config" => matches!(
            args.first(),
            Some(&("--get" | "--get-all" | "--list" | "-l"))
        ),
        _ => false,
    }
}

fn words(command: &str) -> Option<Vec<String>> {
    let mut out = vec![];
    let mut word: Option<String> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => out.extend(word.take()),
            '\'' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        inner => w.push(inner),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => w.push(chars.next()?),
                        inner => w.push(inner),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            '>' | '<' => {
                let from = word.take().unwrap_or_default();
                if !matches!(from.as_str(), "" | "1" | "2" | "&") {
                    return None;
                }
                let mut to = String::new();
                while let Some(n) = chars.peek().filter(|n| !n.is_whitespace() || to.is_empty()) {
                    let n = *n;
                    chars.next();
                    if !n.is_whitespace() {
                        to.push(n);
                    }
                }
                let harmless =
                    c == '>' && matches!(to.as_str(), "/dev/null" | ">/dev/null" | "&1" | "&2");
                if !harmless {
                    return None;
                }
            }
            '\n' | ';' | '|' | '(' | ')' => return None,
            '&' if chars.peek() == Some(&'>') => word = Some("&".into()),
            '&' => return None,
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    let named = out
        .first()
        .is_some_and(|w| !w.contains(['=', '$', '`', '~']));
    named.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_only_read_run_without_asking() {
        for c in [
            "ls",
            "ls -la /tmp",
            "ls 2>/dev/null",
            "cat 'a > b' 2>&1",
            "grep -rn \"foo|bar\" src",
            "rg --files -g '*.rs'",
            "git status --short",
            "git -C sub --no-pager log --oneline -5",
            "git diff HEAD~1 -- src/main.rs",
            "git branch -a",
            "sed -n '1,20p' a.rs",
            "sed -n '5p;9,$p' a.rs",
            "find . -name '*.ts' -type f",
            "sort -u names.txt",
            "uniq -c",
            "/usr/bin/wc -l a",
            "echo $HOME",
            "command -v node",
            "date +%s",
            "cat $f",
        ] {
            assert!(only_reads(c), "{c}");
        }
    }

    #[test]
    fn anything_that_could_change_a_file_or_run_a_program_asks() {
        for c in [
            "",
            "cat a > b",
            "cat a >b",
            "ls >> log",
            "echo hi>a",
            "FOO=1 ls",
            "LD_PRELOAD=./x.so ls",
            "eval ls",
            "find . -delete",
            "find . -exec rm {} +",
            "fd -x rm",
            "sort -o a a",
            "sort --output=a a",
            "sort $flags a",
            "uniq a b",
            "sed -i s/a/b/ f",
            "sed -n 'w out' f",
            "sed 's/a/b/e' f",
            "rg --pre ./x foo",
            "git push",
            "git -c core.pager=./x log",
            "git log --output=x",
            "git grep -O./x foo",
            "git branch new",
            "git branch -D old",
            "git tag v1",
            "git remote add a b",
            "git config user.name x",
            "git stash",
            "date -s tomorrow",
            "date 010100002030",
            "hostname box",
            "$EDITOR a",
            "./ls",
            "~/bin/ls",
            "cat <<EOF\nhi\nEOF",
            "cat 'unfinished",
            "npm test",
            "ls & rm a",
        ] {
            assert!(!only_reads(c), "{c}");
        }
    }

    #[test]
    fn a_users_own_denials_and_exceptions_outlive_corras_rules() {
        let agent = json!({ "permissions": [
            { "action": "*", "resource": "*", "effect": "allow" },
            { "action": "read", "resource": "*.env", "effect": "ask" },
            { "action": "shell", "resource": "*", "effect": "deny" },
            { "action": "shell", "resource": "npm test *", "effect": "allow" },
            { "action": "shell", "resource": "*", "effect": "allow" },
        ] });
        let last = |mode: &str, action: &str, resource: &str| {
            let fits = |have: &str, want: &str| {
                have == want || have.strip_suffix('*').is_some_and(|p| want.starts_with(p))
            };
            rules(mode, &agent, Path::new("/w"), &[PathBuf::from("/more")])
                .iter()
                .rfind(|r| {
                    fits(r["action"].as_str().unwrap(), action)
                        && fits(r["resource"].as_str().unwrap(), resource)
                })
                .map(|r| r["effect"].as_str().unwrap().to_string())
                .unwrap()
        };
        assert_eq!(last(ASK, "shell", "rm -rf x"), "ask");
        assert_eq!(last(ASK, "shell", "npm test a"), "ask");
        assert_eq!(last(ASK, "edit", "a.rs"), "ask");
        assert_eq!(last(ASK, "read", "a.rs"), "allow");
        assert_eq!(last(ASK, "corra_threads_list", "*"), "allow");
        assert_eq!(last(ASK, "someones_tool", "*"), "ask");
        assert_eq!(last(EDITS, "edit", "a.rs"), "allow");
        assert_eq!(last(EDITS, "edit", "/etc/passwd"), "ask");
        assert_eq!(last(EDITS, "edit", "/more/a"), "allow");
        assert_eq!(last(EDITS, "edit", ".git/config"), "ask");
        assert!(rules(BUILD, &agent, Path::new("/w"), &[]).is_empty());
    }
}
