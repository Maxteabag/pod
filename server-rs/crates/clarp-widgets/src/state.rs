use serde_json::{Number, Value, json};

use crate::validate::binding_key;
use crate::{Error, MAX_SPEC_BYTES, Node, WidgetNode, WidgetSpec};

#[derive(Debug)]
pub enum StateAction<'a> {
    Increment { key: &'a str, delta: &'a Number },
    Toggle { key: &'a str },
    Set { key: &'a str, value: &'a Value },
}

impl<'a> StateAction<'a> {
    pub fn parse(action: &str, payload: &'a Value) -> Result<Option<Self>, Error> {
        if !matches!(action, "state_inc" | "state_toggle" | "state_set") {
            return Ok(None);
        }
        let key = payload["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .ok_or(Error::Invalid("widget state action requires a key"))?;
        let action = match action {
            "state_inc" => {
                let Value::Number(delta) = &payload["delta"] else {
                    return Err(Error::Invalid("state_inc requires numeric delta"));
                };
                Self::Increment { key, delta }
            }
            "state_toggle" => Self::Toggle { key },
            _ => Self::Set {
                key,
                value: payload
                    .get("value")
                    .ok_or(Error::Invalid("state_set requires value"))?,
            },
        };
        Ok(Some(action))
    }

    pub(crate) fn apply(self, mut state: Value) -> Result<Value, Error> {
        let fields = state
            .as_object_mut()
            .ok_or(Error::Invalid("state actions require a JSON object"))?;
        let (key, next) = match self {
            Self::Toggle { key } => {
                let current = match fields.get(key) {
                    None => false,
                    Some(Value::Bool(value)) => *value,
                    _ => {
                        return Err(Error::Invalid(
                            "state_toggle requires a Boolean state value",
                        ));
                    }
                };
                (key, json!(!current))
            }
            Self::Increment { key, delta } => {
                let current = match fields.get(key) {
                    None => Number::from(0),
                    Some(Value::Number(value)) => value.clone(),
                    _ => return Err(Error::Invalid("state_inc requires a numeric state value")),
                };
                (key, Value::Number(add(&current, delta)?))
            }
            Self::Set { key, value } => (key, value.clone()),
        };
        fields.insert(key.to_string(), next);
        Ok(state)
    }
}

fn add(left: &Number, right: &Number) -> Result<Number, Error> {
    fn integer(n: &Number) -> Option<i128> {
        n.as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
    }

    let result = match (integer(left), integer(right)) {
        (Some(a), Some(b)) => {
            let sum = a + b;
            i64::try_from(sum)
                .map(Number::from)
                .ok()
                .or_else(|| u64::try_from(sum).map(Number::from).ok())
        }
        _ => left
            .as_f64()
            .zip(right.as_f64())
            .and_then(|(a, b)| Number::from_f64(a + b)),
    };
    result.ok_or(Error::Invalid("widget state increment overflow"))
}

impl WidgetSpec {
    pub fn bind(mut self, state: &Value) -> Result<Self, Error> {
        let mut budget = MAX_SPEC_BYTES;
        for layout in [
            &mut self.small,
            &mut self.medium,
            &mut self.large,
            &mut self.body,
        ]
        .into_iter()
        .flatten()
        {
            bind_node(layout, state, &mut budget)?;
        }
        let encoded = serde_json::to_vec(&self)
            .map_err(|_| Error::Invalid("invalid rendered widget spec"))?;
        if encoded.len() > MAX_SPEC_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(self)
    }
}

fn bind_node(node: &mut WidgetNode, state: &Value, budget: &mut usize) -> Result<(), Error> {
    match &mut node.content {
        Node::Vstack { children, .. }
        | Node::Hstack { children, .. }
        | Node::Zstack { children, .. } => {
            for child in children {
                bind_node(child, state, budget)?;
            }
        }
        Node::Text { text, .. } | Node::Badge { text, .. } => bind_text(text, state, budget)?,
        Node::Metric {
            value,
            label,
            delta,
            ..
        } => {
            bind_text(value, state, budget)?;
            for text in [label, delta].into_iter().flatten() {
                bind_text(text, state, budget)?;
            }
        }
        Node::Toggle { checked, .. } => {
            if let crate::Checked::Binding(text) = checked {
                let value = binding_key(text)
                    .and_then(|key| state.get(key))
                    .and_then(Value::as_bool);
                *checked = crate::Checked::Bool(value.unwrap_or(false));
            }
        }
        _ => {}
    }
    Ok(())
}

fn bind_text(text: &mut String, state: &Value, budget: &mut usize) -> Result<(), Error> {
    let mut out = String::new();
    let mut append = |value: &str| -> Result<(), Error> {
        *budget = budget.checked_sub(value.len()).ok_or(Error::TooLarge)?;
        out.push_str(value);
        Ok(())
    };
    let mut remaining = text.as_str();
    while let Some(start) = remaining.find("{{state.") {
        let Some(end) = remaining[start..].find("}}").map(|end| start + end + 2) else {
            break;
        };
        append(&remaining[..start])?;
        let token = &remaining[start..end];
        match binding_key(token).and_then(|key| state.get(key)) {
            Some(Value::String(value)) => append(value)?,
            Some(value) => append(&value.to_string())?,
            None => append(token)?,
        }
        remaining = &remaining[end..];
    }
    append(remaining)?;
    *text = out;
    Ok(())
}
