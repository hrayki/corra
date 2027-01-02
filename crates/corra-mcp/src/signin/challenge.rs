#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Challenge {
    pub(crate) error: Option<String>,
    pub(crate) scopes: Vec<String>,
    pub(crate) metadata: Option<String>,
}

impl Challenge {
    pub(crate) fn read(header: &str) -> Challenge {
        let mut challenge = Challenge::default();
        let mut bearer = false;
        let mut rest = header;
        while let Some(word) = next(&mut rest) {
            match word {
                Word::Scheme(name) => bearer = name.eq_ignore_ascii_case("bearer"),
                Word::Parameter(name, value) if bearer => {
                    match name.to_ascii_lowercase().as_str() {
                        "error" => challenge.error = Some(value),
                        "scope" => {
                            challenge.scopes = value.split_whitespace().map(String::from).collect();
                        }
                        "resource_metadata" => challenge.metadata = Some(value),
                        _ => {}
                    }
                }
                Word::Parameter(..) => {}
            }
        }
        challenge
    }

    pub(crate) fn wants_more_scopes(&self) -> bool {
        self.error.as_deref() == Some("insufficient_scope")
    }
}

enum Word<'a> {
    Scheme(&'a str),
    Parameter(&'a str, String),
}

fn next<'a>(rest: &mut &'a str) -> Option<Word<'a>> {
    *rest = rest.trim_start_matches([' ', '\t', ',']);
    if rest.is_empty() {
        return None;
    }
    let end = rest.find([' ', '\t', ',', '=']).unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    let Some(value) = after.trim_start().strip_prefix('=') else {
        *rest = after;
        return Some(Word::Scheme(name));
    };
    let value = value.trim_start();
    let Some(quoted) = value.strip_prefix('"') else {
        let end = value.find([' ', '\t', ',']).unwrap_or(value.len());
        *rest = &value[end..];
        return Some(Word::Parameter(name, value[..end].to_string()));
    };
    let mut text = String::new();
    let mut characters = quoted.char_indices();
    *rest = "";
    while let Some((i, c)) = characters.next() {
        match c {
            '"' => {
                *rest = &quoted[i + 1..];
                break;
            }
            '\\' => text.extend(characters.next().map(|(_, c)| c)),
            c => text.push(c),
        }
    }
    Some(Word::Parameter(name, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(header: &str) -> (Option<String>, Vec<String>, Option<String>) {
        let c = Challenge::read(header);
        (c.error, c.scopes, c.metadata)
    }

    #[test]
    fn challenges_that_real_servers_send_are_read() {
        let figma = r#"Bearer resource_metadata="https://mcp.figma.com/.well-known/oauth-protected-resource",scope="mcp:connect",authorization_uri="https://api.figma.com/.well-known/oauth-authorization-server""#;
        assert_eq!(
            read(figma),
            (
                None,
                vec!["mcp:connect".into()],
                Some("https://mcp.figma.com/.well-known/oauth-protected-resource".into())
            )
        );
        let atlassian = r#"Bearer realm="OAuth", error="invalid_token", error_description="Missing or invalid access token""#;
        assert_eq!(
            read(atlassian),
            (Some("invalid_token".into()), vec![], None)
        );
        let cloudflare = r#"Bearer realm="OAuth", resource_metadata="https://mcp.cloudflare.com/.well-known/oauth-protected-resource/mcp", scope="user:read account:read""#;
        assert_eq!(
            read(cloudflare).1,
            vec!["user:read".to_string(), "account:read".to_string()]
        );
    }

    #[test]
    fn only_the_bearer_part_counts_and_odd_headers_end() {
        let mixed = r#"Basic realm="a, \"b\" scope=x", Bearer scope=files:read, error=insufficient_scope, Digest scope="other""#;
        assert_eq!(
            read(mixed),
            (
                Some("insufficient_scope".into()),
                vec!["files:read".into()],
                None
            )
        );
        for odd in [
            "",
            "Bearer",
            "Bearer scope=\"never closed",
            "=",
            "Bearer =x,,=",
            "é=\"ü\\",
        ] {
            let _read = Challenge::read(odd);
        }
    }
}
