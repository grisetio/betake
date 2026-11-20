use std::io::Write;
use std::sync::Mutex;

use betake_lab_targets::Host;

const INVALID: &str = "invalid";
const MAX_NAME_LENGTH: usize = 253;

pub(crate) struct Refusals {
    sink: Mutex<Box<dyn Write + Send>>,
    clock: fn() -> u64,
}

impl Refusals {
    pub(crate) fn new(sink: Box<dyn Write + Send>, clock: fn() -> u64) -> Self {
        Self {
            sink: Mutex::new(sink),
            clock,
        }
    }

    pub(crate) fn record(&self, host: &str, port: u16) {
        let line = format!(
            "{{\"host\":\"{}\",\"port\":{port},\"time_ms\":{}}}\n",
            recorded_host(host),
            (self.clock)()
        );
        if let Ok(mut sink) = self.sink.lock() {
            let _ = sink.write_all(line.as_bytes()).and_then(|()| sink.flush());
        }
    }
}

pub(crate) fn recorded_host(text: &str) -> String {
    let plain = !text.is_empty()
        && text.len() <= MAX_NAME_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    if plain {
        return text.to_ascii_lowercase();
    }
    match Host::parse(text) {
        Ok(address) if text.starts_with('[') => address.to_string(),
        Ok(_) | Err(_) => INVALID.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::recorded_host;

    #[test]
    fn a_record_holds_a_plain_name_or_an_address_and_nothing_else_a_page_chose() {
        let cases = [
            ("Fonts.GoogleAPIs.com", "fonts.googleapis.com"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
            ("192.0.2.1", "192.0.2.1"),
            ("127.1", "127.1"),
            ("[2001:DB8::1]", "[2001:db8::1]"),
            ("[0:0:0:0:0:0:0:1]", "invalid"),
            ("under_score.test", "invalid"),
            ("a\"b.test", "invalid"),
            ("a\\u0041.test", "invalid"),
            ("a b.test", "invalid"),
            ("a\n{\"host\":\"x\"}", "invalid"),
            ("b\u{fc}cher.example", "invalid"),
            ("", "invalid"),
        ];
        for (text, expected) in cases {
            assert_eq!(expected, recorded_host(text), "{text:?}");
        }
        assert_eq!(253, recorded_host(&"a".repeat(253)).len());
        assert_eq!("invalid", recorded_host(&"a".repeat(254)));
    }
}
