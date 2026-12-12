use super::Fields;
use crate::custom_types::is_valid_field_key;
use serde_json::Value;

/// A single pass, even when a value itself contains template delimiters. Only
/// complete {{field}} tokens bind, leaving ordinary JSON and code samples alone.
fn tokens(
    mut text: &str,
    mut part: impl FnMut(&str, Option<&str>) -> Result<(), String>,
) -> Result<(), String> {
    while let Some((before, rest)) = text.split_once("{{") {
        // Show a literal double brace in a code sample without interpreting
        // its contents as a binding. Never scan inserted data a second time.
        if let Some(literal) = before.strip_suffix('\\') {
            part(literal, None)?;
            part("{{", None)?;
            text = rest;
            continue;
        }
        let Some((token, after)) = rest.split_once("}}") else {
            return Err("unterminated native UI template token".into());
        };
        let key = token.trim();
        if !is_valid_field_key(key) {
            return Err("invalid native UI template key".into());
        }
        part(before, Some(key))?;
        text = after;
    }
    part(text, None)
}

pub(super) fn check(v: &Value) -> Result<(), String> {
    match v {
        Value::Array(a) => a.iter().try_for_each(check),
        Value::Object(m) => m.values().try_for_each(check),
        Value::String(s) => tokens(s, |_, _| Ok(())),
        _ => Ok(()),
    }
}

pub(super) fn exact(text: &str) -> Option<&str> {
    let key = text.strip_prefix("{{")?.strip_suffix("}}")?.trim();
    is_valid_field_key(key).then_some(key)
}

fn charge(budget: &mut usize, n: usize) -> Result<(), String> {
    *budget = budget
        .checked_sub(n)
        .ok_or("native UI expansion too large")?;
    Ok(())
}

pub(super) fn resolve(v: &Value, data: &Fields, budget: &mut usize) -> Result<Value, String> {
    let read = |key: &str| {
        data.get(key)
            .ok_or_else(|| format!("missing native UI parameter {key}"))
    };
    match v {
        Value::Array(a) => a.iter().map(|item| resolve(item, data, budget)).collect(),
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| Ok((k.clone(), resolve(v, data, budget)?)))
            .collect::<Result<Fields, String>>()
            .map(Value::Object),
        Value::String(s) => {
            if let Some(key) = exact(s) {
                let value = read(key)?;
                charge(budget, value.to_string().len())?;
                return Ok(value.clone());
            }
            let mut out = String::new();
            tokens(s, |before, key| {
                charge(budget, before.len())?;
                out.push_str(before);
                if let Some(key) = key {
                    let value = read(key)?;
                    if value.is_array() || value.is_object() {
                        return Err("embed arrays and objects as whole tokens".into());
                    }
                    if let Some(text) = value.as_str() {
                        charge(budget, text.len())?;
                        out.push_str(text);
                    } else {
                        let scalar = value.to_string();
                        charge(budget, scalar.len())?;
                        out.push_str(&scalar);
                    }
                }
                Ok(())
            })?;
            Ok(Value::String(out))
        }
        _ => Ok(v.clone()),
    }
}
