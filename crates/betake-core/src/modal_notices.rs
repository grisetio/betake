use betake_protocol::{JsonString, Object, Value};

use crate::inputs::CLICK_COMMAND;
use crate::python::number::python_eq;
use crate::python::repr::{PythonText, json_text, python_display};

const NULL: Value = Value::Null;
const REFUSED: &str = "refused";

fn field<'a>(row: &'a Object, key: &str) -> &'a Value {
    row.get(key).unwrap_or(&NULL)
}

fn text(parts: &[&str]) -> PythonText {
    let mut text = PythonText::default();
    for part in parts {
        text.push_str(part);
    }
    text
}

fn named(row: &Object) -> PythonText {
    match field(row, "name") {
        Value::String(name) => {
            let mut named = text(&[" "]);
            named.append(&json_text(&PythonText::from_json(name)));
            named
        }
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => PythonText::default(),
    }
}

fn click(target: &JsonString) -> PythonText {
    let mut command = text(&[&CLICK_COMMAND.join(" "), " "]);
    command.append(&PythonText::from_json(target));
    command
}

pub fn modal_notice(row: &Object) -> PythonText {
    let inert = field(row, "inert");
    let mut notice = python_display(field(row, "role"));
    notice.append(&named(row));
    notice.push_str(" is open and ");
    if python_eq(inert, &Value::Integer(1_u64.into())) {
        notice.push_str("1 control behind it is");
    } else {
        notice.append(&python_display(inert));
        notice.push_str(" controls behind it are");
    }
    notice.push_str(" inert; ");
    match (field(row, "reject"), field(row, "close")) {
        (Value::String(reject), _) => {
            notice.push_str("refuse consent with: ");
            notice.append(&click(reject));
        }
        (_, Value::String(close)) => {
            notice.push_str("close it with: ");
            notice.append(&click(close));
        }
        _ => notice.push_str("it has no close control"),
    }
    notice
}

pub fn dismissed_holder_notice(row: &Object) -> PythonText {
    let mut notice = text(&["ref is stale: betake dismissed "]);
    notice.append(&python_display(field(row, "role")));
    notice.append(&named(row));
    notice.push_str(", which held it");
    notice
}

pub fn unanswered_dialog_notice(dialog: &Object) -> PythonText {
    let mut notice = text(&["dismissed "]);
    notice.append(&python_display(field(dialog, "kind")));
    notice.push_str(" ");
    match field(dialog, "message") {
        Value::String(message) => notice.append(&json_text(&PythonText::from_json(message))),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => notice.push_str("null"),
    }
    notice.push_str(", which was left unanswered, before running the command");
    notice
}

pub fn dismissed_notice(row: &Object) -> PythonText {
    let refused = python_eq(
        field(row, "consent"),
        &Value::String(JsonString::from(REFUSED)),
    );
    let mut notice = text(&[if refused {
        "refused consent in "
    } else {
        "dismissed "
    }]);
    notice.append(&python_display(field(row, "role")));
    notice.append(&named(row));
    notice.push_str(", which covered the page, before running the command");
    notice
}
