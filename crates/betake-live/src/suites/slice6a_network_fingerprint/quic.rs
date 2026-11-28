use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::tls::{
    ParseError, QUIC, Reader, Record, big_endian, handshake_message, parse_client_hello, py_slice,
    tls_record,
};

pub const QUIC_V1: u64 = 0x0000_0001;
pub const QUIC_V1_INITIAL_SALT: [u8; 20] = [
    0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17, 0x9a, 0xe6, 0xa4, 0xc8, 0x0c, 0xad,
    0xcc, 0xbb, 0x7f, 0x0a,
];
pub const GCM_TAG: usize = 16;
pub const QUIC_SAMPLE_OFFSET: usize = 4;
pub const QUIC_SAMPLE: usize = 16;
pub const QUIC_PADDING: u64 = 0x00;
pub const QUIC_PING: u64 = 0x01;
pub const QUIC_ACK: u64 = 0x02;
pub const QUIC_ACK_ECN: u64 = 0x03;
pub const QUIC_CRYPTO: u64 = 0x06;
pub const QUIC_CONNECTION_CLOSE: u64 = 0x1C;
pub const INITIAL_DESTINATION_LENGTHS: std::ops::Range<usize> = 8..21;
const SHA256_BLOCK: usize = 64;

pub type RoundKeys = Vec<[u8; 16]>;

fn xtime(value: u32) -> u32 {
    let value = value << 1;
    if value & 0x100 != 0 {
        value ^ 0x11B
    } else {
        value
    }
}

fn rotate_left(value: u32, shift: u32) -> u32 {
    (value << shift | value >> (8 - shift)) & 0xFF
}

fn aes_sbox() -> &'static [u8; 256] {
    static BOX: OnceLock<[u8; 256]> = OnceLock::new();
    BOX.get_or_init(|| {
        let mut table = [0_u8; 256];
        let mut p: u32 = 1;
        let mut q: u32 = 1;
        loop {
            p = p ^ (p << 1 & 0xFF) ^ if p & 0x80 != 0 { 0x1B } else { 0 };
            q ^= q << 1;
            q ^= q << 2;
            q ^= q << 4;
            q &= 0xFF;
            if q & 0x80 != 0 {
                q ^= 0x09;
            }
            let entry = q
                ^ rotate_left(q, 1)
                ^ rotate_left(q, 2)
                ^ rotate_left(q, 3)
                ^ rotate_left(q, 4)
                ^ 0x63;
            if let Some(slot) = table.get_mut(usize::try_from(p).unwrap_or(0)) {
                *slot = u8::try_from(entry & 0xFF).unwrap_or(0);
            }
            if p == 1 {
                break;
            }
        }
        table[0] = 0x63;
        table
    })
}

fn substituted(byte: u8) -> u8 {
    aes_sbox()[usize::from(byte)]
}

pub fn aes128_round_keys(key: &[u8]) -> Result<RoundKeys, ParseError> {
    if key.len() != 16 {
        return Err(ParseError(format!(
            "an AES-128 key has 16 bytes, not {}",
            key.len()
        )));
    }
    let mut words: Vec<[u8; 4]> = key
        .chunks_exact(4)
        .map(|chunk| [chunk[0], chunk[1], chunk[2], chunk[3]])
        .collect();
    let mut constant: u32 = 1;
    for index in 4..44 {
        let mut word = words[index - 1];
        if index % 4 == 0 {
            word = [
                substituted(word[1]),
                substituted(word[2]),
                substituted(word[3]),
                substituted(word[0]),
            ];
            word[0] ^= u8::try_from(constant & 0xFF).unwrap_or(0);
            constant = xtime(constant);
        }
        let previous = words[index - 4];
        words.push([
            previous[0] ^ word[0],
            previous[1] ^ word[1],
            previous[2] ^ word[2],
            previous[3] ^ word[3],
        ]);
    }
    Ok(words
        .chunks_exact(4)
        .map(|round| {
            let mut bytes = [0_u8; 16];
            for (slot, byte) in bytes.iter_mut().zip(round.iter().flatten()) {
                *slot = *byte;
            }
            bytes
        })
        .collect())
}

