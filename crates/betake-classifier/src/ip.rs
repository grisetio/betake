const HEXTET_COUNT: usize = 8;
const MAX_IPV6_CHARS: usize = 45;
const MAX_OCTET_CHARS: usize = 3;
const MAX_HEXTET_CHARS: usize = 4;
const IPV4_MAPPED_PREFIX: u128 = 0xFFFF;

const IPV4_PRIVATE: [(u32, u32); 14] = [
    (0x0000_0000, 8),
    (0x0A00_0000, 8),
    (0x7F00_0000, 8),
    (0xA9FE_0000, 16),
    (0xAC10_0000, 12),
    (0xC000_0000, 24),
    (0xC000_00AA, 31),
    (0xC000_0200, 24),
    (0xC0A8_0000, 16),
    (0xC612_0000, 15),
    (0xC633_6400, 24),
    (0xCB00_7100, 24),
    (0xF000_0000, 4),
    (0xFFFF_FFFF, 32),
];
const IPV4_PRIVATE_EXCEPTIONS: [(u32, u32); 2] = [(0xC000_0009, 32), (0xC000_000A, 32)];
const IPV4_LOOPBACK: (u32, u32) = (0x7F00_0000, 8);
const IPV4_LINK_LOCAL: (u32, u32) = (0xA9FE_0000, 16);

