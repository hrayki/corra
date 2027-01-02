use serde_json::{Value, json};

use crate::{
    AskedField, AskedForm, AskedKind, AskedOption, Question, QuestionOption, RequestResponse,
};

const TYPED: [&str; 2] = ["_other", "_custom"];
const DONE: &str = "Done";
const YES: &str = "Yes";
const NO: &str = "No";
const SKIP: &str = "Skip";
const SUGGESTED: &str = "Suggested";

pub struct Form {
    fields: Vec<Field>,
    agrees: Option<Agrees>,
}

#[derive(Clone, Copy, PartialEq)]
enum Agrees {
    Opened,
    Empty,
}

impl Agrees {
    fn label(self) -> &'static str {
        match self {
            Agrees::Opened => DONE,
            Agrees::Empty => YES,
        }
    }

    fn ask(self, question: String) -> (Form, Vec<Question>) {
        let options = [self.label(), NO].map(|label| QuestionOption {
            label: label.into(),
            description: None,
        });
        let question = Question {
            question,
            header: None,
            options: options.to_vec(),
            multi_select: false,
            options_only: true,
        };
        let form = Form {
            fields: vec![],
            agrees: Some(self),
        };
        (form, vec![question])
    }
}

struct Field {
    key: String,
    kind: Kind,
    options: Vec<(String, String)>,
    other: Option<String>,
}

impl Field {
    fn shown(&self, of: &Value, required: bool) -> AskedField {
        let kind = match (self.kind, of["format"].as_str()) {
            (Kind::Many, _) => AskedKind::Many,
            (Kind::Bool, _) => AskedKind::YesNo,
            (Kind::Number, _) if of["type"] == "integer" => AskedKind::WholeNumber,
            (Kind::Number, _) => AskedKind::Number,
            (Kind::Text, _) if !self.options.is_empty() => AskedKind::One,
            (Kind::Text, Some("email")) => AskedKind::Email,
            (Kind::Text, Some("uri")) => AskedKind::Link,
            (Kind::Text, Some("date")) => AskedKind::Date,
            (Kind::Text, Some("date-time")) => AskedKind::DateTime,
            (Kind::Text, _) => AskedKind::Text,
        };
        let (least, most) = match self.kind {
            Kind::Many => ("minItems", "maxItems"),
            Kind::Number => ("minimum", "maximum"),
            Kind::Text | Kind::Bool => ("minLength", "maxLength"),
        };
        let from = if self.kind == Kind::Many {
            &of["items"]
        } else {
            of
        };
        let described = ["oneOf", "anyOf"].iter().find_map(|k| from[*k].as_array());
        let about = |value: &str| {
            let mut all = described.into_iter().flatten();
            text(&all.find(|c| c["const"] == value)?["description"])
        };
        let options = self.options.iter().map(|(value, label)| AskedOption {
            label: label.clone(),
            about: about(value),
        });
        let label = |said: String| {
            let known = self.options.iter().find(|(value, _)| *value == said);
            known.map_or(said, |(_, label)| label.clone())
        };
        let default = &of["default"];
        let defaults = default
            .as_array()
            .map_or(std::slice::from_ref(default), |many| many);
        AskedField {
            label: text(&of["title"]).unwrap_or_else(|| self.key.clone()),
            about: text(&of["description"]),
            kind,
            options: options.filter(|_| kind != AskedKind::YesNo).collect(),
            required,
            default: defaults.iter().filter_map(said).map(label).collect(),
            min: of[least].as_f64(),
            max: of[most].as_f64(),
        }
    }
}