fn mix_column(column: [u8; 4]) -> [u8; 4] {
    let total = column[0] ^ column[1] ^ column[2] ^ column[3];
    let mut mixed = [0_u8; 4];
    for (index, slot) in mixed.iter_mut().enumerate() {
        let doubled = xtime(u32::from(column[index] ^ column[(index + 1) % 4]));
        *slot = column[index] ^ total ^ u8::try_from(doubled & 0xFF).unwrap_or(0);
    }
    mixed
}

fn xor16(left: [u8; 16], right: &[u8; 16]) -> [u8; 16] {
    let mut out = left;
    for (slot, byte) in out.iter_mut().zip(right) {
        *slot ^= byte;
    }
    out
}

pub fn aes128_encrypt_block(round_keys: &RoundKeys, block: &[u8]) -> Result<[u8; 16], ParseError> {
    let block: [u8; 16] = block
        .try_into()
        .map_err(|_| ParseError(format!("an AES block has 16 bytes, not {}", block.len())))?;
    let key = |round: usize| {
        round_keys
            .get(round)
            .ok_or_else(|| ParseError("the AES schedule lacks a round key".into()))
    };
    let mut state = xor16(block, key(0)?);
    for round in 1..11 {
        let substituted_state = state.map(substituted);
        let mut shifted = [0_u8; 16];
        for (index, slot) in shifted.iter_mut().enumerate() {
            *slot = substituted_state[(index + 4 * (index % 4)) % 16];
        }
        state = shifted;
        if round < 10 {
            let mut mixed = [0_u8; 16];
            for column in 0..4 {
                let start = column * 4;
                let column_bytes = [
                    state[start],
                    state[start + 1],
                    state[start + 2],
                    state[start + 3],
                ];
                mixed
                    .get_mut(start..start + 4)
                    .unwrap_or_default()
                    .copy_from_slice(&mix_column(column_bytes));
            }
            state = mixed;
        }
        state = xor16(state, key(round)?);
    }
    Ok(state)
}

pub fn aes128_ctr(key: &[u8], counter_block: &[u8], data: &[u8]) -> Result<Vec<u8>, ParseError> {
    let round_keys = aes128_round_keys(key)?;
    let prefix = counter_block.get(..12).unwrap_or(counter_block);
    let counter = big_endian(counter_block.get(12..).unwrap_or_default());
    let mut output = Vec::with_capacity(data.len());
    for (index, chunk) in data.chunks(16).enumerate() {
        let mut block = prefix.to_vec();
        let step = u64::try_from(index).unwrap_or(0);
        let value = u32::try_from(counter.wrapping_add(step) & 0xFFFF_FFFF).unwrap_or(0);
        block.extend(value.to_be_bytes());
        let stream = aes128_encrypt_block(&round_keys, &block)?;
        output.extend(chunk.iter().zip(stream).map(|(byte, key)| byte ^ key));
    }
    Ok(output)
}

pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0_u8; SHA256_BLOCK];
    if key.len() > SHA256_BLOCK {
        block
            .get_mut(..32)
            .unwrap_or_default()
            .copy_from_slice(&Sha256::digest(key));
    } else {
        block
            .get_mut(..key.len())
            .unwrap_or_default()
            .copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5C));
    outer.update(inner.finalize());
    outer.finalize().into()
}

pub fn hkdf_extract(salt: &[u8], material: &[u8]) -> [u8; 32] {
    hmac_sha256(salt, material)
}

