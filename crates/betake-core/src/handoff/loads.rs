const PYTHON_ALWAYS_READS_NESTING: usize = 9_900;
const PYTHON_NEVER_READS_NESTING: usize = 10_000;
const INTEGER_DIGIT_LIMIT: usize = 4_300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadError {
    Malformed,
    TooDeep,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Integer(String),
    Float(f64),
    String(Vec<u16>),
    Array(Vec<Json>),
    Object(Vec<(Vec<u16>, Json)>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Number {
    Absent,
    Float(f64),
    Overflow,
}

impl Json {
    pub(crate) fn get(&self, key: &str) -> Option<&Self> {
        let Self::Object(pairs) = self else {
            return None;
        };
        let key: Vec<u16> = key.encode_utf16().collect();
        pairs
            .iter()
            .rev()
            .find_map(|(name, value)| (*name == key).then_some(value))
    }

    pub(crate) fn is_object(&self) -> bool {
        matches!(self, Self::Object(_))
    }

    pub(crate) fn has_only_key(&self, key: &str) -> bool {
        let Self::Object(pairs) = self else {
            return false;
        };
        let key: Vec<u16> = key.encode_utf16().collect();
        !pairs.is_empty() && pairs.iter().all(|(name, _)| *name == key)
    }

    pub(crate) fn is_str(&self, text: &str) -> bool {
        matches!(self, Self::String(units) if units.iter().copied().eq(text.encode_utf16()))
    }

    pub(crate) fn is_hashable(&self) -> bool {
        !matches!(self, Self::Array(_) | Self::Object(_))
    }

    pub(crate) fn number(&self) -> Number {
        match self {
            Self::Integer(literal) => integer_as_float(literal),
            Self::Float(value) => Number::Float(*value),
            Self::Null | Self::Bool(_) | Self::String(_) | Self::Array(_) | Self::Object(_) => {
                Number::Absent
            }
        }
    }

    pub(crate) fn integer(&self) -> Option<i64> {
        match self {
            Self::Integer(literal) => literal.parse().ok(),
            Self::Null
            | Self::Bool(_)
            | Self::Float(_)
            | Self::String(_)
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }
}

fn integer_as_float(literal: &str) -> Number {
    let magnitude: f64 = match literal.trim_start_matches('-').parse() {
        Ok(magnitude) => magnitude,
        Err(_) => return Number::Absent,
    };
    if magnitude.is_infinite() {
        return Number::Overflow;
    }
    if literal.starts_with('-') && magnitude != 0.0 {
        Number::Float(-magnitude)
    } else {
        Number::Float(magnitude)
    }
}

enum Open {
    Array(Vec<Json>),
    Object(Vec<(Vec<u16>, Json)>, Vec<u16>),
}

pub(crate) fn loads(text: &str) -> Result<Json, LoadError> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        position: 0,
    };
    let mut open: Vec<Open> = Vec::new();
    let mut past_reliable_nesting = false;
    reader.skip_whitespace();
    loop {
        let mut value = match reader.peek() {
            Some(b'[') => {
                past_reliable_nesting |= reader.enter(open.len())?;
                reader.position += 1;
                reader.skip_whitespace();
                if reader.peek() == Some(b']') {
                    reader.position += 1;
                    Json::Array(Vec::new())
                } else {
                    open.push(Open::Array(Vec::new()));
                    continue;
                }
            }
            Some(b'{') => {
                past_reliable_nesting |= reader.enter(open.len())?;
                reader.position += 1;
                reader.skip_whitespace();
                if reader.peek() == Some(b'}') {
                    reader.position += 1;
                    Json::Object(Vec::new())
                } else {
                    let key = reader.key()?;
                    open.push(Open::Object(Vec::new(), key));
                    continue;
                }
            }
            Some(_) | None => reader.scalar()?,
        };
        loop {
            reader.skip_whitespace();
            match open.pop() {
                None => {
                    return if reader.position != reader.bytes.len() {
                        Err(LoadError::Malformed)
                    } else if past_reliable_nesting {
                        Err(LoadError::TooDeep)
                    } else {
                        Ok(value)
                    };
                }
                Some(Open::Array(mut items)) => {
                    items.push(value);
                    if reader.take(b',') {
                        reader.skip_whitespace();
                        open.push(Open::Array(items));
                        break;
                    }
                    if !reader.take(b']') {
                        return Err(LoadError::Malformed);
                    }
                    value = Json::Array(items);
                }
                Some(Open::Object(mut pairs, key)) => {
                    pairs.push((key, value));
                    if reader.take(b',') {
                        reader.skip_whitespace();
                        let key = reader.key()?;
                        open.push(Open::Object(pairs, key));
                        break;
                    }
                    if !reader.take(b'}') {
                        return Err(LoadError::Malformed);
                    }
                    value = Json::Object(pairs);
                }
            }
        }
    }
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

    fn take(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.position += 1;
        }
        found
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn enter(&self, open: usize) -> Result<bool, LoadError> {
        let nesting = open + 1;
        if nesting >= PYTHON_NEVER_READS_NESTING {
            return Err(LoadError::TooDeep);
        }
        Ok(nesting > PYTHON_ALWAYS_READS_NESTING)
    }

    fn key(&mut self) -> Result<Vec<u16>, LoadError> {
        if self.peek() != Some(b'"') {
            return Err(LoadError::Malformed);
        }
        let key = self.string()?;
        self.skip_whitespace();
        if !self.take(b':') {
            return Err(LoadError::Malformed);
        }
        self.skip_whitespace();
        Ok(key)
    }

    fn scalar(&mut self) -> Result<Json, LoadError> {
        let literals: [(&str, Json); 6] = [
            ("null", Json::Null),
            ("true", Json::Bool(true)),
            ("false", Json::Bool(false)),
            ("NaN", Json::Float(f64::NAN)),
            ("Infinity", Json::Float(f64::INFINITY)),
            ("-Infinity", Json::Float(f64::NEG_INFINITY)),
        ];
        for (word, value) in literals {
            if self.rest().starts_with(word.as_bytes()) {
                self.position += word.len();
                return Ok(value);
            }
        }
        match self.peek() {
            Some(b'"') => self.string().map(Json::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) | None => Err(LoadError::Malformed),
        }
    }

    fn string(&mut self) -> Result<Vec<u16>, LoadError> {
        self.position += 1;
        let mut units = Vec::new();
        let mut run_start = self.position;
        loop {
            let byte = self.peek().ok_or(LoadError::Malformed)?;
            if byte == b'"' || byte == b'\\' || byte < 0x20 {
                let run = self.bytes.get(run_start..self.position).unwrap_or_default();
                let text = std::str::from_utf8(run).map_err(|_| LoadError::Malformed)?;
                units.extend(text.encode_utf16());
            }
            match byte {
                b'"' => {
                    self.position += 1;
                    return Ok(units);
                }
                b'\\' => {
                    self.position += 1;
                    units.push(self.escape()?);
                    run_start = self.position;
                }
                0x00..=0x1f => return Err(LoadError::Malformed),
                _ => self.position += 1,
            }
        }
    }

    fn escape(&mut self) -> Result<u16, LoadError> {
        let unit = match self.peek() {
            Some(b'"') => u16::from(b'"'),
            Some(b'\\') => u16::from(b'\\'),
            Some(b'/') => u16::from(b'/'),
            Some(b'b') => 0x08,
            Some(b'f') => 0x0c,
            Some(b'n') => u16::from(b'\n'),
            Some(b'r') => u16::from(b'\r'),
            Some(b't') => u16::from(b'\t'),
            Some(b'u') => {
                let digits = self
                    .bytes
                    .get(self.position + 1..self.position + 5)
                    .ok_or(LoadError::Malformed)?;
                let mut unit: u16 = 0;
                for digit in digits {
                    let nibble = char::from(*digit)
                        .to_digit(16)
                        .and_then(|nibble| u16::try_from(nibble).ok())
                        .ok_or(LoadError::Malformed)?;
                    unit = unit * 16 + nibble;
                }
                self.position += 5;
                return Ok(unit);
            }
            Some(_) | None => return Err(LoadError::Malformed),
        };
        self.position += 1;
        Ok(unit)
    }

    fn digits(&mut self) -> usize {
        let start = self.position;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.position += 1;
        }
        self.position - start
    }

    fn number(&mut self) -> Result<Json, LoadError> {
        let start = self.position;
        self.take(b'-');
        let integer_start = self.position;
        match self.peek() {
            Some(b'0') => self.position += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            Some(_) | None => return Err(LoadError::Malformed),
        }
        let integer_digits = self.position - integer_start;
        let mut is_float = false;
        if self.peek() == Some(b'.')
            && matches!(self.bytes.get(self.position + 1), Some(b'0'..=b'9'))
        {
            self.position += 1;
            self.digits();
            is_float = true;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let before_exponent = self.position;
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if self.digits() == 0 {
                self.position = before_exponent;
            } else {
                is_float = true;
            }
        }
        let literal = self.bytes.get(start..self.position).unwrap_or_default();
        let literal = std::str::from_utf8(literal).map_err(|_| LoadError::Malformed)?;
        if is_float {
            return literal
                .parse()
                .map(Json::Float)
                .map_err(|_| LoadError::Malformed);
        }
        if integer_digits > INTEGER_DIGIT_LIMIT {
            return Err(LoadError::Malformed);
        }
        Ok(Json::Integer(literal.to_owned()))
    }
}
