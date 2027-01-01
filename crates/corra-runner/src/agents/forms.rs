use corra_proto::*;
use serde_json::{Value, json};

const TYPED: [&str; 2] = ["_other", "_custom"];
const DONE: &str = "Done";
const NO: &str = "No";

pub struct Form {
    fields: Vec<Field>,
}

struct Field {
    key: String,
    kind: Kind,
    options: Vec<(String, String)>,
    other: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Many,
    Bool,
    Number,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}

pub fn of_schema(schema: &Value, order: &Value) -> Option<(Form, Vec<Question>)> {
    let props = schema["properties"].as_object()?;
    let types_for = |key: &str| {
        TYPED
            .iter()
            .any(|t| key.strip_suffix(t).is_some_and(|k| props.contains_key(k)))
    };
    let mut keys: Vec<&String> = props.keys().filter(|k| !types_for(k)).collect();
    keys.sort_by_key(|k| {
        let given = order.as_array().into_iter().flatten();
        let place = given.into_iter().position(|o| o == k.as_str());
        let number: Option<u64> = k.strip_prefix('q').and_then(|n| n.parse().ok());
        (place.unwrap_or(usize::MAX), number.unwrap_or(u64::MAX), *k)
    });
    let out: Option<Vec<(Field, Question)>> = keys
        .into_iter()
        .map(|key| {
            let typed = TYPED
                .iter()
                .map(|t| format!("{key}{t}"))
                .find(|k| props.contains_key(k));
            field(key, &props[key], typed)
        })
        .collect();
    let (fields, questions): (Vec<Field>, Vec<Question>) = out?.into_iter().unzip();
    (!fields.is_empty()).then_some((Form { fields }, questions))
}

pub fn of_tool(
    message: &Value,
    url: &Value,
    schema: &Value,
    order: &Value,
) -> Option<(Form, Vec<Question>)> {
    let message = message.as_str().unwrap_or_default().trim();
    if let Some(url) = url.as_str() {
        let options = [DONE, NO].map(|label| QuestionOption {
            label: label.into(),
            description: None,
        });
        let question = Question {
            question: format!("{message}\n{url}").trim().to_string(),
            header: None,
            options: options.to_vec(),
            multi_select: false,
            options_only: true,
        };
        return Some((Form { fields: vec![] }, vec![question]));
    }
    let (form, mut questions) = of_schema(schema, order)?;
    introduce(&mut questions, message);
    Some((form, questions))
}

pub fn introduce(questions: &mut [Question], message: &str) {
    let alone = questions.len() == 1;
    let Some(first) = questions.first_mut().filter(|_| !message.is_empty()) else {
        return;
    };
    if first.question == message {
        return;
    }
    if alone && first.header.is_none() {
        first.header = Some(std::mem::replace(&mut first.question, message.into()));
    } else {
        first.question = format!("{message}\n{}", first.question);
    }
}

fn field(key: &str, f: &Value, other: Option<String>) -> Option<(Field, Question)> {
    let kind = match f["type"].as_str()? {
        "array" => Kind::Many,
        "string" => Kind::Text,
        "boolean" => Kind::Bool,
        "number" | "integer" => Kind::Number,
        _ => return None,
    };
    let from = if kind == Kind::Many { &f["items"] } else { f };
    let mut options = vec![];
    let mut shown = vec![];
    let mut offer = |value: &str, label: Option<String>, description| {
        let label = label.unwrap_or_else(|| value.to_string());
        options.push((value.to_string(), label.clone()));
        shown.push(QuestionOption { label, description });
    };
    let listed = ["oneOf", "anyOf"].iter().find_map(|k| from[*k].as_array());
    for c in listed.into_iter().flatten() {
        if let Some(value) = c["const"].as_str() {
            offer(value, text(&c["title"]), text(&c["description"]));
        }
    }
    let plain = from["enum"].as_array().into_iter().flatten().enumerate();
    for (n, value) in plain {
        if let Some(value) = value.as_str() {
            offer(value, text(&from["enumNames"][n]), None);
        }
    }
    if kind == Kind::Bool {
        offer("true", Some("Yes".into()), None);
        offer("false", Some(NO.into()), None);
    }
    let (title, asked) = (text(&f["title"]), text(&f["description"]));
    let header = title.clone().filter(|_| asked.is_some());
    let question = Question {
        question: asked
            .or(title)
            .unwrap_or_else(|| "The agent has a question".into()),
        header,
        multi_select: kind == Kind::Many,
        options_only: other.is_none() && !options.is_empty(),
        options: shown,
    };
    let field = Field {
        key: key.to_string(),
        kind,
        options,
        other,
    };
    Some((field, question))
}