pub fn hkdf_expand_label(secret: &[u8], label: &str, length: usize) -> Vec<u8> {
    let mut full = b"tls13 ".to_vec();
    full.extend_from_slice(label.as_bytes());
    let mut info = u16::try_from(length).unwrap_or(0).to_be_bytes().to_vec();
    info.push(u8::try_from(full.len()).unwrap_or(0));
    info.extend(&full);
    info.push(0);
    let mut output = Vec::new();
    let mut block: Vec<u8> = Vec::new();
    let mut counter: u8 = 1;
    while output.len() < length {
        let mut message = block.clone();
        message.extend(&info);
        message.push(counter);
        block = hmac_sha256(secret, &message).to_vec();
        output.extend(&block);
        counter = counter.wrapping_add(1);
    }
    output.truncate(length);
    output
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicKeys {
    pub key: Vec<u8>,
    pub iv: Vec<u8>,
    pub hp: Vec<u8>,
}

pub fn client_initial_keys(destination: &[u8]) -> QuicKeys {
    let secret = hkdf_expand_label(
        &hkdf_extract(&QUIC_V1_INITIAL_SALT, destination),
        "client in",
        32,
    );
    QuicKeys {
        key: hkdf_expand_label(&secret, "quic key", 16),
        iv: hkdf_expand_label(&secret, "quic iv", 12),
        hp: hkdf_expand_label(&secret, "quic hp", 16),
    }
}

pub fn header_protection_mask(hp: &[u8], sample: &[u8]) -> Result<[u8; 16], ParseError> {
    aes128_encrypt_block(&aes128_round_keys(hp)?, sample)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicPacket {
    pub version: u64,
    pub packet_type: u64,
    pub destination: Vec<u8>,
    pub source: Vec<u8>,
    pub token_length: usize,
    pub packet_number_length: usize,
    pub plaintext: Option<Vec<u8>>,
}

pub fn quic_packet_type(packet_type: u64) -> &'static str {
    match packet_type {
        0 => "Initial",
        1 => "0-RTT",
        2 => "Handshake",
        _ => "Retry",
    }
}

fn signed(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub fn quic_packets(datagram: &[u8]) -> Result<Vec<QuicPacket>, ParseError> {
    let mut packets = Vec::new();
    let mut remaining = datagram;
    while remaining.first().is_some_and(|first| first & 0x80 != 0) {
        let mut reader = Reader::new(remaining);
        let first = reader.uint(1)?;
        let version = reader.uint(4)?;
        let destination = reader.vector(1)?.to_vec();
        let source = reader.vector(1)?.to_vec();
        let packet_type = first >> 4 & 0x3;
        if version != QUIC_V1 || packet_type != 0 {
            packets.push(QuicPacket {
                version,
                packet_type,
                destination,
                source,
                token_length: 0,
                packet_number_length: 0,
                plaintext: None,
            });
            return Ok(packets);
        }
        let token_length = reader.varint_vector()?.len();
        let length = usize::try_from(reader.varint()?).unwrap_or(usize::MAX);
        let start = reader.offset;
        let end = start.saturating_add(length);
        let keys = client_initial_keys(&destination);
        let sample_start = start + QUIC_SAMPLE_OFFSET;
        let mask = header_protection_mask(
            &keys.hp,
            py_slice(
                remaining,
                signed(sample_start),
                signed(sample_start + QUIC_SAMPLE),
            ),
        )?;
        let number_length = usize::from((u8::try_from(first).unwrap_or(0) ^ mask[0]) & 0x3) + 1;
        let number: Vec<u8> = py_slice(remaining, signed(start), signed(start + number_length))
            .iter()
            .zip(mask.get(1..).unwrap_or_default())
            .map(|(byte, key)| byte ^ key)
            .collect();
        let number_value = big_endian(&number);
        let mut padded_number = [0_u8; 12];
        padded_number
            .get_mut(4..)
            .unwrap_or_default()
            .copy_from_slice(&number_value.to_be_bytes());
        let mut nonce: Vec<u8> = keys
            .iv
            .iter()
            .zip(padded_number)
            .map(|(byte, key)| byte ^ key)
            .collect();
        let ciphertext = py_slice(
            remaining,
            signed(start + number_length),
            signed(end) - signed(GCM_TAG),
        );
        nonce.extend(2_u32.to_be_bytes());
        packets.push(QuicPacket {
            version,
            packet_type,
            destination,
            source,
            token_length,
            packet_number_length: number_length,
            plaintext: Some(aes128_ctr(&keys.key, &nonce, ciphertext)?),
        });
        remaining = py_slice(remaining, signed(end), signed(remaining.len()));
    }
    Ok(packets)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicFrame {
    pub name: &'static str,
    pub offset: u64,
    pub data: Vec<u8>,
}

impl QuicFrame {
    fn named(name: &'static str) -> Self {
        Self {
            name,
            offset: 0,
            data: Vec::new(),
        }
    }
}

pub fn quic_frames(plaintext: &[u8]) -> Result<Vec<QuicFrame>, ParseError> {
    let mut reader = Reader::new(plaintext);
    let mut frames = Vec::new();
    while reader.remaining() > 0 {
        let kind = reader.varint()?;
        match kind {
            QUIC_PADDING => {}
            QUIC_PING => frames.push(QuicFrame::named("PING")),
            QUIC_CRYPTO => {
                let offset = reader.varint()?;
                frames.push(QuicFrame {
                    name: "CRYPTO",
                    offset,
                    data: reader.varint_vector()?.to_vec(),
                });
            }
            QUIC_ACK | QUIC_ACK_ECN => {
                reader.varint()?;
                reader.varint()?;
                let ranges = reader.varint()?;
                reader.varint()?;
                for _ in 0..ranges.saturating_mul(2) {
                    reader.varint()?;
                }
                if kind == QUIC_ACK_ECN {
                    for _ in 0..3 {
                        reader.varint()?;
                    }
                }
                frames.push(QuicFrame::named("ACK"));
            }
            QUIC_CONNECTION_CLOSE => {
                frames.push(QuicFrame::named("CONNECTION_CLOSE"));
                return Ok(frames);
            }
            _ => {
                return Err(ParseError(format!(
                    "QUIC frame 0x{kind:x} in an Initial packet"
                )));
            }
        }
    }
    Ok(frames)
}

pub fn quic_crypto_stream(chunks: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut sorted = chunks.to_vec();
    sorted.sort();
    let mut assembled: Vec<u8> = Vec::new();
    for (offset, data) in sorted {
        let have = u64::try_from(assembled.len()).unwrap_or(u64::MAX);
        if offset > have {
            break;
        }
        let skip = usize::try_from(have - offset).unwrap_or(usize::MAX);
        assembled.extend(data.get(skip..).unwrap_or_default());
    }
    assembled
}

pub fn initial_destination_lengths_shown() -> String {
    format!(
        "{}..{}",
        INITIAL_DESTINATION_LENGTHS.start,
        INITIAL_DESTINATION_LENGTHS.end - 1
    )
}

pub fn initial_destination_length(destination: &[u8]) -> Value {
    if INITIAL_DESTINATION_LENGTHS.contains(&destination.len()) {
        Value::from(initial_destination_lengths_shown())
    } else {
        Value::from(destination.len())
    }
}

pub fn quic_record(datagrams: &[Vec<u8>]) -> Result<Record, ParseError> {
    let mut chunks: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut packets = Vec::new();
    let mut destination: Option<Vec<u8>> = None;
    let mut message = None;
    for datagram in datagrams {
        for packet in quic_packets(datagram)? {
            let first = destination.get_or_insert_with(|| packet.destination.clone());
            if packet.destination != *first {
                continue;
            }
            let mut frames = BTreeSet::new();
            if let Some(plaintext) = &packet.plaintext {
                for frame in quic_frames(plaintext)? {
                    frames.insert(frame.name);
                    if frame.name == "CRYPTO" {
                        chunks.push((frame.offset, frame.data));
                    }
                }
            }
            packets.push(json!({
                "version": format!("0x{:08x}", packet.version),
                "type": quic_packet_type(packet.packet_type),
                "destination_length": initial_destination_length(&packet.destination),
                "source_length": packet.source.len(),
                "token_length": packet.token_length,
                "frames": frames.into_iter().collect::<Vec<_>>(),
                "datagram_length": datagram.len(),
            }));
        }
        message = handshake_message(&quic_crypto_stream(&chunks));
        if message.is_some() {
            break;
        }
    }
    let tls = match message {
        None => Value::Null,
        Some(message) => tls_record(&parse_client_hello(&message)?, QUIC)?,
    };
    Ok(json!({"packets": packets, "tls": tls}))
}
