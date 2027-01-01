use serde_json::Value;

use crate::AgentKind;

fn newer(name: &Value, api: u32) -> bool {
    name.as_str()
        .and_then(AgentKind::parse)
        .is_some_and(|a| a.since() > api)
}

pub fn without_newer_agents(v: &mut Value, api: u32) -> bool {
    if let Value::Array(items) = v {
        items.retain_mut(|x| !newer(x, api) && without_newer_agents(x, api));
        return true;
    }
    let Value::Object(fields) = v else {
        return true;
    };
    let names_one = |k: &str| fields.get(k).is_some_and(|x| newer(x, api));
    if names_one("agent") || names_one("kind") {
        return false;
    }
    fields.values_mut().all(|x| without_newer_agents(x, api))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_older_reader_hears_all_but_the_agents_it_doesnt_know() {
        let mut told = json!({
            "t": "snapshot",
            "logins": ["claude", "grok"],
            "harnesses": [{ "kind": "claude" }, { "kind": "grok" }],
            "threads": [{ "id": 1, "agent": "grok" }, { "id": 2, "agent": "codex" }],
            "machines": [{ "id": 3, "info": { "agents": [{ "kind": "grok", "harness": { "kind": "grok" } }, { "kind": "codex" }] } }],
        });
        assert!(without_newer_agents(&mut told, 16));
        assert_eq!(
            told,
            json!({
                "t": "snapshot",
                "logins": ["claude"],
                "harnesses": [{ "kind": "claude" }],
                "threads": [{ "id": 2, "agent": "codex" }],
                "machines": [{ "id": 3, "info": { "agents": [{ "kind": "codex" }] } }],
            })
        );
        let mut about_one = json!({ "t": "thread", "thread": { "id": 1, "agent": "grok" } });
        assert!(!without_newer_agents(&mut about_one.clone(), 16));
        assert!(without_newer_agents(&mut about_one, 17));
    }
}
