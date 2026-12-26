use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Plist {
    Dict(BTreeMap<String, Plist>),
    Array(Vec<Plist>),
    String(String),
    Integer(i128),
    Real(f64),
    Bool(bool),
    Data(Vec<u8>),
    Date(String),
}

impl Plist {
    pub fn get(&self, key: &str) -> Option<&Plist> {
        match self {
            Self::Dict(fields) => fields.get(key),
            Self::Array(_)
            | Self::String(_)
            | Self::Integer(_)
            | Self::Real(_)
            | Self::Bool(_)
            | Self::Data(_)
            | Self::Date(_) => None,
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Plist> {
        match self {
            Self::Dict(fields) => fields.get_mut(key),
            Self::Array(_)
            | Self::String(_)
            | Self::Integer(_)
            | Self::Real(_)
            | Self::Bool(_)
            | Self::Data(_)
            | Self::Date(_) => None,
        }
    }

    pub fn set(&mut self, key: &str, value: Plist) -> Result<(), PlistError> {
        match self {
            Self::Dict(fields) => {
                fields.insert(key.to_owned(), value);
                Ok(())
            }
            Self::Array(_)
            | Self::String(_)
            | Self::Integer(_)
            | Self::Real(_)
            | Self::Bool(_)
            | Self::Data(_)
            | Self::Date(_) => Err(PlistError::NotADictionary),
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            Self::Dict(_)
            | Self::Array(_)
            | Self::Integer(_)
            | Self::Real(_)
            | Self::Bool(_)
            | Self::Data(_)
            | Self::Date(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlistError {
    #[error("{0}")]
    Invalid(String),
    #[error("not a dictionary")]
    NotADictionary,
}

fn invalid(detail: impl std::fmt::Display) -> PlistError {
    PlistError::Invalid(detail.to_string())
}

struct Node {
    name: String,
    children: Vec<Node>,
    text: String,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn rest(&self) -> &[u8] {
        self.bytes.get(self.at..).unwrap_or_default()
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix.as_bytes())
    }

    fn skip_past(&mut self, terminator: &str) -> Result<(), PlistError> {
        let found = self
            .rest()
            .windows(terminator.len())
            .position(|window| window == terminator.as_bytes())
            .ok_or_else(|| invalid(format!("unterminated markup, expected {terminator}")))?;
        self.at += found + terminator.len();
        Ok(())
    }

    fn skip_markup(&mut self) -> Result<bool, PlistError> {
        if self.starts_with("<?") {
            self.skip_past("?>")?;
        } else if self.starts_with("<!--") {
            self.skip_past("-->")?;
        } else if self.starts_with("<!") {
            self.skip_past(">")?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn text_until_tag(&mut self) -> Result<String, PlistError> {
        let start = self.at;
        while self.bytes.get(self.at).is_some_and(|byte| *byte != b'<') {
            self.at += 1;
        }
        let raw = String::from_utf8(self.bytes.get(start..self.at).unwrap_or_default().to_vec())
            .map_err(invalid)?;
        decode_entities(&raw)
    }

    fn tag(&mut self) -> Result<(String, bool, bool), PlistError> {
        self.at += 1;
        let closing = self.bytes.get(self.at) == Some(&b'/');
        if closing {
            self.at += 1;
        }
        let start = self.at;
        while self
            .bytes
            .get(self.at)
            .is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'/' | b'>'))
        {
            self.at += 1;
        }
        let name = String::from_utf8(self.bytes.get(start..self.at).unwrap_or_default().to_vec())
            .map_err(invalid)?;
        let mut quote = None;
        let mut empty = false;
        loop {
            let Some(byte) = self.bytes.get(self.at).copied() else {
                return Err(invalid("unterminated tag"));
            };
            self.at += 1;
            match (quote, byte) {
                (Some(open), byte) if byte == open => quote = None,
                (Some(_), _) => {}
                (None, b'"' | b'\'') => quote = Some(byte),
                (None, b'/') => empty = true,
                (None, b'>') => break,
                (None, _) => empty = false,
            }
        }
        Ok((name, closing, empty))
    }

    fn element(&mut self, name: String) -> Result<Node, PlistError> {
        let mut node = Node {
            name,
            children: Vec::new(),
            text: String::new(),
        };
        loop {
            if self.at >= self.bytes.len() {
                return Err(invalid(format!("unclosed element {}", node.name)));
            }
            if self.skip_markup()? {
                continue;
            }
            if self.starts_with("<") {
                let (name, closing, empty) = self.tag()?;
                if closing {
                    if name == node.name {
                        return Ok(node);
                    }
                    return Err(invalid(format!("mismatched tag {name}")));
                }
                if empty {
                    node.children.push(Node {
                        name,
                        children: Vec::new(),
                        text: String::new(),
                    });
                } else {
                    node.children.push(self.element(name)?);
                }
            } else {
                let text = self.text_until_tag()?;
                node.text.push_str(&text);
            }
        }
    }

    fn document(&mut self) -> Result<Node, PlistError> {
        loop {
            if self.at >= self.bytes.len() {
                return Err(invalid("no root element"));
            }
            if self.skip_markup()? {
                continue;
            }
            if self.starts_with("<") {
                let (name, closing, empty) = self.tag()?;
                if closing {
                    return Err(invalid("unexpected closing tag"));
                }
                if empty {
                    return Ok(Node {
                        name,
                        children: Vec::new(),
                        text: String::new(),
                    });
                }
                return self.element(name);
            }
            self.at += 1;
        }
    }
}

fn decode_entities(raw: &str) -> Result<String, PlistError> {
    let mut decoded = String::with_capacity(raw.len());
    let mut remaining = raw;
    while let Some((before, after)) = remaining.split_once('&') {
        decoded.push_str(before);
        let (entity, following) = after
            .split_once(';')
            .ok_or_else(|| invalid("unterminated entity"))?;
        match entity {
            "amp" => decoded.push('&'),
            "lt" => decoded.push('<'),
            "gt" => decoded.push('>'),
            "quot" => decoded.push('"'),
            "apos" => decoded.push('\''),
            other => {
                let code = other
                    .strip_prefix("#x")
                    .map_or_else(
                        || other.strip_prefix('#').map(|digits| (digits, 10)),
                        |digits| Some((digits, 16)),
                    )
                    .and_then(|(digits, radix)| u32::from_str_radix(digits, radix).ok())
                    .and_then(char::from_u32)
                    .ok_or_else(|| invalid(format!("unknown entity &{other};")))?;
                decoded.push(code);
            }
        }
        remaining = following;
    }
    decoded.push_str(remaining);
    Ok(decoded)
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_decode(text: &str) -> Result<Vec<u8>, PlistError> {
    let mut decoded = Vec::new();
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    for byte in text.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        let value = BASE64
            .iter()
            .position(|known| *known == byte)
            .and_then(|position| u32::try_from(position).ok())
            .ok_or_else(|| invalid("invalid base64 data"))?;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push(u8::try_from((buffer >> bits) & 0xff).unwrap_or_default());
        }
    }
    Ok(decoded)
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk.first().copied().unwrap_or_default());
        let second = u32::from(chunk.get(1).copied().unwrap_or_default());
        let third = u32::from(chunk.get(2).copied().unwrap_or_default());
        let word = (first << 16) | (second << 8) | third;
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if index <= chunk.len() {
                let sextet = usize::try_from((word >> shift) & 0x3f).unwrap_or_default();
                encoded.push(char::from(BASE64.get(sextet).copied().unwrap_or(b'A')));
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

fn value_of(node: &Node) -> Result<Plist, PlistError> {
    match node.name.as_str() {
        "dict" => {
            let mut fields = BTreeMap::new();
            let mut children = node.children.iter();
            while let Some(key) = children.next() {
                if key.name != "key" {
                    return Err(invalid(format!("expected key, found {}", key.name)));
                }
                let value = children
                    .next()
                    .ok_or_else(|| invalid("key without a value"))?;
                fields.insert(key.text.clone(), value_of(value)?);
            }
            Ok(Plist::Dict(fields))
        }
        "array" => node
            .children
            .iter()
            .map(value_of)
            .collect::<Result<Vec<_>, _>>()
            .map(Plist::Array),
        "string" => Ok(Plist::String(node.text.clone())),
        "integer" => {
            let text = node.text.trim();
            let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                Some(digits) => i128::from_str_radix(digits, 16),
                None => text.parse(),
            };
            parsed
                .map(Plist::Integer)
                .map_err(|_| invalid(format!("invalid integer {text:?}")))
        }
        "real" => node
            .text
            .trim()
            .parse()
            .map(Plist::Real)
            .map_err(|_| invalid(format!("invalid real {:?}", node.text))),
        "true" => Ok(Plist::Bool(true)),
        "false" => Ok(Plist::Bool(false)),
        "data" => base64_decode(&node.text).map(Plist::Data),
        "date" => Ok(Plist::Date(node.text.trim().to_owned())),
        other => Err(invalid(format!("unknown element {other}"))),
    }
}

pub fn loads(bytes: &[u8]) -> Result<Plist, PlistError> {
    if bytes.starts_with(b"bplist00") {
        return Err(invalid("binary property lists are not supported"));
    }
    let mut reader = Reader { bytes, at: 0 };
    let root = reader.document()?;
    if root.name != "plist" {
        return Err(invalid("not a property list"));
    }
    match root.children.as_slice() {
        [only] => value_of(only),
        [] | [_, _, ..] => Err(invalid("a plist holds exactly one value")),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn write_value(value: &Plist, depth: usize, out: &mut String) {
    let indent = "\t".repeat(depth);
    match value {
        Plist::Dict(fields) if fields.is_empty() => out.push_str(&format!("{indent}<dict/>\n")),
        Plist::Dict(fields) => {
            out.push_str(&format!("{indent}<dict>\n"));
            for (key, field) in fields {
                out.push_str(&format!("{indent}\t<key>{}</key>\n", escape(key)));
                write_value(field, depth + 1, out);
            }
            out.push_str(&format!("{indent}</dict>\n"));
        }
        Plist::Array(items) if items.is_empty() => out.push_str(&format!("{indent}<array/>\n")),
        Plist::Array(items) => {
            out.push_str(&format!("{indent}<array>\n"));
            for item in items {
                write_value(item, depth + 1, out);
            }
            out.push_str(&format!("{indent}</array>\n"));
        }
        Plist::String(text) => {
            out.push_str(&format!("{indent}<string>{}</string>\n", escape(text)))
        }
        Plist::Integer(number) => out.push_str(&format!("{indent}<integer>{number}</integer>\n")),
        Plist::Real(number) => out.push_str(&format!(
            "{indent}<real>{}</real>\n",
            super::python::python_float(*number)
        )),
        Plist::Bool(true) => out.push_str(&format!("{indent}<true/>\n")),
        Plist::Bool(false) => out.push_str(&format!("{indent}<false/>\n")),
        Plist::Data(bytes) => {
            out.push_str(&format!("{indent}<data>{}</data>\n", base64_encode(bytes)))
        }
        Plist::Date(text) => out.push_str(&format!("{indent}<date>{}</date>\n", escape(text))),
    }
}

pub fn dumps(value: &Plist) -> Vec<u8> {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n",
    );
    write_value(value, 0, &mut out);
    out.push_str("</plist>\n");
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Plist, dumps, loads};

    #[test]
    fn values_survive_a_round_trip() {
        let value = Plist::Array(vec![Plist::Dict(BTreeMap::from([
            ("a&b".to_owned(), Plist::String("<x>".into())),
            ("n".to_owned(), Plist::Integer(25_500_000_000)),
            ("r".to_owned(), Plist::Real(0.5)),
            ("t".to_owned(), Plist::Bool(true)),
            ("d".to_owned(), Plist::Data(b"hello".to_vec())),
            ("e".to_owned(), Plist::Array(Vec::new())),
            (
                "when".to_owned(),
                Plist::Date("2024-01-02T03:04:05Z".into()),
            ),
        ]))]);

        assert_eq!(Ok(value.clone()), loads(&dumps(&value)));
    }
}
