//! Keep generated bindings independent of the desktop application and engine.

slint::include_modules!();

#[path = "../../label_ink.rs"]
pub mod label_ink;
