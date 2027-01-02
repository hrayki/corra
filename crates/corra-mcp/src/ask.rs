use async_trait::async_trait;
use rmcp::model::{ElicitRequestParams, ElicitResult, ElicitationAction, Task};
use serde_json::{Map, Value};
use url::Url;

#[async_trait]
pub trait Caller: Send + Sync + 'static {
    async fn ask(&self, _question: Question) -> Answer {
        Answer::Cancel
    }

    fn progress(&self, _progress: Progress) {}

    fn task(&self, _task: &Task) {}

    fn link_finished(&self, _id: &str) {}

    fn whose(&self) -> Option<String> {
        None
    }

    fn question_refused(&self) {}
}

impl Caller for () {}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub done: f64,
    pub total: Option<f64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    Form {
        message: String,
        schema: Value,
    },
    Link {
        message: String,
        url: String,
        id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Accept(Map<String, Value>),
    Decline,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub field: String,
    pub wrong: Wrong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrong {
    Missing,
    Unknown,
    Kind,
    Length,
    Range,
    Choice,
    Format,
}

impl Question {
    pub(crate) fn read(asked: ElicitRequestParams) -> Option<Question> {
        match asked {
            ElicitRequestParams::FormElicitationParams {
                message,
                requested_schema,
                ..
            } => Some(Question::Form {
                message,
                schema: serde_json::to_value(requested_schema).ok()?,
            }),
            ElicitRequestParams::UrlElicitationParams {
                message,
                url,
                elicitation_id,
                ..
            } => {
                let opens = Url::parse(&url).is_ok_and(|url| {
                    matches!(url.scheme(), "https" | "http") && url.host().is_some()
                });
                opens.then_some(Question::Link {
                    message,
                    url,
                    id: Some(elicitation_id).filter(|id| !id.is_empty()),
                })
            }
            _ => None,
        }
    }

    pub fn problems(&self, content: &Map<String, Value>) -> Vec<Problem> {
        let Question::Form { schema, .. } = self else {
            return Vec::new();
        };
        let none = Map::new();
        let fields = schema["properties"].as_object().unwrap_or(&none);
        let missing = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|name| !content.contains_key(*name))
            .map(|name| (name.to_string(), Wrong::Missing));
        let wrong = content.iter().filter_map(|(name, value)| {
            let wrong = match fields.get(name) {
                Some(field) => wrong(field, value)?,
                None => Wrong::Unknown,
            };
            Some((name.clone(), wrong))
        });
        missing
            .chain(wrong)
            .map(|(field, wrong)| Problem { field, wrong })
            .collect()
    }
}

fn wrong(field: &Value, value: &Value) -> Option<Wrong> {
    let within = |n: Option<f64>, least: &str, most: &str| {
        n.is_some_and(|n| {
            field[least].as_f64().is_none_or(|least| n >= least)
                && field[most].as_f64().is_none_or(|most| n <= most)
        })
    };
    match field["type"].as_str() {
        Some("string") => {
            let Some(text) = value.as_str() else {
                return Some(Wrong::Kind);
            };
            if choices(field).is_some_and(|choices| !choices.contains(&text)) {
                return Some(Wrong::Choice);
            }
            let length = u32::try_from(text.chars().count()).ok().map(f64::from);
            if !within(length, "minLength", "maxLength") {
                return Some(Wrong::Length);
            }
            let fits = match field["format"].as_str() {
                Some("email") => text
                    .split_once('@')
                    .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty()),
                Some("uri") => Url::parse(text).is_ok(),
                _ => true,
            };
            (!fits).then_some(Wrong::Format)
        }
        Some(kind @ ("number" | "integer")) => match value.as_f64() {
            Some(n) if kind == "number" || n.fract() == 0.0 => {
                (!within(Some(n), "minimum", "maximum")).then_some(Wrong::Range)
            }
            _ => Some(Wrong::Kind),
        },
        Some("boolean") => (!value.is_boolean()).then_some(Wrong::Kind),
        Some("array") => {
            let Some(picked) = value.as_array() else {
                return Some(Wrong::Kind);
            };
            let choices = choices(&field["items"]).unwrap_or_default();
            if !picked
                .iter()
                .all(|pick| pick.as_str().is_some_and(|pick| choices.contains(&pick)))
            {
                return Some(Wrong::Choice);
            }
            let count = u32::try_from(picked.len()).ok().map(f64::from);
            (!within(count, "minItems", "maxItems")).then_some(Wrong::Length)
        }
        _ => None,
    }
}