fn said(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(_) | Value::Number(_) => Some(v.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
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
    let form = Form {
        fields,
        agrees: None,
    };
    (!form.fields.is_empty()).then_some((form, questions))
}

pub fn of_tool(
    message: &Value,
    url: &Value,
    schema: &Value,
    order: &Value,
) -> Option<(Form, Vec<Question>)> {
    let message = message.as_str().unwrap_or_default().trim();
    if let Some(url) = url.as_str() {
        let asked = format!("{message}\n{url}").trim().to_string();
        return Some(Agrees::Opened.ask(asked));
    }
    if schema["properties"]
        .as_object()
        .is_some_and(|p| p.is_empty())
    {
        return Some(Agrees::Empty.ask(message.to_string()));
    }
    let (form, mut questions) = of_schema(schema, order)?;
    for (f, q) in form.fields.iter().zip(&mut questions) {
        suggest(f, q, &schema["properties"][&f.key]["default"]);
        let required = schema["required"].as_array().into_iter().flatten();
        if !required.into_iter().any(|r| r == f.key.as_str()) {
            may_skip(q);
        }
    }
    introduce(&mut questions, message);
    Some((form, questions))
}

fn suggest(f: &Field, q: &mut Question, default: &Value) {
    let many = default.as_array().cloned();
    for v in many.unwrap_or_else(|| vec![default.clone()]) {
        let Some(said) = said(&v) else { continue };
        let known = f.options.iter().position(|(value, _)| *value == said);
        match known.and_then(|n| q.options.get_mut(n)) {
            Some(o) => {
                o.description.get_or_insert_with(|| SUGGESTED.into());
            }
            None if f.options.is_empty() && !said.is_empty() => q.options.push(QuestionOption {
                label: said,
                description: Some(SUGGESTED.into()),
            }),
            None => {}
        }
    }
}

fn may_skip(q: &mut Question) {
    if !q.options.iter().any(|o| o.label == SKIP) {
        q.options.push(QuestionOption {
            label: SKIP.into(),
            description: None,
        });
    }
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
        offer("true", Some(YES.into()), None);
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
    pub fn shown(&self, server: &str, asked: &Value) -> AskedForm {
        let schema = &asked["requestedSchema"];
        let required = schema["required"].as_array().into_iter().flatten();
        let required: Vec<&str> = required.filter_map(Value::as_str).collect();
        let fields = self.fields.iter();
        AskedForm {
            server: server.to_string(),
            message: text(&asked["message"]).unwrap_or_default(),
            url: text(&asked["url"]),
            fields: fields
                .map(|f| {
                    let of = &schema["properties"][&f.key];
                    f.shown(of, required.contains(&f.key.as_str()))
                })
                .collect(),
        }
    }

    pub fn reply(&self, response: &RequestResponse) -> Value {
        let answers = match response {
            RequestResponse::Answers { answers } => answers,
            RequestResponse::Deny { .. } => return json!({ "action": "decline" }),
            RequestResponse::Allow { .. } | RequestResponse::Cancelled => {
                return json!({ "action": "cancel" });
            }
        };
        let Some(agrees) = self.agrees else {
            return json!({ "action": "accept", "content": self.content(answers) });
        };
        if !answers.iter().flatten().any(|a| a == agrees.label()) {
            return json!({ "action": "decline" });
        }
        match agrees {
            Agrees::Opened => json!({ "action": "accept" }),
            Agrees::Empty => json!({ "action": "accept", "content": {} }),
        }
    }

    fn content(&self, answers: &[Vec<String>]) -> Value {
        let mut content = serde_json::Map::new();
        for (f, picked) in self.fields.iter().zip(answers) {
            let mut values = vec![];
            let mut typed = vec![];
            for a in picked.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
                match f.options.iter().find(|(_, title)| title == a) {
                    Some((value, _)) => values.push(value.clone()),
                    None if a == SKIP => {}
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
            "email": { "type": "string", "title": "Email", "default": "me@desk.example" },
            "note": { "type": "string", "title": "Note" },
        }, "required": ["when", "guests", "city", "pets"] });
        let order = json!(["city", "guests", "when", "pets", "email", "note"]);
        let (form, questions) =
            of_tool(&json!("Book a table"), &Value::Null, &schema, &order).unwrap();
        assert_eq!(questions[0].question, "Book a table\nWhere to?");
        assert_eq!(questions[3].options.len(), 2);
        let offered = |n: usize| {
            let options = questions[n].options.iter();
            options.map(|o| o.label.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(offered(0), [""; 0]);
        assert_eq!(offered(4), ["me@desk.example", "Skip"]);
        let picked = [
            &["Oslo"][..],
            &["4"],
            &["Evening"],
            &["No"],
            &["me@desk.example"],
            &["Skip"],
        ];
        assert_eq!(
            form.reply(&answers(&picked)),
            json!({ "action": "accept", "content": {
                "city": "Oslo", "guests": 4, "when": "pm", "pets": false, "email": "me@desk.example",
            } })
        );
        assert_eq!(
            form.reply(&RequestResponse::Cancelled),
            json!({ "action": "cancel" })
        );
    }

    #[test]
    fn a_form_says_what_each_field_takes() {
        let asked = json!({ "message": "Book a table", "requestedSchema": {
            "type": "object", "required": ["when", "guests"], "properties": {
                "guests": { "type": "integer", "title": "Guests", "minimum": 1, "maximum": 8, "default": 2 },
                "mail": { "type": "string", "format": "email", "description": "For the receipt" },
                "pets": { "type": "boolean", "title": "Pets", "default": false },
                "when": { "type": "string", "oneOf": [
                    { "const": "am", "title": "Morning", "description": "Before noon" },
                    { "const": "pm", "title": "Evening" },
                ], "default": "pm" },
                "with": { "type": "array", "maxItems": 2, "items": { "enum": ["salt", "oil"] } },
            },
        } });
        let schema = &asked["requestedSchema"];
        let (form, questions) =
            of_tool(&asked["message"], &Value::Null, schema, &Value::Null).unwrap();
        let shown = serde_json::to_value(form.shown("desk", &asked)).unwrap();
        assert_eq!(
            shown,
            json!({ "server": "desk", "message": "Book a table", "fields": [
                { "label": "Guests", "kind": "whole_number", "required": true, "default": ["2"], "min": 1.0, "max": 8.0 },
                { "label": "mail", "about": "For the receipt", "kind": "email", "required": false },
                { "label": "Pets", "kind": "yes_no", "required": false, "default": ["No"] },
                { "label": "when", "kind": "one", "required": true, "default": ["Evening"], "options": [
                    { "label": "Morning", "about": "Before noon" }, { "label": "Evening" },
                ] },
                { "label": "with", "kind": "many", "required": false, "max": 2.0,
                  "options": [{ "label": "salt" }, { "label": "oil" }] },
            ] })
        );
        assert_eq!(questions.len(), 5);
        let picked = [&["4"][..], &[], &["No"], &["Evening"], &["oil"]];
        assert_eq!(
            form.reply(&answers(&picked))["content"],
            json!({ "guests": 4, "pets": false, "when": "pm", "with": ["oil"] })
        );
        assert_eq!(
            form.reply(&RequestResponse::Deny { message: None }),
            json!({ "action": "decline" })
        );
    }

    #[test]
    fn a_form_without_fields_asks_for_a_yes() {
        let empty = json!({ "type": "object", "properties": {} });
        let (form, questions) = of_tool(
            &json!("Delete 3 notes?"),
            &Value::Null,
            &empty,
            &Value::Null,
        )
        .unwrap();
        assert_eq!(questions[0].question, "Delete 3 notes?");
        assert_eq!(
            form.reply(&answers(&[&["Yes"]])),
            json!({ "action": "accept", "content": {} })
        );
        assert_eq!(
            form.reply(&answers(&[&["No"]])),
            json!({ "action": "decline" })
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
