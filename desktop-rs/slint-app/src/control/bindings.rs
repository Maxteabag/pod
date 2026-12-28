//! Bind once. Both Slint and decoded wire arguments enter the registry,
//! including nested callbacks. Never hold the map borrow during execution.
use super::registry::{DesktopCommand, DesktopCommandRegistry, Input};
use serde_json::Value;
use slint::{Model, SharedString};
use std::{any::Any, cell::RefCell, collections::HashMap, rc::Rc};

include!(concat!(env!("OUT_DIR"), "/commands.rs"));

type Handler = Rc<dyn Fn(Input<'_>) -> Result<Value, String>>;
thread_local! {
    static HANDLERS: RefCell<HashMap<usize,Handler>> = RefCell::default();
}
pub(super) fn bound(index: usize) -> bool {
    HANDLERS.with_borrow(|m| m.contains_key(&index))
}
pub(super) fn invoke(index: usize, input: Input<'_>) -> Result<Value, String> {
    let handler = HANDLERS
        .with_borrow(|m| m.get(&index).cloned())
        .ok_or("window unavailable")?;
    handler(input)
}

trait Reply {
    fn encode(self) -> Value;
    fn decode(value: Value) -> Self;
}
impl Reply for () {
    fn encode(self) -> Value {
        Value::Null
    }
    fn decode(_: Value) {}
}
impl Reply for bool {
    fn encode(self) -> Value {
        self.into()
    }
    fn decode(value: Value) -> Self {
        value.as_bool().unwrap()
    }
}
impl Reply for SharedString {
    fn encode(self) -> Value {
        self.to_string().into()
    }
    fn decode(value: Value) -> Self {
        value.as_str().unwrap().into()
    }
}

fn register<A: Any, R: Reply>(
    index: usize,
    decode: fn(&Value) -> Result<A, String>,
    apply: impl Fn(A) -> R + 'static,
) -> impl Fn(A) -> R {
    let handler: Handler = Rc::new(move |input| {
        let args = match input {
            Input::Native(args) => *args.downcast::<A>().expect("typed callback"),
            Input::Remote(_, _, params) => decode(params)?,
            Input::Shortcut(..) => unreachable!(),
        };
        Ok(apply(args).encode())
    });
    HANDLERS.with_borrow_mut(|m| m.insert(index, handler));
    move |args| {
        R::decode(
            DesktopCommandRegistry::execute(
                DesktopCommand::Callback(index),
                Input::Native(Box::new(args)),
            )
            .expect("bound callback")
            .unwrap(),
        )
    }
}

trait Wire: Sized {
    fn read(v: &Value) -> Result<Self, String>;
}
impl Wire for SharedString {
    fn read(v: &Value) -> Result<Self, String> {
        v.as_str()
            .map(Into::into)
            .ok_or_else(|| "expected string".into())
    }
}
impl Wire for i32 {
    fn read(v: &Value) -> Result<Self, String> {
        v.as_i64()
            .and_then(|n| n.try_into().ok())
            .ok_or_else(|| "expected int32".into())
    }
}
impl Wire for f32 {
    fn read(v: &Value) -> Result<Self, String> {
        v.as_f64()
            .map(|n| n as f32)
            .filter(|n| n.is_finite())
            .ok_or_else(|| "expected number".into())
    }
}
impl Wire for bool {
    fn read(v: &Value) -> Result<Self, String> {
        v.as_bool().ok_or_else(|| "expected boolean".into())
    }
}
impl Wire for crate::ModuleJanitorDraft {
    fn read(v: &Value) -> Result<Self, String> {
        Ok(Self {
            hook: Wire::read(&v["hook"])?,
            tier: Wire::read(&v["tier"])?,
            debounce: Wire::read(&v["debounce"])?,
            interval: Wire::read(&v["interval"])?,
            idle: Wire::read(&v["idle"])?,
            model: Wire::read(&v["model"])?,
            effort: Wire::read(&v["effort"])?,
            default_tier: Wire::read(&v["default_tier"])?,
            prompt: Wire::read(&v["prompt"])?,
            active: Wire::read(&v["active"])?,
        })
    }
}
impl Wire for crate::MessageBlock {
    fn read(v: &Value) -> Result<Self, String> {
        let id = super::field(v, "message_id")?;
        let index = v["index"]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .ok_or("invalid block index")?;
        crate::app()
            .and_then(|app| app.active_messages())
            .and_then(|rows| rows.iter().find(|r| r.id == id))
            .and_then(|row| row.blocks.row_data(index))
            .ok_or_else(|| "block unavailable".into())
    }
}
