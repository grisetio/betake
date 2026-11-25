const PROXY_PREFIX: &str = "proxy-";
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "content-length",
    "host",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
const MAX_LENGTH_DIGITS: usize = 19;

pub(crate) struct Listed<'header> {
    present: bool,
    tokens: Vec<String>,
    values: Vec<&'header str>,
}

pub(crate) enum Length {
    Absent,
    Valid(u64),
    Invalid,
}

impl<'header> Listed<'header> {
    pub(crate) fn of(headers: &[httparse::Header<'header>], name: &str) -> Option<Self> {
        let mut listed = Self {
            present: false,
            tokens: Vec::new(),
            values: Vec::new(),
        };
        for header in headers
            .iter()
            .filter(|header| header.name.eq_ignore_ascii_case(name))
        {
            let value = std::str::from_utf8(header.value).ok()?;
            listed.present = true;
            listed.values.push(value);
            listed.tokens.extend(
                value
                    .split(',')
                    .map(|token| token.trim_matches([' ', '\t']).to_ascii_lowercase())
                    .filter(|token| !token.is_empty()),
            );
        }
        Some(listed)
    }

    pub(crate) fn present(&self) -> bool {
        self.present
    }

    pub(crate) fn tokens(&self) -> &[String] {
        &self.tokens
    }

    pub(crate) fn names(&self, token: &str) -> bool {
        self.tokens.iter().any(|listed| listed == token)
    }

    pub(crate) fn joined(&self) -> String {
        self.values.join(", ")
    }
}

pub(crate) fn content_length(headers: &[httparse::Header<'_>]) -> Length {
    let mut found: Option<u64> = None;
    for header in headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("content-length"))
    {
        let Ok(value) = std::str::from_utf8(header.value) else {
            return Length::Invalid;
        };
        for part in value.split(',') {
            let part = part.trim_matches([' ', '\t']);
            let digits = !part.is_empty()
                && part.len() <= MAX_LENGTH_DIGITS
                && part.bytes().all(|byte| byte.is_ascii_digit());
            let Some(length) = digits.then(|| part.parse::<u64>().ok()).flatten() else {
                return Length::Invalid;
            };
            if found.is_some_and(|earlier| earlier != length) {
                return Length::Invalid;
            }
            found = Some(length);
        }
    }
    found.map_or(Length::Absent, Length::Valid)
}

pub(crate) fn end_to_end<'header>(
    headers: &'header [httparse::Header<'header>],
    connection: &Listed<'_>,
) -> impl Iterator<Item = &'header httparse::Header<'header>> {
    headers.iter().filter(move |header| {
        let lowered = header.name.to_ascii_lowercase();
        !lowered.starts_with(PROXY_PREFIX)
            && !HOP_BY_HOP.contains(&lowered.as_str())
            && !connection.names(&lowered)
    })
}

pub(crate) fn write(head: &mut Vec<u8>, name: &str, value: &[u8]) {
    head.extend_from_slice(name.as_bytes());
    head.extend_from_slice(b": ");
    head.extend_from_slice(value);
    head.extend_from_slice(b"\r\n");
}
