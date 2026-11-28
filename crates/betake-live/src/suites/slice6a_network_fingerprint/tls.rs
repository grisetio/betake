use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::md5::md5_hex;

pub type Record = Value;

pub const TLS_HANDSHAKE: u64 = 22;
pub const CLIENT_HELLO: u64 = 1;
pub const GREASE: &str = "GREASE";
pub const VARIES: &str = "<varies>";
pub const TCP: &str = "t";
pub const QUIC: &str = "q";
pub const SNI_EXTENSION: u64 = 0x0000;
pub const SUPPORTED_GROUPS_EXTENSION: u64 = 0x000A;
pub const POINT_FORMATS_EXTENSION: u64 = 0x000B;
pub const SIGNATURE_ALGORITHMS_EXTENSION: u64 = 0x000D;
pub const ALPN_EXTENSION: u64 = 0x0010;
pub const SUPPORTED_VERSIONS_EXTENSION: u64 = 0x002B;
pub const JA4_UNSORTED_EXTENSIONS: [u64; 2] = [SNI_EXTENSION, ALPN_EXTENSION];
pub const ECH_GREASE_AEADS: [u64; 2] = [0x0001, 0x0003];
pub const PERMUTING_TRANSPORTS: [&str; 1] = [QUIC];
pub const VERSION_INFORMATION_PARAMETER: u64 = 0x11;
pub const VARINT_TRANSPORT_PARAMETERS: [u64; 12] = [
    0x01, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0E, 0x20,
];
pub const CONNECTION_ID_TRANSPORT_PARAMETERS: [u64; 3] = [0x00, 0x0F, 0x10];

pub fn tls_version_name(version: u64) -> Option<&'static str> {
    match version {
        0x0304 => Some("13"),
        0x0303 => Some("12"),
        0x0302 => Some("11"),
        0x0301 => Some("10"),
        0x0300 => Some("s3"),
        _ => None,
    }
}

pub fn extension_name(kind: u64) -> Option<&'static str> {
    match kind {
        0x0000 => Some("server_name"),
        0x0005 => Some("status_request"),
        0x000A => Some("supported_groups"),
        0x000B => Some("ec_point_formats"),
        0x000D => Some("signature_algorithms"),
        0x0010 => Some("application_layer_protocol_negotiation"),
        0x0012 => Some("signed_certificate_timestamp"),
        0x0015 => Some("padding"),
        0x0017 => Some("extended_master_secret"),
        0x001B => Some("compress_certificate"),
        0x001C => Some("record_size_limit"),
        0x0022 => Some("delegated_credentials"),
        0x0023 => Some("session_ticket"),
        0x0029 => Some("pre_shared_key"),
        0x002A => Some("early_data"),
        0x002B => Some("supported_versions"),
        0x002C => Some("cookie"),
        0x002D => Some("psk_key_exchange_modes"),
        0x0033 => Some("key_share"),
        0x0039 => Some("quic_transport_parameters"),
        0xFE0D => Some("encrypted_client_hello"),
        0xFF01 => Some("renegotiation_info"),
        _ => None,
    }
}

