use std::collections::HashMap;
use std::collections::hash_map::Entry;

use betake_protocol::JsonString;

const MAX_NESTING: usize = 1000;
const INTEGER_DIGIT_LIMIT: usize = 4300;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Integer(String),
    Float(f64),
    Text(JsonString),
    Array(Vec<Json>),
    Object(Vec<(JsonString, Json)>),
}

impl Json {
    pub const fn python_type(&self) -> &'static str {
        match self {
            Self::Null => "NoneType",
            Self::Bool(_) => "bool",
            Self::Integer(_) => "int",
            Self::Float(_) => "float",
            Self::Text(_) => "str",
            Self::Array(_) => "list",
            Self::Object(_) => "dict",
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(held) => *held,
            Self::Integer(digits) => digits != "0",
            Self::Float(number) => *number != 0.0,
            Self::Text(text) => !text.units().is_empty(),
            Self::Array(items) => !items.is_empty(),
            Self::Object(members) => !members.is_empty(),
        }
    }

    pub fn member(&self, name: &str) -> Option<&Self> {
        let Self::Object(members) = self else {
            return None;
        };
        let name = JsonString::from(name);
        members
            .iter()
            .find_map(|(known, value)| (*known == name).then_some(value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonContainer {
    Array,
    Object,
}

impl JsonContainer {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Array => "array",
            Self::Object => "object",
        }
    }

    const fn closing(self) -> u8 {
        match self {
            Self::Array => b']',
            Self::Object => b'}',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unloadable {
    Malformed,
    TooDeep(JsonContainer),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Member {
    Null,
    Bool(bool),
    Integer(String),
    Float(f64),
    Text(JsonString),
    Array,
    Object,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TopLevel<const N: usize> {
    Object([Option<Member>; N]),
    Other,
}

pub fn top_level<const N: usize>(
    bytes: &[u8],
    nesting: usize,
    names: [&str; N],
) -> Result<TopLevel<N>, Unloadable> {
    let text = std::str::from_utf8(bytes).map_err(|_| Unloadable::Malformed)?;
    let mut reader = Reader {
        bytes: text.as_bytes(),
        position: 0,
    };
    reader.skip_whitespace();
    let top = if reader.peek() == Some(b'{') {
        reader.top_object(nesting, names.map(JsonString::from))?
    } else {
        reader.member(&mut Vec::new(), nesting)?;
        TopLevel::Other
    };
    reader.skip_whitespace();
    if reader.position == reader.bytes.len() {
        Ok(top)
    } else {
        Err(Unloadable::Malformed)
    }
}

pub fn loads(bytes: &[u8]) -> Option<Json> {
    let mut reader = Reader {
        bytes: std::str::from_utf8(bytes).ok()?.as_bytes(),
        position: 0,
    };
    reader.skip_whitespace();
    let value = reader.value(0)?;
    reader.skip_whitespace();
    (reader.position == reader.bytes.len()).then_some(value)
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn rest(&self) -> &[u8] {
        self.bytes.get(self.position..).unwrap_or_default()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn take(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.position += 1)
    }

    fn literal(&mut self, text: &str, value: Json) -> Option<Json> {
        self.rest().starts_with(text.as_bytes()).then(|| {
            self.position += text.len();
            value
        })
    }

    fn digits(&mut self) -> usize {
        let start = self.position;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position += 1;
        }
        self.position - start
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        match self.peek()? {
            b'"' => self.string().map(Json::Text),
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'n' => self.literal("null", Json::Null),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'N' => self.literal("NaN", Json::Float(f64::NAN)),
            b'I' => self.literal("Infinity", Json::Float(f64::INFINITY)),
            b'-' if self.rest().starts_with(b"-Infinity") => {
                self.literal("-Infinity", Json::Float(f64::NEG_INFINITY))
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn number(&mut self) -> Option<Json> {
        let begin = self.position;
        let negative = self.take(b'-').is_some();
        let start = self.position;
        let whole = if self.take(b'0').is_some() {
            1
        } else {
            self.digits()
        };
        if whole == 0 {
            return None;
        }
        let digits = std::str::from_utf8(self.bytes.get(start..self.position)?).ok()?;
        let mut is_float = false;
        if self.take(b'.').is_some() {
            if self.digits() == 0 {
                return None;
            }
            is_float = true;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if self.digits() == 0 {
                return None;
            }
            is_float = true;
        }
        if is_float {
            let written = std::str::from_utf8(self.bytes.get(begin..self.position)?).ok()?;
            return written.parse().ok().map(Json::Float);
        }
        if whole > INTEGER_DIGIT_LIMIT {
            return None;
        }
        let sign = if negative && digits != "0" { "-" } else { "" };
        Some(Json::Integer(format!("{sign}{digits}")))
    }

    fn escaped_unit(&mut self) -> Option<u16> {
        let hex = std::str::from_utf8(self.bytes.get(self.position..self.position + 4)?).ok()?;
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        self.position += 4;
        u16::from_str_radix(hex, 16).ok()
    }

    fn string(&mut self) -> Option<JsonString> {
        self.take(b'"')?;
        let mut units = Vec::new();
        loop {
            let start = self.position;
            while self
                .peek()
                .is_some_and(|byte| !matches!(byte, b'"' | b'\\' | 0..0x20))
            {
                self.position += 1;
            }
            let run = std::str::from_utf8(self.bytes.get(start..self.position)?).ok()?;
            units.extend(run.encode_utf16());
            let byte = self.peek()?;
            self.position += 1;
            let unit = match byte {
                b'"' => return Some(JsonString::from_units(units)),
                b'\\' => {
                    let escape = self.peek()?;
                    self.position += 1;
                    match escape {
                        b'"' | b'\\' | b'/' => u16::from(escape),
                        b'b' => 0x8,
                        b'f' => 0xc,
                        b'n' => u16::from(b'\n'),
                        b'r' => u16::from(b'\r'),
                        b't' => u16::from(b'\t'),
                        b'u' => self.escaped_unit()?,
                        _ => return None,
                    }
                }
                _ => return None,
            };
            units.push(unit);
        }
    }

    fn scalar(&mut self) -> Result<Member, Unloadable> {
        Ok(match self.value(0).ok_or(Unloadable::Malformed)? {
            Json::Null => Member::Null,
            Json::Bool(held) => Member::Bool(held),
            Json::Integer(digits) => Member::Integer(digits),
            Json::Float(number) => Member::Float(number),
            Json::Text(text) => Member::Text(text),
            Json::Array(_) | Json::Object(_) => return Err(Unloadable::Malformed),
        })
    }

    fn key(&mut self) -> Result<JsonString, Unloadable> {
        let name = self.string().ok_or(Unloadable::Malformed)?;
        self.skip_whitespace();
        self.take(b':').ok_or(Unloadable::Malformed)?;
        self.skip_whitespace();
        Ok(name)
    }

    fn container(&self) -> Option<JsonContainer> {
        match self.peek()? {
            b'[' => Some(JsonContainer::Array),
            b'{' => Some(JsonContainer::Object),
            _ => None,
        }
    }

    fn member(
        &mut self,
        open: &mut Vec<JsonContainer>,
        nesting: usize,
    ) -> Result<Member, Unloadable> {
        match self.container() {
            Some(JsonContainer::Array) => self.skip_value(open, nesting).map(|()| Member::Array),
            Some(JsonContainer::Object) => self.skip_value(open, nesting).map(|()| Member::Object),
            None => self.scalar(),
        }
    }

    fn skip_value(
        &mut self,
        open: &mut Vec<JsonContainer>,
        nesting: usize,
    ) -> Result<(), Unloadable> {
        let base = open.len();
        loop {
            if let Some(container) = self.container() {
                if open.len() >= nesting {
                    return Err(Unloadable::TooDeep(container));
                }
                self.position += 1;
                open.push(container);
                self.skip_whitespace();
                if self.take(container.closing()).is_none() {
                    if container == JsonContainer::Object {
                        self.key()?;
                    }
                    continue;
                }
                open.pop();
            } else {
                self.scalar()?;
            }
            while let Some(&container) = open.get(base..).and_then(<[_]>::last) {
                self.skip_whitespace();
                if self.take(container.closing()).is_some() {
                    open.pop();
                    continue;
                }
                self.take(b',').ok_or(Unloadable::Malformed)?;
                self.skip_whitespace();
                if container == JsonContainer::Object {
                    self.key()?;
                }
                break;
            }
            if open.len() == base {
                return Ok(());
            }
        }
    }

    fn top_object<const N: usize>(
        &mut self,
        nesting: usize,
        names: [JsonString; N],
    ) -> Result<TopLevel<N>, Unloadable> {
        if nesting == 0 {
            return Err(Unloadable::TooDeep(JsonContainer::Object));
        }
        self.position += 1;
        let mut open = vec![JsonContainer::Object];
        let mut fields: [Option<Member>; N] = std::array::from_fn(|_| None);
        self.skip_whitespace();
        if self.take(b'}').is_some() {
            return Ok(TopLevel::Object(fields));
        }
        loop {
            let name = self.key()?;
            let value = self.member(&mut open, nesting)?;
            if let Some(held) = names
                .iter()
                .position(|known| *known == name)
                .and_then(|place| fields.get_mut(place))
            {
                *held = Some(value);
            }
            self.skip_whitespace();
            if self.take(b'}').is_some() {
                return Ok(TopLevel::Object(fields));
            }
            self.take(b',').ok_or(Unloadable::Malformed)?;
            self.skip_whitespace();
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        if depth >= MAX_NESTING {
            return None;
        }
        self.take(b'[')?;
        self.skip_whitespace();
        let mut items = Vec::new();
        if self.take(b']').is_some() {
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_whitespace();
            if self.take(b']').is_some() {
                return Some(Json::Array(items));
            }
            self.take(b',')?;
            self.skip_whitespace();
        }
    }

    fn object(&mut self, depth: usize) -> Option<Json> {
        if depth >= MAX_NESTING {
            return None;
        }
        self.take(b'{')?;
        self.skip_whitespace();
        let mut members: Vec<(JsonString, Json)> = Vec::new();
        let mut places: HashMap<JsonString, usize> = HashMap::new();
        if self.take(b'}').is_some() {
            return Some(Json::Object(members));
        }
        loop {
            let name = self.string()?;
            self.skip_whitespace();
            self.take(b':')?;
            self.skip_whitespace();
            let value = self.value(depth + 1)?;
            match places.entry(name) {
                Entry::Occupied(place) => {
                    if let Some((_, held)) = members.get_mut(*place.get()) {
                        *held = value;
                    }
                }
                Entry::Vacant(place) => {
                    members.push((place.key().clone(), value));
                    place.insert(members.len() - 1);
                }
            }
            self.skip_whitespace();
            if self.take(b'}').is_some() {
                return Some(Json::Object(members));
            }
            self.take(b',')?;
            self.skip_whitespace();
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_protocol::JsonString;

    use super::{Json, Member, TopLevel, loads, top_level};

    #[test]
    fn only_the_named_fields_are_kept_and_the_last_of_each_wins() {
        let ignored = (0..2000)
            .map(|index| format!("\"field{index}\": {index}, \"field{index}\": [], "))
            .collect::<String>();
        let manifest = format!("{{\"tag\": 1, {ignored}\"format\": 1, \"tag\": \"last\"}}");

        let top = top_level(manifest.as_bytes(), 10, ["format", "patches", "tag"]);

        assert_eq!(
            Ok(TopLevel::Object([
                Some(Member::Integer("1".to_owned())),
                None,
                Some(Member::Text(JsonString::from("last"))),
            ])),
            top
        );
    }

    #[test]
    fn a_repeated_member_keeps_its_first_place_and_its_last_value() {
        let loaded = loads(br#"{"a": 1, "b": 2, "a": 3}"#);

        assert_eq!(
            Some(Json::Object(vec![
                (JsonString::from("a"), Json::Integer("3".to_owned())),
                (JsonString::from("b"), Json::Integer("2".to_owned())),
            ])),
            loaded
        );
    }
}
