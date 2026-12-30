use serde_json::Value;

use crate::agents::acp::Task;

const SOURCE: &[u8] = b"ANTIGRAVITY_SOURCE_METADATA=";

fn started_by(environ: &[u8], task: &Task) -> bool {
    let Some(source) = environ
        .split(|b| *b == 0)
        .find_map(|v| v.strip_prefix(SOURCE))
        .and_then(|v| serde_json::from_slice::<Value>(v).ok())
    else {
        return false;
    };
    let tool = &source["tool"];
    match task {
        Task::Call(id) => tool["toolCall"]["id"] == id.as_str(),
        Task::Step { conversation, step } => {
            tool["conversationId"] == conversation.as_str() && tool["stepIndex"] == *step
        }
    }
}

pub fn processes(task: &Task) -> Vec<u32> {
    let Ok(all) = std::fs::read_dir("/proc") else {
        return vec![];
    };
    all.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| started_by(&env, task))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_belongs_to_the_call_or_the_step_that_started_it() {
        let env = br#"HOME=/root ANTIGRAVITY_SOURCE_METADATA={"tool":{"conversationId":"kid", "stepIndex":2, "toolCall":{"id":"call-1", "name":"run_command"}}, "conversationId":"kid", "rootConversationId":"root"} ANTIGRAVITY_AGENT=1"#;
        let env: Vec<u8> = String::from_utf8_lossy(env)
            .replace(" ANTIGRAVITY_", "\0ANTIGRAVITY_")
            .into_bytes();
        let step = |conversation: &str, step| Task::Step {
            conversation: conversation.into(),
            step,
        };
        assert!(started_by(&env, &Task::Call("call-1".into())));
        assert!(started_by(&env, &step("kid", 2)));
        for other in [Task::Call("call-2".into()), step("kid", 3), step("root", 2)] {
            assert!(!started_by(&env, &other), "{other:?}");
        }
        assert!(!started_by(b"HOME=/root\0", &Task::Call("call-1".into())));
    }
}
