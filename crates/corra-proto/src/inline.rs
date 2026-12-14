use base64::Engine;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::Value;

const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub struct Inline {
    pub media_type: String,
    pub bytes: Vec<u8>,
    pub readable: bool,
}

impl Inline {
    pub fn name(&self, n: usize) -> String {
        let ext = match self.media_type.as_str() {
            "image/jpeg" => "jpg",
            "image/svg+xml" => "svg",
            t => t.strip_prefix("image/").unwrap_or("img"),
        };
        let ext: String = ext.chars().filter(char::is_ascii_alphanumeric).collect();
        format!("image-{n}.{}", if ext.is_empty() { "img" } else { &ext })
    }
}

const LISTS: [&str; 3] = ["input", "content", "images"];

pub fn inline_images(v: &mut Value) -> Vec<&mut Value> {
    let mut found = vec![];
    if v.is_array() {
        list(v, &mut found);
    } else {
        walk(v, &mut found);
    }
    found
}

fn walk<'a>(v: &'a mut Value, found: &mut Vec<&'a mut Value>) {
    match v {
        Value::Object(fields) => {
            for (key, field) in fields.iter_mut() {
                if LISTS.contains(&key.as_str()) {
                    list(field, found);
                } else {
                    walk(field, found);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                walk(item, found);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn list<'a>(v: &'a mut Value, found: &mut Vec<&'a mut Value>) {
    let Value::Array(items) = v else {
        return walk(v, found);
    };
    for item in items {
        if is_inline(item) {
            found.push(item);
        } else {
            walk(item, found);
        }
    }
}

fn is_inline(v: &Value) -> bool {
    let Value::Object(fields) = v else {
        return false;
    };
    fields.len() == 3
        && fields.get("type").and_then(Value::as_str) == Some("image")
        && fields.get("media_type").is_some_and(Value::is_string)
        && fields.get("data").is_some_and(Value::is_string)
}

pub fn read(part: &Value) -> Option<Inline> {
    let media_type = part.get("media_type")?.as_str()?.to_string();
    let data = part.get("data")?.as_str()?;
    let clean: Vec<u8> = data
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    Some(match LENIENT.decode(&clean) {
        Ok(bytes) => Inline {
            media_type,
            bytes,
            readable: true,
        },
        Err(_) => Inline {
            media_type,
            bytes: data.as_bytes().to_vec(),
            readable: false,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_old_inline_shape_wherever_it_sits_and_keeps_unreadable_data_as_it_was() {
        let mut msg = json!({
            "t": "event",
            "event": {
                "kind": "item_completed",
                "item": {
                    "type": "tool_call",
                    "input": { "type": "image", "media_type": "image/png", "data": "AAEC", "source": "x" },
                    "arguments": [{ "type": "image", "media_type": "image/png", "data": "AAEC" }],
                    "output": { "images": [
                        { "type": "image", "media_type": "image/png", "data": "AA\nEC" },
                        { "type": "image", "media_type": "image/gif", "data": "not base64!" },
                    ] }
                }
            },
            "input": [{ "type": "text", "text": "hi" }, { "type": "image", "media_type": "image/jpeg", "data": "AAEC" }]
        });
        let found: Vec<Inline> = inline_images(&mut msg)
            .into_iter()
            .map(|p| read(p).unwrap())
            .collect();
        let got: Vec<(&str, &[u8], bool)> = found
            .iter()
            .map(|i| (i.media_type.as_str(), i.bytes.as_slice(), i.readable))
            .collect();
        assert_eq!(
            got,
            [
                ("image/png", &[0u8, 1, 2][..], true),
                ("image/gif", b"not base64!", false),
                ("image/jpeg", &[0, 1, 2], true),
            ]
        );
        assert_eq!(found[2].name(3), "image-3.jpg");
        let mut row = json!([{ "type": "image", "media_type": "image/png", "data": "AAEC" }]);
        assert_eq!(inline_images(&mut row).len(), 1);
    }
}