impl Form {
    pub fn reply(&self, response: &RequestResponse) -> Value {
        let RequestResponse::Answers { answers } = response else {
            return json!({ "action": "cancel" });
        };
        if !self.fields.is_empty() {
            return json!({ "action": "accept", "content": self.content(answers) });
        }
        let done = answers.iter().flatten().any(|a| a == DONE);
        json!({ "action": if done { "accept" } else { "decline" } })
    }

    fn content(&self, answers: &[Vec<String>]) -> Value {
        let mut content = serde_json::Map::new();
        for (f, picked) in self.fields.iter().zip(answers) {
            let mut values = vec![];
            let mut typed = vec![];
            for a in picked.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
                match f.options.iter().find(|(_, title)| title == a) {
                    Some((value, _)) => values.push(value.clone()),
                    None => typed.push(a.to_string()),
                }
            }
            let value = match f.kind {
                Kind::Many => (!values.is_empty()).then(|| json!(values)),
                Kind::Bool => values.first().map(|v| json!(v == "true")),
                Kind::Number => typed.first().and_then(|t| number(t)),
                Kind::Text => values.first().map(|v| json!(v)),
            };
            let answered = value.is_some();
            content.extend(value.map(|v| (f.key.clone(), v)));
            if typed.is_empty() || f.kind == Kind::Number {
                continue;
            }
            let free = f.kind == Kind::Text && !answered && f.options.is_empty();
            if let Some(key) = f.other.clone().or_else(|| free.then(|| f.key.clone())) {
                content.insert(key, json!(typed.join("\n")));
            }
        }
        Value::Object(content)
    }
}

fn number(said: &str) -> Option<Value> {
    let whole = said.parse::<i64>().ok().map(|n| json!(n));
    whole.or_else(|| said.parse::<f64>().ok().map(|n| json!(n)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(given: &[&[&str]]) -> RequestResponse {
        let given = given.iter();
        RequestResponse::Answers {
            answers: given
                .map(|a| a.iter().map(|s| s.to_string()).collect())
                .collect(),
        }
    }

    #[test]
    fn a_tools_form_is_answered_with_the_types_its_schema_asks_for() {
        let schema = json!({ "type": "object", "properties": {
            "when": { "type": "string", "enum": ["am", "pm"], "enumNames": ["Morning", "Evening"] },
            "guests": { "type": "integer", "title": "Guests" },
            "city": { "type": "string", "title": "City", "description": "Where to?" },
            "pets": { "type": "boolean", "title": "Pets?" },
        } });
        let order = json!(["city", "guests", "when", "pets"]);
        let (form, questions) =
            of_tool(&json!("Book a table"), &Value::Null, &schema, &order).unwrap();
        assert_eq!(questions[0].question, "Book a table\nWhere to?");
        assert_eq!(questions[3].options.len(), 2);
        assert_eq!(
            form.reply(&answers(&[&["Oslo"], &["4"], &["Evening"], &["No"]])),
            json!({ "action": "accept", "content": { "city": "Oslo", "guests": 4, "when": "pm", "pets": false } })
        );
        assert_eq!(
            form.reply(&RequestResponse::CANCELLED),
            json!({ "action": "cancel" })
        );
    }

    #[test]
    fn a_link_a_tool_wants_opened_shows_and_waits_for_a_yes() {
        let (form, questions) = of_tool(
            &json!("Sign in to the calendar"),
            &json!("https://calendar.example/sign-in"),
            &Value::Null,
            &Value::Null,
        )
        .unwrap();
        assert!(
            questions[0]
                .question
                .contains("https://calendar.example/sign-in")
        );
        assert_eq!(
            form.reply(&answers(&[&["Done"]])),
            json!({ "action": "accept" })
        );
        assert_eq!(
            form.reply(&answers(&[&["No"]])),
            json!({ "action": "decline" })
        );
    }
}
