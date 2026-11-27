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
    #[serde(rename = "mouseWheel")]
    Wheel,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buttons: Option<u32>,
    pub click_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_y: Option<f64>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unmodified_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_virtual_key_code: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_virtual_key_code: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<String>>,
}

command!(DispatchKeyEvent => "Input.dispatchKeyEvent", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InsertText {
    pub text: String,
}

command!(InsertText => "Input.insertText", PageScope, Empty);

#[cfg(test)]
mod tests {
    use super::{
        DispatchKeyEvent, DispatchMouseEvent, KeyEventType, MouseButton, MouseEventType, Point,
    };

    #[test]
    fn mouse_wheel_and_pressed_events_serialize_cdp_fields() {
        let press = DispatchMouseEvent {
            kind: MouseEventType::Pressed,
            at: Point { x: 12.5, y: 24.0 },
            button: MouseButton::Left,
            buttons: Some(1),
            click_count: 1,
            modifiers: Some(8),
            force: Some(0.5),
            delta_x: None,
            delta_y: None,
        };
        assert_eq!(
            serde_json::json!({
                "type": "mousePressed",
                "x": 12.5,
                "y": 24.0,
                "button": "left",
                "buttons": 1,
                "clickCount": 1,
                "modifiers": 8,
                "force": 0.5,
            }),
            serde_json::to_value(press).unwrap()
        );
        let wheel = DispatchMouseEvent {
            kind: MouseEventType::Wheel,
            at: Point { x: 40.0, y: 50.0 },
            button: MouseButton::None,
            buttons: None,
            click_count: 0,
            modifiers: None,
            force: None,
            delta_x: Some(0.0),
            delta_y: Some(120.0),
        };
        assert_eq!(
            serde_json::json!({
                "type": "mouseWheel",
                "x": 40.0,
                "y": 50.0,
                "button": "none",
                "clickCount": 0,
                "deltaX": 0.0,
                "deltaY": 120.0,
            }),
            serde_json::to_value(wheel).unwrap()
        );
    }

    #[test]
    fn key_events_serialize_codes_modifiers_and_editing_commands() {
        let select_all = DispatchKeyEvent {
            kind: KeyEventType::RawDown,
            modifiers: Some(4),
            text: None,
            unmodified_text: None,
            code: Some("KeyA".to_owned()),
            key: "a".to_owned(),
            windows_virtual_key_code: Some(65),
            native_virtual_key_code: Some(65),
            location: Some(0),
            commands: Some(vec!["selectAll".to_owned()]),
        };
        assert_eq!(
            serde_json::json!({
                "type": "rawKeyDown",
                "modifiers": 4,
                "code": "KeyA",
                "key": "a",
                "windowsVirtualKeyCode": 65,
                "nativeVirtualKeyCode": 65,
                "location": 0,
                "commands": ["selectAll"],
            }),
            serde_json::to_value(select_all).unwrap()
        );
    }
}
