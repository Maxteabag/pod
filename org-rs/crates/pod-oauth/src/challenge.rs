//! WWW-Authenticate may contain several schemes in one field. Commas
//! inside quoted values are data, and parameters belong to one challenge.
use super::{Error, Result};
use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};

#[derive(Default)]
pub(crate) struct Challenge {
    pub metadata: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
}

fn decode(raw: &str) -> Result<String> {
    let Some(quoted) = raw.strip_prefix('"') else {
        if raw.is_empty() || raw.contains([' ', '\t', '"']) {
            return Err(Error::upstream());
        }
        return Ok(raw.to_owned());
    };
    let mut value = String::new();
    let mut chars = quoted
        .strip_suffix('"')
        .ok_or_else(Error::upstream)?
        .chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => value.push(chars.next().ok_or_else(Error::upstream)?),
            '"' => return Err(Error::upstream()),
            _ => value.push(c),
        }
    }
    Ok(value)
}

pub(crate) fn bearer(headers: &HeaderMap) -> Result<Challenge> {
    let mut choices = Vec::new();
    let mut active = false;
    for field in headers.get_all(WWW_AUTHENTICATE) {
        let line = field.to_str().map_err(|_| Error::upstream())?;
        let (mut quoted, mut escaped) = (false, false);
        for part in line.split(|c| {
            if escaped {
                escaped = false;
            } else if c == '"' {
                quoted = !quoted;
            } else if quoted && c == '\\' {
                escaped = true;
            }
            c == ',' && !quoted
        }) {
            let mut param = part.trim();
            if param.is_empty() {
                continue;
            }
            let first = param.split([' ', '\t', '=']).next().unwrap_or_default();
            let rest = param[first.len()..].trim_start();
            if !rest.starts_with('=') {
                // Do not splice a scope or metadata URL from another challenge.
                active = first.eq_ignore_ascii_case("Bearer");
                if active {
                    choices.push(Challenge::default());
                }
                param = rest;
            }
            if !active {
                continue;
            }
            let Some((key, value)) = param.split_once('=') else {
                continue;
            };
            let selected = choices.last_mut().ok_or_else(Error::upstream)?;
            let slot = match key.trim().to_ascii_lowercase().as_str() {
                "resource_metadata" => &mut selected.metadata,
                "scope" => &mut selected.scope,
                "error" => &mut selected.error,
                _ => continue,
            };
            if slot.replace(decode(value.trim())?).is_some() {
                return Err(Error::upstream());
            }
        }
        if quoted || escaped {
            return Err(Error::upstream());
        }
    }
    // Prefer an advertised metadata URL, even after a realm-only Bearer.
    // Retain wire order among equally informative challenges.
    Ok(choices
        .into_iter()
        .rev()
        .max_by_key(|c| (c.metadata.is_some(), c.error.is_some(), c.scope.is_some()))
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_the_bearer_challenge_across_combined_and_repeated_fields() {
        let mut headers = HeaderMap::new();
        headers.append(WWW_AUTHENTICATE, r#"Basic realm="one, two", bEaReR realm="a\",b", resource_metadata = "https://example.org/a,b""#.parse().unwrap());
        headers.append(
            WWW_AUTHENTICATE,
            r#"scope="a,b c", Basic realm="other", scope="wrong""#
                .parse()
                .unwrap(),
        );
        let result = bearer(&headers).unwrap();
        assert_eq!(result.metadata.as_deref(), Some("https://example.org/a,b"));
        assert_eq!(result.scope.as_deref(), Some("a,b c"));
    }

    #[test]
    fn rejects_ambiguous_or_unterminated_bearer_parameters() {
        for value in [
            r#"Bearer scope="read", Scope="write""#,
            r#"Bearer resource_metadata="unterminated"#,
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(WWW_AUTHENTICATE, value.parse().unwrap());
            assert!(bearer(&headers).is_err());
        }
    }

    #[test]
    fn later_metadata_does_not_inherit_another_realms_scope() {
        let mut headers = HeaderMap::new();
        headers.append(
            WWW_AUTHENTICATE,
            r#"Bearer realm="other", scope="unrelated""#.parse().unwrap(),
        );
        headers.append(
            WWW_AUTHENTICATE,
            r#"Bearer realm="mcp", resource_metadata="https://example.org/mcp""#
                .parse()
                .unwrap(),
        );
        let result = bearer(&headers).unwrap();
        assert_eq!(result.metadata.as_deref(), Some("https://example.org/mcp"));
        assert_eq!(result.scope, None);
    }
}