fn choices(field: &Value) -> Option<Vec<&str>> {
    if let Some(plain) = field["enum"].as_array() {
        return Some(plain.iter().filter_map(Value::as_str).collect());
    }
    let titled = field["oneOf"].as_array().or(field["anyOf"].as_array())?;
    Some(titled.iter().filter_map(|c| c["const"].as_str()).collect())
}

pub(crate) async fn put(caller: &dyn Caller, asked: ElicitRequestParams) -> ElicitResult {
    let Some(question) = Question::read(asked) else {
        return ElicitResult::new(ElicitationAction::Cancel);
    };
    match caller.ask(question.clone()).await {
        Answer::Decline => ElicitResult::new(ElicitationAction::Decline),
        Answer::Cancel => ElicitResult::new(ElicitationAction::Cancel),
        Answer::Accept(content) => {
            let problems = question.problems(&content);
            if !problems.is_empty() {
                tracing::warn!(
                    ?problems,
                    "an answer to an MCP server's question doesn't fit"
                );
                return ElicitResult::new(ElicitationAction::Cancel);
            }
            let accepted = ElicitResult::new(ElicitationAction::Accept);
            match question {
                Question::Form { .. } => accepted.with_content(Value::Object(content)),
                Question::Link { .. } => accepted,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_answer_is_held_to_every_kind_of_field_the_spec_allows() {
        let question = Question::Form {
            message: String::new(),
            schema: json!({
                "type": "object",
                "required": ["name", "sure"],
                "properties": {
                    "name": {"type": "string", "minLength": 2, "maxLength": 4},
                    "mail": {"type": "string", "format": "email"},
                    "age": {"type": "integer", "minimum": 18, "maximum": 99},
                    "share": {"type": "number", "maximum": 1},
                    "sure": {"type": "boolean"},
                    "colour": {"type": "string", "enum": ["red", "blue"]},
                    "titled": {"type": "string", "oneOf": [{"const": "#f00", "title": "Red"}]},
                    "many": {"type": "array", "maxItems": 1, "items": {"type": "string", "enum": ["a", "b"]}},
                    "titles": {"type": "array", "items": {"anyOf": [{"const": "x", "title": "X"}]}},
                },
            }),
        };
        let problems = |content: Value| -> Vec<(String, Wrong)> {
            question
                .problems(content.as_object().unwrap())
                .into_iter()
                .map(|p| (p.field, p.wrong))
                .collect()
        };
        assert_eq!(
            problems(json!({
                "name": "Zoë", "sure": false, "mail": "a@b", "age": 18.0, "share": 0.5,
                "colour": "red", "titled": "#f00", "many": ["a"], "titles": ["x"],
            })),
            []
        );
        assert_eq!(
            problems(json!({
                "name": "x", "mail": "nobody", "age": 18.5, "share": 2, "colour": "green",
                "titled": "Red", "many": ["a", "b"], "titles": ["y"], "extra": 1,
            })),
            [
                ("sure", Wrong::Missing),
                ("age", Wrong::Kind),
                ("colour", Wrong::Choice),
                ("extra", Wrong::Unknown),
                ("mail", Wrong::Format),
                ("many", Wrong::Length),
                ("name", Wrong::Length),
                ("share", Wrong::Range),
                ("titled", Wrong::Choice),
                ("titles", Wrong::Choice),
            ]
            .map(|(field, wrong)| (field.to_string(), wrong))
        );
    }

    #[test]
    fn only_links_a_browser_should_open_reach_the_person() {
        let link = |url: &str| {
            let asked = json!({"mode": "url", "message": "m", "url": url});
            Question::read(serde_json::from_value(asked).unwrap())
        };
        assert!(link("https://example.com/connect").is_some());
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "nope",
            "data:text/html,x",
        ] {
            assert_eq!(link(bad), None, "{bad}");
        }
    }
}
