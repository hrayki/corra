use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value};

pub fn check(tool: &str, schema: &Value, input: Value) -> Result<Value> {
    let Value::Object(fields) = input else {
        bail!("{tool} takes an object of named fields");
    };
    object(tool, schema, fields).map(Value::Object)
}

fn object(at: &str, schema: &Value, given: Map<String, Value>) -> Result<Map<String, Value>> {
    let empty = Map::new();
    let known = schema["properties"].as_object().unwrap_or(&empty);
    let mut out = Map::new();
    for (key, value) in given {
        let Some(wanted) = known.get(&key) else {
            let names: Vec<&str> = known.keys().map(String::as_str).collect();
            let takes = match names.as_slice() {
                [] => "nothing".to_string(),
                names => names.join(", "),
            };
            bail!("unknown field {key}; {at} takes {takes}");
        };
        if !value.is_null() {
            out.insert(key.clone(), fitted(&key, wanted, value)?);
        }
    }
    for key in schema["required"].as_array().into_iter().flatten() {
        if let Some(key) = key.as_str()
            && !out.contains_key(key)
        {
            bail!("{key} is required");
        }
    }
    Ok(out)
}

fn fitted(at: &str, schema: &Value, value: Value) -> Result<Value> {
    let kind = schema["type"].as_str().unwrap_or_default();
    let value = read_as(kind, value);
    let (fits, wanted) = match kind {
        "string" => (value.is_string(), "text"),
        "boolean" => (value.is_boolean(), "true or false"),
        "integer" => (value.is_i64() || value.is_u64(), "a whole number"),
        "number" => (value.is_number(), "a number"),
        "array" => (value.is_array(), "a list"),
        "object" => (value.is_object(), "an object of named fields"),
        _ => (true, ""),
    };
    if !fits {
        bail!("{at} must be {wanted}");
    }
    if let Some(choices) = schema["enum"].as_array()
        && !choices.contains(&value)
    {
        let names: Vec<&str> = choices.iter().filter_map(Value::as_str).collect();
        return Err(anyhow!("{at} must be one of {}", names.join(", ")));
    }
    if let Value::Object(fields) = value {
        return object(at, schema, fields).map(Value::Object);
    }
    let Value::Array(items) = value else {
        return Ok(value);
    };
    items
        .into_iter()
        .enumerate()
        .map(|(n, item)| fitted(&format!("{at}[{n}]"), &schema["items"], item))
        .collect::<Result<Vec<_>>>()
        .map(Value::Array)
}

fn read_as(kind: &str, value: Value) -> Value {
    if kind == "array" && value.is_string() {
        return Value::Array(vec![value]);
    }
    if !matches!(kind, "boolean" | "integer" | "number") {
        return value;
    }
    let value = value
        .as_str()
        .and_then(|text| serde_json::from_str(text.trim().trim_start_matches('#')).ok())
        .filter(|v: &Value| v.is_boolean() || v.is_number())
        .unwrap_or(value);
    let whole = value
        .as_f64()
        .filter(|x| kind == "integer" && value.is_f64() && x.fract() == 0.0 && x.abs() < 9e15);
    whole.map_or(value, |x| (x as i64).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "limit": { "type": "integer" },
                "minutes": { "type": "number" },
                "on": { "type": "boolean" },
                "state": { "type": "string", "enum": ["open", "closed"] },
                "ids": { "type": "array", "items": { "type": "string" } },
                "threads": { "type": "array", "items": {
                    "type": "object",
                    "properties": { "prompt": { "type": "string" } },
                    "required": ["prompt"]
                } }
            },
            "required": ["name"]
        })
    }

    #[test]
    fn input_a_tool_would_ignore_or_misread_is_refused() {
        for bad in [
            json!([]),
            json!({}),
            json!({ "name": null }),
            json!({ "name": 3 }),
            json!({ "name": "x", "nmae": "y" }),
            json!({ "name": "x", "limit": "many" }),
            json!({ "name": "x", "limit": 1.5 }),
            json!({ "name": "x", "on": "yes" }),
            json!({ "name": "x", "on": 1 }),
            json!({ "name": "x", "state": "merged" }),
            json!({ "name": "x", "ids": [1] }),
            json!({ "name": "x", "threads": [{ "prompt": "p", "on": "box" }] }),
            json!({ "name": "x", "threads": [{}] }),
        ] {
            assert!(check("t", &schema(), bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_value_sent_as_text_is_read_as_what_the_field_takes() {
        let given = json!({
            "name": "007", "limit": "#3", "minutes": "1.5", "on": "true", "ids": "a", "state": null
        });
        assert_eq!(
            check("t", &schema(), given).unwrap(),
            json!({ "name": "007", "limit": 3, "minutes": 1.5, "on": true, "ids": ["a"] })
        );
        let whole = check("t", &schema(), json!({ "name": "x", "limit": 3.0 })).unwrap();
        assert_eq!(whole["limit"], 3);
    }
}
