use axum::http::HeaderMap;
use corra_proto::UsageWindow;
use serde_json::Value;

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn header_pct(headers: &HeaderMap, names: &[&str]) -> Option<f64> {
    for name in names {
        if let Some(v) = header_str(headers, name)
            && let Ok(n) = v.parse::<f64>()
            && n.is_finite()
        {
            let pct = if n <= 1.0 { n * 100.0 } else { n };
            return Some(pct.clamp(0.0, 100.0));
        }
    }
    None
}

fn header_reset_ms(headers: &HeaderMap, name: &str) -> Option<i64> {
    epoch_ms(header_str(headers, name)?.parse().ok()?)
}

pub fn epoch_ms(at: i64) -> Option<i64> {
    match at {
        ..=0 => None,
        1..10_000_000_000 => Some(at * 1000),
        _ => Some(at),
    }
}

fn title_case(s: &str) -> String {
    s.split('_')
        .filter(|p| !p.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn key_of(bucket: &str) -> String {
    let bucket = bucket.replace('-', "_");
    if bucket == "7d_oi" {
        return "seven_day_overage_included".into();
    }
    if let Some(rest) = bucket.strip_prefix("7d_") {
        return format!("seven_day_{rest}");
    }
    if let Some(rest) = bucket.strip_prefix("5h_") {
        return format!("five_hour_{rest}");
    }
    bucket
}

fn label_of(key: &str) -> String {
    match key {
        "five_hour" => "5-hour".into(),
        "seven_day" => "Weekly".into(),
        "seven_day_overage_included" => "Weekly (Fable)".into(),
        "seven_day_oauth_apps" => "OAuth apps".into(),
        "extra_usage" => "Extra usage".into(),
        other => {
            if let Some(rest) = other.strip_prefix("seven_day_") {
                format!("Weekly ({})", title_case(rest))
            } else if let Some(rest) = other.strip_prefix("five_hour_") {
                format!("5-hour ({})", title_case(rest))
            } else {
                title_case(other)
            }
        }
    }
}

pub fn in_event(info: &Value) -> Vec<UsageWindow> {
    if let Some(many) = info["unifiedWindows"].as_object().filter(|m| !m.is_empty()) {
        return many
            .iter()
            .filter_map(|(key, w)| event_window(key, w))
            .collect();
    }
    let key = info["rateLimitType"].as_str().unwrap_or("limit");
    event_window(key, info).into_iter().collect()
}

fn event_window(key: &str, w: &Value) -> Option<UsageWindow> {
    let blocked = w["status"] == "rejected";
    let used_pct = w["utilization"]
        .as_f64()
        .filter(|u| u.is_finite())
        .map(|u| (if u <= 1.0 { u * 100.0 } else { u }).clamp(0.0, 100.0));
    let resets_at = w["resetsAt"].as_i64().and_then(epoch_ms);
    if used_pct.is_none() && resets_at.is_none() && !blocked {
        return None;
    }
    Some(UsageWindow {
        source: None,
        key: key.to_string(),
        label: label_of(key),
        used_pct: if blocked {
            used_pct.filter(|p| *p > 0.0).or(Some(100.0))
        } else {
            used_pct
        },
        resets_at,
        blocked,
        detail: None,
    })
}

pub fn in_headers(headers: &HeaderMap) -> Vec<UsageWindow> {
    let specs: &[(&str, &str, &[&str], &str, &str)] = &[
        (
            "five_hour",
            "5-hour",
            &[
                "anthropic-ratelimit-unified-5h-utilization",
                "anthropic-ratelimit-unified-grace-5h-utilization",
            ],
            "anthropic-ratelimit-unified-5h-reset",
            "anthropic-ratelimit-unified-5h-status",
        ),
        (
            "seven_day",
            "Weekly",
            &[
                "anthropic-ratelimit-unified-7d-utilization",
                "anthropic-ratelimit-unified-grace-7d-utilization",
            ],
            "anthropic-ratelimit-unified-7d-reset",
            "anthropic-ratelimit-unified-7d-status",
        ),
    ];
    let overall_rejected =
        header_str(headers, "anthropic-ratelimit-unified-status") == Some("rejected");
    let claim = header_str(headers, "anthropic-ratelimit-unified-representative-claim");
    let mut out = Vec::new();
    for &(key, label, util_names, reset_name, status_name) in specs {
        let mut used_pct = header_pct(headers, util_names);
        let resets_at = header_reset_ms(headers, reset_name);
        let status = header_str(headers, status_name);
        let blocked = status == Some("rejected")
            || (overall_rejected
                && (claim == Some(key)
                    || (claim == Some("5h") && key == "five_hour")
                    || (claim == Some("7d") && key == "seven_day")));
        if blocked && used_pct.is_none_or(|p| p == 0.0) {
            used_pct = Some(100.0);
        }
        if used_pct.is_none() && resets_at.is_none() && !blocked {
            continue;
        }
        out.push(UsageWindow {
            source: None,
            key: key.to_string(),
            label: label.to_string(),
            used_pct,
            resets_at,
            blocked,
            detail: None,
        });
    }
    let mut extra_buckets: Vec<String> = Vec::new();
    for name in headers.keys() {
        let s = name.as_str();
        if let Some(mid) = s
            .strip_prefix("anthropic-ratelimit-unified-")
            .and_then(|r| r.strip_suffix("-utilization"))
        {
            if matches!(mid, "5h" | "7d" | "grace-5h" | "grace-7d" | "overage")
                || mid.starts_with("grace-")
                || extra_buckets.iter().any(|b| b == mid)
            {
                continue;
            }
            extra_buckets.push(mid.to_string());
        }
    }
    extra_buckets.sort();
    for bucket in extra_buckets {
        let util_name = format!("anthropic-ratelimit-unified-{bucket}-utilization");
        let reset_name = format!("anthropic-ratelimit-unified-{bucket}-reset");
        let status_name = format!("anthropic-ratelimit-unified-{bucket}-status");
        let key = key_of(&bucket);
        let mut used_pct = header_pct(headers, &[util_name.as_str()]);
        let resets_at = header_reset_ms(headers, &reset_name);
        let status = header_str(headers, &status_name);
        let blocked = status == Some("rejected")
            || (overall_rejected
                && (claim == Some(bucket.as_str()) || claim == Some(key.as_str())));
        if blocked && used_pct.is_none_or(|p| p == 0.0) {
            used_pct = Some(100.0);
        }
        if used_pct.is_none() && resets_at.is_none() && !blocked {
            continue;
        }
        if out.iter().any(|w| w.key == key) {
            continue;
        }
        out.push(UsageWindow {
            source: None,
            label: label_of(&key),
            key,
            used_pct,
            resets_at,
            blocked,
            detail: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_fable_bucket_gets_claude_codes_key_and_name() {
        let mut h = HeaderMap::new();
        h.insert(
            "anthropic-ratelimit-unified-7d_oi-utilization",
            "0.02".parse().unwrap(),
        );
        h.insert(
            "anthropic-ratelimit-unified-7d_oi-reset",
            "1796400000".parse().unwrap(),
        );
        let w = in_headers(&h);
        assert_eq!(
            w.iter()
                .map(|w| (w.key.as_str(), w.label.as_str(), w.used_pct))
                .collect::<Vec<_>>(),
            [("seven_day_overage_included", "Weekly (Fable)", Some(2.0))]
        );
    }

    #[test]
    fn a_rejected_window_is_full_and_the_others_keep_their_own_use() {
        let info = json!({
            "rateLimitType": "five_hour", "resetsAt": 1_796_000_000, "status": "rejected",
            "unifiedWindows": {
                "five_hour": { "resetsAt": 1_796_000_000, "status": "rejected", "utilization": 0 },
                "seven_day": { "resetsAt": 1_796_400_000, "status": "allowed", "utilization": 0.25 }
            }
        });
        let read = |info: &Value| {
            in_event(info)
                .into_iter()
                .map(|w| (w.key, w.label, w.used_pct, w.resets_at, w.blocked))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            read(&info),
            [
                (
                    "five_hour".to_string(),
                    "5-hour".to_string(),
                    Some(100.0),
                    Some(1_796_000_000_000),
                    true
                ),
                (
                    "seven_day".to_string(),
                    "Weekly".to_string(),
                    Some(25.0),
                    Some(1_796_400_000_000),
                    false
                ),
            ]
        );
        let fable = json!({
            "status": "allowed", "rateLimitType": "seven_day_overage_included",
            "utilization": 0.02, "resetsAt": 1_796_400_000
        });
        assert_eq!(read(&fable)[0].1, "Weekly (Fable)");
    }
}
