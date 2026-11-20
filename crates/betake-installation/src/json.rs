const MAX_NESTING: usize = 1000;
const INTEGER_DIGIT_LIMIT: usize = 4300;
const HIGH_SURROGATES: std::ops::RangeInclusive<u32> = 0xd800..=0xdbff;
const LOW_SURROGATES: std::ops::RangeInclusive<u32> = 0xdc00..=0xdfff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Integer(String),
    Float,
    Text(String),
    Array,
    Object(Vec<(String, Json)>),
}

pub(crate) fn loads(bytes: &[u8]) -> Option<Json> {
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
            b'N' => self.literal("NaN", Json::Float),
            b'I' => self.literal("Infinity", Json::Float),
            b'-' if self.rest().starts_with(b"-Infinity") => self.literal("-Infinity", Json::Float),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn number(&mut self) -> Option<Json> {
        let negative = self.take(b'-').is_some();
        let start = self.position;
        let whole = if self.take(b'0').is_some() {
            1
        } else {
            self.digits()
        };
        if whole == 0 || whole > INTEGER_DIGIT_LIMIT {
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
            return Some(Json::Float);
        }
        let sign = if negative && digits != "0" { "-" } else { "" };
        Some(Json::Integer(format!("{sign}{digits}")))
    }

    fn escaped_unit(&mut self) -> Option<u32> {
        let hex = std::str::from_utf8(self.bytes.get(self.position..self.position + 4)?).ok()?;
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        self.position += 4;
        u32::from_str_radix(hex, 16).ok()
    }

    fn escaped_character(&mut self) -> Option<char> {
        let unit = self.escaped_unit()?;
        if !HIGH_SURROGATES.contains(&unit) {
            return char::from_u32(unit);
        }
        self.take(b'\\')?;
        self.take(b'u')?;
        let low = self.escaped_unit()?;
        if !LOW_SURROGATES.contains(&low) {
            return None;
        }
        char::from_u32(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00))
    }

    fn string(&mut self) -> Option<String> {
        self.take(b'"')?;
        let mut text = Vec::new();
        loop {
            let byte = self.peek()?;
            self.position += 1;
            match byte {
                b'"' => return String::from_utf8(text).ok(),
                b'\\' => {
                    let escape = self.peek()?;
                    self.position += 1;
                    let character = match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.escaped_character()?,
                        _ => return None,
                    };
                    text.extend(character.encode_utf8(&mut [0; 4]).as_bytes());
                }
                0..0x20 => return None,
                _ => text.push(byte),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        if depth >= MAX_NESTING {
            return None;
        }
        self.take(b'[')?;
        self.skip_whitespace();
        if self.take(b']').is_some() {
            return Some(Json::Array);
        }
        loop {
            self.value(depth + 1)?;
            self.skip_whitespace();
            if self.take(b']').is_some() {
                return Some(Json::Array);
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
        let mut members: Vec<(String, Json)> = Vec::new();
        if self.take(b'}').is_some() {
            return Some(Json::Object(members));
        }
        loop {
            let name = self.string()?;
            self.skip_whitespace();
            self.take(b':')?;
            self.skip_whitespace();
            let value = self.value(depth + 1)?;
            match members.iter_mut().find(|(known, _)| *known == name) {
                Some((_, held)) => *held = value,
                None => members.push((name, value)),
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
