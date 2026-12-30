use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    path: String,
}

pub fn listed(reply: &Value) -> Vec<Skill> {
    let groups = reply["data"].as_array().into_iter().flatten();
    let mut skills: Vec<Skill> = groups
        .flat_map(|g| g["skills"].as_array().into_iter().flatten())
        .filter(|s| s["enabled"] != false)
        .filter_map(|s| {
            Some(Skill {
                name: s["name"].as_str()?.to_string(),
                path: s["path"].as_str()?.to_string(),
            })
        })
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills.dedup_by(|a, b| a.name == b.name);
    skills
}

pub fn named(input: &mut Vec<Value>, skills: &[Skill]) {
    let asked = input.iter_mut().find_map(|block| {
        let text = block["text"].as_str()?;
        let rest = text.trim_start().strip_prefix('/')?;
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let skill = skills.iter().find(|s| s.name == rest[..end])?;
        block["text"] = json!(format!("${rest}"));
        Some(skill)
    });
    if let Some(s) = asked {
        input.push(json!({ "type": "skill", "name": s.name, "path": s.path }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_called_by_its_name_is_attached_and_anything_else_is_left_alone() {
        let reply = json!({ "data": [{ "cwd": "/work", "skills": [
            { "name": "ui", "path": "/s/ui/SKILL.md", "enabled": true },
            { "name": "off", "path": "/s/off/SKILL.md", "enabled": false },
        ] }] });
        let skills = listed(&reply);
        let text = |t: &str| vec![json!({ "type": "text", "text": t })];
        let mut called = text("/ui check the page");
        named(&mut called, &skills);
        assert_eq!(called[0]["text"], "$ui check the page");
        assert_eq!(
            called[1],
            json!({ "type": "skill", "name": "ui", "path": "/s/ui/SKILL.md" })
        );
        for other in ["/uis", "/off", "see /ui", "/usr/bin is a folder", ""] {
            let mut left = text(other);
            named(&mut left, &skills);
            assert_eq!(left, text(other), "{other}");
        }
    }
}