const IPV6_PRIVATE: [(u128, u32); 11] = [
    (0x1, 128),
    (0x0, 128),
    (0xFFFF_0000_0000, 96),
    (0x0064_FF9B_0001 << 80, 48),
    (0x0100 << 112, 64),
    (0x2001 << 112, 23),
    (0x2001_0DB8 << 96, 32),
    (0x2002 << 112, 16),
    (0x3FFF << 112, 20),
    (0xFC00 << 112, 7),
    (0xFE80 << 112, 10),
];
const IPV6_PRIVATE_EXCEPTIONS: [(u128, u32); 6] = [
    ((0x2001_0001 << 96) | 0x1, 128),
    ((0x2001_0001 << 96) | 0x2, 128),
    (0x2001_0003 << 96, 32),
    (0x2001_0004_0112 << 80, 48),
    (0x2001_0020 << 96, 28),
    (0x2001_0030 << 96, 28),
];
const IPV6_LINK_LOCAL: (u128, u32) = (0xFE80 << 112, 10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpAddress {
    V4(u32),
    V6 { bits: u128, scope: Option<String> },
}

fn in_v4(address: u32, (network, prefix): (u32, u32)) -> bool {
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    address & mask == network
}

fn in_v6(address: u128, (network, prefix): (u128, u32)) -> bool {
    let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
    address & mask == network
}

impl IpAddress {
    pub fn parse(text: &str) -> Option<Self> {
        parse_v4(text)
            .map(Self::V4)
            .or_else(|| parse_v6(text).map(|(bits, scope)| Self::V6 { bits, scope }))
    }

    fn ipv4_mapped(&self) -> Option<u32> {
        match self {
            Self::V4(_) => None,
            Self::V6 { bits, .. } => (bits >> 32 == IPV4_MAPPED_PREFIX)
                .then(|| u32::try_from(bits & u128::from(u32::MAX)).ok())
                .flatten(),
        }
    }

    fn v4_or_mapped(&self) -> Option<u32> {
        match self {
            Self::V4(address) => Some(*address),
            Self::V6 { .. } => self.ipv4_mapped(),
        }
    }

    pub fn is_loopback(&self) -> bool {
        match (self.v4_or_mapped(), self) {
            (Some(address), _) => in_v4(address, IPV4_LOOPBACK),
            (None, Self::V6 { bits, .. }) => *bits == 1,
            (None, Self::V4(_)) => false,
        }
    }

    pub fn is_private(&self) -> bool {
        match (self.v4_or_mapped(), self) {
            (Some(address), _) => {
                IPV4_PRIVATE.iter().any(|&network| in_v4(address, network))
                    && !IPV4_PRIVATE_EXCEPTIONS
                        .iter()
                        .any(|&network| in_v4(address, network))
            }
            (None, Self::V6 { bits, .. }) => {
                IPV6_PRIVATE.iter().any(|&network| in_v6(*bits, network))
                    && !IPV6_PRIVATE_EXCEPTIONS
                        .iter()
                        .any(|&network| in_v6(*bits, network))
            }
            (None, Self::V4(_)) => false,
        }
    }

    pub fn is_link_local(&self) -> bool {
        match (self.v4_or_mapped(), self) {
            (Some(address), _) => in_v4(address, IPV4_LINK_LOCAL),
            (None, Self::V6 { bits, .. }) => in_v6(*bits, IPV6_LINK_LOCAL),
            (None, Self::V4(_)) => false,
        }
    }

    pub fn is_unspecified(&self) -> bool {
        match (self.v4_or_mapped(), self) {
            (Some(address), _) => address == 0,
            (None, Self::V6 { bits, .. }) => *bits == 0,
            (None, Self::V4(_)) => false,
        }
    }

    pub fn compressed(&self) -> String {
        match self {
            Self::V4(address) => v4_text(*address),
            Self::V6 { bits, scope } => {
                let address = match self.ipv4_mapped() {
                    Some(mapped) => format!("{}:{}", v6_text(bits >> 32), v4_text(mapped)),
                    None => v6_text(*bits),
                };
                match scope {
                    Some(scope) => format!("{address}%{scope}"),
                    None => address,
                }
            }
        }
    }
}

fn v4_text(address: u32) -> String {
    let [a, b, c, d] = address.to_be_bytes();
    format!("{a}.{b}.{c}.{d}")
}

fn v6_text(bits: u128) -> String {
    let hextets: Vec<String> = (0..HEXTET_COUNT)
        .rev()
        .map(|index| format!("{:x}", (bits >> (16 * index)) & 0xFFFF))
        .collect();
    compress_hextets(hextets).join(":")
}

fn compress_hextets(mut hextets: Vec<String>) -> Vec<String> {
    let mut best: Option<(usize, usize)> = None;
    let mut run: Option<(usize, usize)> = None;
    for (index, hextet) in hextets.iter().enumerate() {
        if hextet == "0" {
            let (start, length) = run.map_or((index, 1), |(start, length)| (start, length + 1));
            run = Some((start, length));
            if best.is_none_or(|(_, best_length)| length > best_length) {
                best = Some((start, length));
            }
        } else {
            run = None;
        }
    }
    if let Some((start, length)) = best.filter(|&(_, length)| length > 1) {
        let end = start + length;
        if end == hextets.len() {
            hextets.push(String::new());
        }
        hextets.splice(start..end, [String::new()]);
        if start == 0 {
            hextets.insert(0, String::new());
        }
    }
    hextets
}

fn parse_v4(text: &str) -> Option<u32> {
    if text.contains('/') {
        return None;
    }
    let octets: Vec<&str> = text.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let mut address = 0u32;
    for octet in octets {
        address = (address << 8) | u32::from(parse_octet(octet)?);
    }
    Some(address)
}

fn parse_octet(octet: &str) -> Option<u8> {
    if octet.is_empty() || !octet.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if octet.len() > MAX_OCTET_CHARS || (octet != "0" && octet.starts_with('0')) {
        return None;
    }
    octet.parse().ok()
}

fn parse_v6(text: &str) -> Option<(u128, Option<String>)> {
    if text.contains('/') {
        return None;
    }
    let (address, scope) = match text.split_once('%') {
        Some((address, scope)) => {
            if scope.is_empty() || scope.contains('%') {
                return None;
            }
            (address, Some(scope.to_owned()))
        }
        None => (text, None),
    };
    Some((parse_v6_bits(address)?, scope))
}

fn parse_v6_bits(text: &str) -> Option<u128> {
    if text.is_empty() || text.chars().count() > MAX_IPV6_CHARS {
        return None;
    }
    let max_parts = HEXTET_COUNT + 1;
    let mut parts: Vec<String> = text.splitn(max_parts + 1, ':').map(str::to_owned).collect();
    if parts.len() < 3 {
        return None;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let ipv4 = parse_v4(&parts.pop()?)?;
        parts.push(format!("{:x}", ipv4 >> 16));
        parts.push(format!("{:x}", ipv4 & 0xFFFF));
    }
    if parts.len() > max_parts {
        return None;
    }
    let mut skip_index = None;
    for (index, part) in parts.iter().enumerate().take(parts.len() - 1).skip(1) {
        if part.is_empty() {
            if skip_index.is_some() {
                return None;
            }
            skip_index = Some(index);
        }
    }
    let first_empty = parts.first().is_some_and(String::is_empty);
    let last_empty = parts.last().is_some_and(String::is_empty);
    let (parts_hi, parts_lo, parts_skipped) = match skip_index {
        Some(skip_index) => {
            let mut parts_hi = skip_index;
            let mut parts_lo = parts.len() - skip_index - 1;
            if first_empty {
                parts_hi -= 1;
                if parts_hi != 0 {
                    return None;
                }
            }
            if last_empty {
                parts_lo -= 1;
                if parts_lo != 0 {
                    return None;
                }
            }
            let parts_skipped = HEXTET_COUNT.checked_sub(parts_hi + parts_lo)?;
            if parts_skipped < 1 {
                return None;
            }
            (parts_hi, parts_lo, parts_skipped)
        }
        None => {
            if parts.len() != HEXTET_COUNT || first_empty || last_empty {
                return None;
            }
            (parts.len(), 0, 0)
        }
    };
    let mut bits = 0u128;
    for part in parts.iter().take(parts_hi) {
        bits = (bits << 16) | u128::from(parse_hextet(part)?);
    }
    bits = bits
        .checked_shl(16 * u32::try_from(parts_skipped).ok()?)
        .unwrap_or(0);
    for part in parts.iter().skip(parts.len() - parts_lo) {
        bits = (bits << 16) | u128::from(parse_hextet(part)?);
    }
    Some(bits)
}

fn parse_hextet(hextet: &str) -> Option<u16> {
    if hextet.is_empty()
        || !hextet.bytes().all(|byte| byte.is_ascii_hexdigit())
        || hextet.len() > MAX_HEXTET_CHARS
    {
        return None;
    }
    u16::from_str_radix(hextet, 16).ok()
}