pub fn transport_parameter_name(kind: u64) -> Option<&'static str> {
    match kind {
        0x00 => Some("original_destination_connection_id"),
        0x01 => Some("max_idle_timeout"),
        0x02 => Some("stateless_reset_token"),
        0x03 => Some("max_udp_payload_size"),
        0x04 => Some("initial_max_data"),
        0x05 => Some("initial_max_stream_data_bidi_local"),
        0x06 => Some("initial_max_stream_data_bidi_remote"),
        0x07 => Some("initial_max_stream_data_uni"),
        0x08 => Some("initial_max_streams_bidi"),
        0x09 => Some("initial_max_streams_uni"),
        0x0A => Some("ack_delay_exponent"),
        0x0B => Some("max_ack_delay"),
        0x0C => Some("disable_active_migration"),
        0x0D => Some("preferred_address"),
        0x0E => Some("active_connection_id_limit"),
        0x0F => Some("initial_source_connection_id"),
        0x10 => Some("retry_source_connection_id"),
        0x11 => Some("version_information"),
        0x20 => Some("max_datagram_frame_size"),
        0x2AB2 => Some("grease_quic_bit"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ParseError(pub String);

pub fn is_grease(value: u64) -> bool {
    value & 0x0F0F == 0x0A0A && value >> 8 == value & 0xFF
}

pub fn code(value: u64) -> String {
    if is_grease(value) {
        GREASE.into()
    } else {
        format!("0x{value:04x}")
    }
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn ascii(data: &[u8]) -> Result<String, ParseError> {
    if data.is_ascii() {
        Ok(data.iter().map(|byte| char::from(*byte)).collect())
    } else {
        Err(ParseError("the text is not ASCII".into()))
    }
}

pub fn latin1(data: &[u8]) -> String {
    data.iter().map(|byte| char::from(*byte)).collect()
}

pub fn py_slice(data: &[u8], start: i64, end: i64) -> &[u8] {
    let length = i64::try_from(data.len()).unwrap_or(i64::MAX);
    let clamp = |index: i64| {
        let index = if index < 0 { index + length } else { index };
        usize::try_from(index.clamp(0, length)).unwrap_or(0)
    };
    let (start, end) = (clamp(start), clamp(end));
    if start >= end {
        return &[];
    }
    data.get(start..end).unwrap_or_default()
}

pub fn big_endian(data: &[u8]) -> u64 {
    data.iter()
        .fold(0_u64, |value, byte| value << 8 | u64::from(*byte))
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub offset: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.offset
    }

    pub fn peek(&self) -> Result<u8, ParseError> {
        self.data
            .get(self.offset)
            .copied()
            .ok_or_else(|| ParseError("index out of range".into()))
    }

    pub fn take(&mut self, count: usize) -> Result<&'a [u8], ParseError> {
        if count > self.remaining() {
            return Err(ParseError(format!(
                "wanted {count} bytes, {} left",
                self.remaining()
            )));
        }
        let chunk = self
            .data
            .get(self.offset..self.offset + count)
            .unwrap_or_default();
        self.offset += count;
        Ok(chunk)
    }

    pub fn take_signed(&mut self, count: i64) -> Result<&'a [u8], ParseError> {
        match usize::try_from(count) {
            Ok(count) => self.take(count),
            Err(_) => Err(ParseError(format!(
                "wanted {count} bytes, {} left",
                self.remaining()
            ))),
        }
    }

    pub fn uint(&mut self, size: usize) -> Result<u64, ParseError> {
        Ok(big_endian(self.take(size)?))
    }

    pub fn vector(&mut self, length_size: usize) -> Result<&'a [u8], ParseError> {
        let length = self.uint(length_size)?;
        self.take(usize::try_from(length).unwrap_or(usize::MAX))
    }

    pub fn varint(&mut self) -> Result<u64, ParseError> {
        let first = self.uint(1)?;
        let mut value = first & 0x3F;
        for _ in 0..(1_u32 << (first >> 6)) - 1 {
            value = value << 8 | self.uint(1)?;
        }
        Ok(value)
    }

    pub fn varint_vector(&mut self) -> Result<&'a [u8], ParseError> {
        let length = self.varint()?;
        self.take(usize::try_from(length).unwrap_or(usize::MAX))
    }

    pub fn rest(&mut self) -> Result<&'a [u8], ParseError> {
        self.take(self.remaining())
    }
}

pub fn uint16s(data: &[u8]) -> Result<Vec<u64>, ParseError> {
    let mut reader = Reader::new(data);
    (0..reader.remaining() / 2)
        .map(|_| reader.uint(2))
        .collect()
}

