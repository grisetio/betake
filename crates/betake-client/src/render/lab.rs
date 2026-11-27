use betake_protocol::Object;

use super::{Invalid, Rendered};
use crate::python::{list, mapping, string};
use crate::streams::Streams;
use crate::text::{Text, text};

pub fn render(result: &Object, streams: &mut Streams) -> Rendered {
    if let Some(engine) = result.get("engine") {
        let engine = mapping(engine).ok_or(Invalid::Lab)?;
        let (Some(Some(name)), Some(Some(version))) = (
            engine.get("name").map(string),
            engine.get("version").map(string),
        ) else {
            return Err(Invalid::Lab);
        };
        streams.out(&text!("engine: ", name, " ", version, "\n"));
    }
    if let Some(blocked) = result.get("blocked") {
        let hosts = list(blocked)
            .and_then(|hosts| hosts.iter().map(string).collect::<Option<Vec<_>>>())
            .filter(|hosts| !hosts.is_empty())
            .ok_or(Invalid::Lab)?;
        let mut joined = Text::new();
        for host in hosts {
            if !joined.is_empty() {
                joined.push(", ");
            }
            joined.push(host);
        }
        streams.out(&text!("blocked: ", joined, "\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::rc::Rc;

    use betake_protocol::{JsonString, Object, Value};

    use super::render;
    use crate::streams::Streams;

    struct Captured(Rc<RefCell<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn text(value: &str) -> Value {
        Value::String(JsonString::from(value))
    }

    fn engine(name: Value, version: Value) -> Value {
        let mut engine = Object::new();
        engine.insert("name", name);
        engine.insert("version", version);
        Value::Object(engine)
    }

    fn rendered(fields: Vec<(&str, Value)>) -> Option<String> {
        let mut result = Object::new();
        for (name, value) in fields {
            result.insert(name, value);
        }
        let written = Rc::new(RefCell::new(Vec::new()));
        let mut streams = Streams::over(
            Box::new(Captured(Rc::clone(&written))),
            16,
            false,
            Box::new(io::sink()),
            16,
        );
        let valid = render(&result, &mut streams).is_ok();
        assert!(streams.finish());
        valid.then(|| String::from_utf8(written.borrow().clone()).expect("UTF-8"))
    }

    #[test]
    fn a_lab_result_names_its_engine_and_the_hosts_the_proxy_refused() {
        let shown = rendered(vec![
            ("engine", engine(text("chrome"), text("158.0.8127.88"))),
            (
                "blocked",
                Value::Array(vec![text("cdn.example:443"), text("ads.example:80")]),
            ),
        ]);
        assert_eq!(
            Some("engine: chrome 158.0.8127.88\nblocked: cdn.example:443, ads.example:80\n"),
            shown.as_deref()
        );
    }

    #[test]
    fn a_signed_in_result_shows_neither_line() {
        assert_eq!(Some(""), rendered(vec![("title", text("t"))]).as_deref());
    }

    #[test]
    fn a_malformed_engine_or_blocked_list_is_invalid() {
        assert_eq!(None, rendered(vec![("engine", text("chrome"))]));
        assert_eq!(
            None,
            rendered(vec![("engine", engine(text("chrome"), Value::Null))])
        );
        assert_eq!(None, rendered(vec![("blocked", Value::Array(Vec::new()))]));
        assert_eq!(
            None,
            rendered(vec![("blocked", Value::Array(vec![Value::Null]))])
        );
    }
}
