use serde::Serialize;

use crate::command::{PageScope, command};
use crate::protocol::Empty;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MouseEventType {
    #[serde(rename = "mousePressed")]
    Pressed,
    #[serde(rename = "mouseReleased")]
    Released,
    #[serde(rename = "mouseMoved")]
    Moved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    None,
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMouseEvent {
    #[serde(rename = "type")]
    pub kind: MouseEventType,
    #[serde(flatten)]
    pub at: Point,
    pub button: MouseButton,
    pub click_count: u32,
}

command!(DispatchMouseEvent => "Input.dispatchMouseEvent", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum KeyEventType {
    #[serde(rename = "keyDown")]
    Down,
    #[serde(rename = "keyUp")]
    Up,
    #[serde(rename = "rawKeyDown")]
    RawDown,
    #[serde(rename = "char")]
    Char,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchKeyEvent {
    #[serde(rename = "type")]
    pub kind: KeyEventType,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

command!(DispatchKeyEvent => "Input.dispatchKeyEvent", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InsertText {
    pub text: String,
}

command!(InsertText => "Input.insertText", PageScope, Empty);