pub fn uint32s(data: &[u8]) -> Result<Vec<u64>, ParseError> {
    let mut reader = Reader::new(data);
    (0..reader.remaining() / 4)
        .map(|_| reader.uint(4))
        .collect()
}

pub fn handshake_message(handshake: &[u8]) -> Option<Vec<u8>> {
    if handshake.len() < 4 {
        return None;
    }
    let end = 4 + usize::try_from(big_endian(handshake.get(1..4)?)).ok()?;
    if handshake.len() >= end {
        handshake.get(..end).map(<[u8]>::to_vec)
    } else {
        None
    }
}

pub fn first_handshake_message(records: &[u8]) -> Result<Option<Vec<u8>>, ParseError> {
    let mut reader = Reader::new(records);
    let mut handshake = Vec::new();
    while reader.remaining() >= 5 {
        let content_type = reader.uint(1)?;
        reader.uint(2)?;
        let length = usize::try_from(reader.uint(2)?).unwrap_or(usize::MAX);
        if reader.remaining() < length {
            return Ok(None);
        }
        if content_type != TLS_HANDSHAKE {
            return Err(ParseError(format!(
                "record type {content_type} before the ClientHello"
            )));
        }
        handshake.extend_from_slice(reader.take(length)?);
        if let Some(message) = handshake_message(&handshake) {
            return Ok(Some(message));
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extension {
    pub kind: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello {
    pub legacy_version: u64,
    pub random: Vec<u8>,
    pub session_id: Vec<u8>,
    pub cipher_suites: Vec<u64>,
    pub compression_methods: Vec<u8>,
    pub extensions: Vec<Extension>,
}

impl ClientHello {
    pub fn extension(&self, kind: u64) -> Option<&[u8]> {
        self.extensions
            .iter()
            .find(|extension| extension.kind == kind)
            .map(|extension| extension.data.as_slice())
    }

    pub fn uint16_list(&self, kind: u64, length_size: usize) -> Result<Vec<u64>, ParseError> {
        match self.extension(kind) {
            None => Ok(Vec::new()),
            Some(data) => uint16s(Reader::new(data).vector(length_size)?),
        }
    }
}

pub fn parse_client_hello(message: &[u8]) -> Result<ClientHello, ParseError> {
    let mut reader = Reader::new(message);
    if reader.uint(1)? != CLIENT_HELLO {
        return Err(ParseError(
            "the handshake message is not a ClientHello".into(),
        ));
    }
    let length = usize::try_from(reader.uint(3)?).unwrap_or(usize::MAX);
    let mut body = Reader::new(reader.take(length)?);
    let legacy_version = body.uint(2)?;
    let random = body.take(32)?.to_vec();
    let session_id = body.vector(1)?.to_vec();
    let cipher_suites = uint16s(body.vector(2)?)?;
    let compression_methods = body.vector(1)?.to_vec();
    let mut extensions = Vec::new();
    if body.remaining() > 0 {
        let mut listed = Reader::new(body.vector(2)?);
        while listed.remaining() > 0 {
            let kind = listed.uint(2)?;
            extensions.push(Extension {
                kind,
                data: listed.vector(2)?.to_vec(),
            });
        }
    }
    if body.remaining() > 0 {
        return Err(ParseError(
            "bytes follow the ClientHello's extensions".into(),
        ));
    }
    Ok(ClientHello {
        legacy_version,
        random,
        session_id,
        cipher_suites,
        compression_methods,
        extensions,
    })
}

pub fn codes(values: &[u64]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|value| Value::from(code(*value)))
            .collect(),
    )
}

fn bytes_list(data: &[u8]) -> Value {
    Value::Array(data.iter().map(|byte| Value::from(*byte)).collect())
}

pub fn server_names(data: &[u8]) -> Result<Value, ParseError> {
    let mut listed = Reader::new(Reader::new(data).vector(2)?);
    let mut names = Vec::new();
    while listed.remaining() > 0 {
        let kind = listed.uint(1)?;
        names.push(json!({"type": kind, "name": ascii(listed.vector(2)?)?}));
    }
    Ok(Value::Array(names))
}

pub fn alpn_protocols(data: &[u8]) -> Result<Vec<String>, ParseError> {
    let mut listed = Reader::new(Reader::new(data).vector(2)?);
    let mut protocols = Vec::new();
    while listed.remaining() > 0 {
        protocols.push(ascii(listed.vector(1)?)?);
    }
    Ok(protocols)
}

pub fn key_shares(data: &[u8]) -> Result<Value, ParseError> {
    let mut listed = Reader::new(Reader::new(data).vector(2)?);
    let mut shares = Vec::new();
    while listed.remaining() > 0 {
        let group = listed.uint(2)?;
        shares.push(json!({"group": code(group), "length": listed.vector(2)?.len()}));
    }
    Ok(Value::Array(shares))
}

pub fn status_request(data: &[u8]) -> Result<Value, ParseError> {
    let mut reader = Reader::new(data);
    let kind = reader.uint(1)?;
    let responder_ids = hex(reader.vector(2)?);
    let extensions = hex(reader.vector(2)?);
    Ok(json!({"type": kind, "responder_ids": responder_ids, "extensions": extensions}))
}

pub fn ech_grease_aeads_shown() -> String {
    let mut aeads = ECH_GREASE_AEADS.to_vec();
    aeads.sort_unstable();
    aeads
        .iter()
        .map(|aead| code(*aead))
        .collect::<Vec<_>>()
        .join("|")
}

pub fn encrypted_client_hello(data: &[u8]) -> Result<Value, ParseError> {
    let mut reader = Reader::new(data);
    let kind = reader.uint(1)?;
    if kind != 0 {
        return Ok(json!({"type": kind, "length": data.len()}));
    }
    let kdf = reader.uint(2)?;
    let aead = reader.uint(2)?;
    reader.uint(1)?;
    let enc_length = reader.vector(2)?.len();
    let payload_length = reader.vector(2)?.len();
    Ok(json!({
        "type": kind,
        "kdf": code(kdf),
        "aead": if ECH_GREASE_AEADS.contains(&aead) { ech_grease_aeads_shown() } else { code(aead) },
        "config_id": VARIES,
        "enc_length": enc_length,
        "payload_length": payload_length,
    }))
}

pub fn pre_shared_key(data: &[u8]) -> Result<Value, ParseError> {
    let mut reader = Reader::new(data);
    let mut identities = Reader::new(reader.vector(2)?);
    let mut identity_lengths = Vec::new();
    while identities.remaining() > 0 {
        identity_lengths.push(identities.vector(2)?.len());
        identities.uint(4)?;
    }
    let mut binders = Reader::new(reader.vector(2)?);
    let mut binder_lengths = Vec::new();
    while binders.remaining() > 0 {
        binder_lengths.push(binders.vector(1)?.len());
    }
    Ok(json!({"identity_lengths": identity_lengths, "binder_lengths": binder_lengths}))
}

pub fn is_grease_transport_parameter(kind: u64) -> bool {
    kind >= 27 && (kind - 27).is_multiple_of(31)
}

pub fn is_grease_quic_version(version: u64) -> bool {
    version & 0x0F0F_0F0F == 0x0A0A_0A0A
}

pub fn transport_parameter_value(kind: u64, value: &[u8]) -> Result<Value, ParseError> {
    if VARINT_TRANSPORT_PARAMETERS.contains(&kind) {
        return Ok(Value::from(Reader::new(value).varint()?));
    }
    if CONNECTION_ID_TRANSPORT_PARAMETERS.contains(&kind) {
        return Ok(json!({"length": value.len()}));
    }
    if kind == VERSION_INFORMATION_PARAMETER {
        return Ok(Value::Array(
            uint32s(value)?
                .into_iter()
                .map(|version| {
                    Value::from(if is_grease_quic_version(version) {
                        GREASE.to_owned()
                    } else {
                        format!("0x{version:08x}")
                    })
                })
                .collect(),
        ));
    }
    Ok(Value::from(hex(value)))
}

pub fn transport_parameters(data: &[u8]) -> Result<Value, ParseError> {
    let mut reader = Reader::new(data);
    let mut parameters = Vec::new();
    while reader.remaining() > 0 {
        let kind = reader.varint()?;
        let value = reader.varint_vector()?;
        if is_grease_transport_parameter(kind) {
            parameters.push(json!({"id": GREASE}));
        } else {
            let id =
                transport_parameter_name(kind).map_or_else(|| format!("0x{kind:x}"), str::to_owned);
            parameters.push(json!({"id": id, "value": transport_parameter_value(kind, value)?}));
        }
    }
    Ok(Value::Array(parameters))
}

fn read_extension(kind: u64, data: &[u8]) -> Option<Result<Value, ParseError>> {
    let codes_of = |length_size: usize| -> Result<Value, ParseError> {
        Ok(codes(&uint16s(Reader::new(data).vector(length_size)?)?))
    };
    let length = || Ok(json!({"length": data.len()}));
    Some(match kind {
        0x0000 => server_names(data),
        0x0005 => status_request(data),
        0x000A | 0x000D | 0x0022 => codes_of(2),
        0x001B | 0x002B => codes_of(1),
        0x000B | 0x002D => Reader::new(data).vector(1).map(bytes_list),
        0x0010 => alpn_protocols(data).map(Value::from),
        0x0015 | 0x0023 => length(),
        0x001C => Reader::new(data).uint(2).map(Value::from),
        0x0029 => pre_shared_key(data),
        0x0033 => key_shares(data),
        0x0039 => transport_parameters(data),
        0xFE0D => encrypted_client_hello(data),
        _ => return None,
    })
}

pub fn extension_record(extension: &Extension) -> Result<Record, ParseError> {
    if is_grease(extension.kind) {
        return Ok(json!({"type": GREASE, "length": extension.data.len()}));
    }
    let data = match read_extension(extension.kind, &extension.data) {
        None => Value::from(hex(&extension.data)),
        Some(read) => read?,
    };
    Ok(json!({
        "type": code(extension.kind),
        "name": extension_name(extension.kind).unwrap_or("unknown"),
        "data": data,
    }))
}

pub fn client_hello_record(hello: &ClientHello) -> Result<Record, ParseError> {
    Ok(json!({
        "legacy_version": code(hello.legacy_version),
        "random_length": hello.random.len(),
        "session_id_length": hello.session_id.len(),
        "cipher_suites": codes(&hello.cipher_suites),
        "compression_methods": bytes_list(&hello.compression_methods),
        "extensions": hello
            .extensions
            .iter()
            .map(extension_record)
            .collect::<Result<Vec<_>, _>>()?,
    }))
}

pub fn without_grease(values: &[u64]) -> Vec<u64> {
    values
        .iter()
        .copied()
        .filter(|value| !is_grease(*value))
        .collect()
}

fn dashed(values: impl IntoIterator<Item = u64>) -> String {
    values
        .into_iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join("-")
}

pub fn ja3(hello: &ClientHello) -> Result<String, ParseError> {
    let point_formats = match hello.extension(POINT_FORMATS_EXTENSION) {
        None => String::new(),
        Some(data) => dashed(
            Reader::new(data)
                .vector(1)?
                .iter()
                .map(|byte| u64::from(*byte)),
        ),
    };
    Ok([
        hello.legacy_version.to_string(),
        dashed(without_grease(&hello.cipher_suites)),
        dashed(
            hello
                .extensions
                .iter()
                .map(|extension| extension.kind)
                .filter(|kind| !is_grease(*kind)),
        ),
        dashed(without_grease(
            &hello.uint16_list(SUPPORTED_GROUPS_EXTENSION, 2)?,
        )),
        point_formats,
    ]
    .join(","))
}

pub fn ja3_hash(hello: &ClientHello) -> Result<String, ParseError> {
    Ok(md5_hex(ja3(hello)?.as_bytes()))
}

pub fn truncated_sha256(text: &str) -> String {
    if text.is_empty() {
        return "0".repeat(12);
    }
    hex(&Sha256::digest(text.as_bytes()))
        .chars()
        .take(12)
        .collect()
}

fn four_hex(values: impl IntoIterator<Item = u64>) -> String {
    values
        .into_iter()
        .map(|value| format!("{value:04x}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn ja4(hello: &ClientHello, transport: &str) -> Result<String, ParseError> {
    let versions = without_grease(&hello.uint16_list(SUPPORTED_VERSIONS_EXTENSION, 1)?);
    let version = tls_version_name(
        versions
            .iter()
            .copied()
            .max()
            .unwrap_or(hello.legacy_version),
    )
    .unwrap_or("00");
    let ciphers = without_grease(&hello.cipher_suites);
    let extensions: Vec<u64> = hello
        .extensions
        .iter()
        .map(|extension| extension.kind)
        .filter(|kind| !is_grease(*kind))
        .collect();
    let protocols = match hello.extension(ALPN_EXTENSION) {
        Some(alpn) => alpn_protocols(alpn)?,
        None => Vec::new(),
    };
    let first = protocols.first().cloned().unwrap_or_default();
    let alpn_mark = match (first.chars().next(), first.chars().last()) {
        (Some(head), Some(tail)) => format!("{head}{tail}"),
        (None, _) | (_, None) => "00".into(),
    };
    let head = format!(
        "{transport}{version}{}{:02}{:02}{alpn_mark}",
        if extensions.contains(&SNI_EXTENSION) {
            'd'
        } else {
            'i'
        },
        ciphers.len().min(99),
        extensions.len().min(99),
    );
    let mut sorted_kinds = extensions.clone();
    sorted_kinds.sort_unstable();
    let sorted_extensions = four_hex(
        sorted_kinds
            .into_iter()
            .filter(|kind| !JA4_UNSORTED_EXTENSIONS.contains(kind)),
    );
    let algorithms = four_hex(without_grease(
        &hello.uint16_list(SIGNATURE_ALGORITHMS_EXTENSION, 2)?,
    ));
    let mut sorted_ciphers = ciphers;
    sorted_ciphers.sort_unstable();
    Ok([
        head,
        truncated_sha256(&four_hex(sorted_ciphers)),
        truncated_sha256(&if algorithms.is_empty() {
            sorted_extensions
        } else {
            format!("{sorted_extensions}_{algorithms}")
        }),
    ]
    .join("_"))
}

pub fn tls_record(hello: &ClientHello, transport: &str) -> Result<Record, ParseError> {
    let record = client_hello_record(hello)?;
    if !PERMUTING_TRANSPORTS.contains(&transport) {
        return Ok(json!({
            "client_hello": record,
            "ja3": ja3(hello)?,
            "ja3_hash": ja3_hash(hello)?,
            "ja4": ja4(hello, transport)?,
        }));
    }
    let mut fields: Map<String, Value> = match record {
        Value::Object(fields) => fields,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Map::new()
        }
    };
    if let Some(Value::Array(extensions)) = fields.get_mut("extensions") {
        extensions.sort_by_key(|extension| match &extension["type"] {
            Value::String(kind) => kind.clone(),
            other @ (Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::Array(_)
            | Value::Object(_)) => other.to_string(),
        });
    }
    Ok(json!({
        "client_hello": Value::Object(fields),
        "ja3": VARIES,
        "ja3_hash": VARIES,
        "ja4": ja4(hello, transport)?,
    }))
}
