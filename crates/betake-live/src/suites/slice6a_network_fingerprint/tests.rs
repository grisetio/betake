use serde_json::{Value, json};

use super::differences;
use super::tls::{GREASE, TCP, parse_client_hello, tls_record};

const CHROME_CIPHERS: [u64; 15] = [
    0x1301, 0x1302, 0x1303, 0xC02B, 0xC02F, 0xC02C, 0xC030, 0xCCA9, 0xCCA8, 0xC013, 0xC014, 0x009C,
    0x009D, 0x002F, 0x0035,
];
const CHROME_SIGNATURE_ALGORITHMS: [u64; 8] = [
    0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601,
];
const GREASE_VALUES: [u64; 3] = [0x0A0A, 0x3A3A, 0xFAFA];

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2).unwrap(), 16).unwrap())
        .collect()
}

fn be(value: u64, size: usize) -> Vec<u8> {
    value.to_be_bytes()[8 - size..].to_vec()
}

fn u16b(value: u64) -> Vec<u8> {
    be(value, 2)
}

fn vector(data: &[u8], size: usize) -> Vec<u8> {
    let mut encoded = be(data.len() as u64, size);
    encoded.extend_from_slice(data);
    encoded
}

fn u16_vector(values: &[u64], size: usize) -> Vec<u8> {
    vector(
        &values
            .iter()
            .flat_map(|value| u16b(*value))
            .collect::<Vec<_>>(),
        size,
    )
}

fn extension(kind: u64, data: &[u8]) -> Vec<u8> {
    let mut encoded = u16b(kind);
    encoded.extend(vector(data, 2));
    encoded
}

fn key_share(groups: &[(u64, usize)], fill: u8) -> Vec<u8> {
    vector(
        &groups
            .iter()
            .flat_map(|(group, size)| {
                let mut entry = u16b(*group);
                entry.extend(vector(&vec![fill; *size], 2));
                entry
            })
            .collect::<Vec<_>>(),
        2,
    )
}

fn alpn(protocols: &[&str]) -> Vec<u8> {
    vector(
        &protocols
            .iter()
            .flat_map(|protocol| vector(protocol.as_bytes(), 1))
            .collect::<Vec<_>>(),
        2,
    )
}

fn ech_grease(aead: u64, config_id: u8, fill: u8) -> Vec<u8> {
    let mut encoded = vec![0];
    encoded.extend(u16b(0x0001));
    encoded.extend(u16b(aead));
    encoded.push(config_id);
    encoded.extend(vector(&[fill; 32], 2));
    encoded.extend(vector(&[fill; 144], 2));
    encoded
}

fn client_hello_with(
    extensions: &[Vec<u8>],
    ciphers: &[u64],
    random: &[u8],
    session_id: &[u8],
) -> Vec<u8> {
    let mut body = u16b(0x0303);
    body.extend_from_slice(random);
    body.extend(vector(session_id, 1));
    body.extend(u16_vector(ciphers, 2));
    body.extend(vector(b"\x00", 1));
    body.extend(vector(&extensions.concat(), 2));
    let mut message = vec![0x01];
    message.extend(be(body.len() as u64, 3));
    message.extend(body);
    message
}

fn client_hello(extensions: &[Vec<u8>]) -> Vec<u8> {
    client_hello_with(extensions, &[0x1301, 0x1303, 0x1302], &[0; 32], &[0; 32])
}

fn tls_records(message: &[u8], size: usize) -> Vec<u8> {
    message
        .chunks(size)
        .flat_map(|chunk| {
            let mut record = b"\x16\x03\x01".to_vec();
            record.extend(vector(chunk, 2));
            record
        })
        .collect()
}

fn chrome_hello(grease: u64, random: &[u8]) -> Vec<u8> {
    let mut ciphers = vec![grease];
    ciphers.extend(CHROME_CIPHERS);
    client_hello_with(
        &[
            extension(grease, b""),
            extension(
                0x0000,
                &vector(&[b"\x00".to_vec(), vector(b"example.com", 2)].concat(), 2),
            ),
            extension(0x0017, b""),
            extension(0xFF01, b"\x00"),
            extension(0x000A, &u16_vector(&[grease, 0x001D, 0x0017, 0x0018], 2)),
            extension(0x000B, &vector(b"\x00", 1)),
            extension(0x0023, b""),
            extension(0x0010, &alpn(&["h2", "http/1.1"])),
            extension(0x0005, b"\x01\x00\x00\x00\x00"),
            extension(0x000D, &u16_vector(&CHROME_SIGNATURE_ALGORITHMS, 2)),
            extension(0x0012, b""),
            extension(0x0033, &key_share(&[(grease, 1), (0x001D, 32)], random[0])),
            extension(0x002D, &vector(b"\x01", 1)),
            extension(0x002B, &u16_vector(&[grease, 0x0304, 0x0303], 1)),
            extension(0x001B, &u16_vector(&[0x0002], 1)),
            extension(0x4469, &unhex("0003026832")),
            extension(0x0015, &[0; 40]),
            extension(grease, b"\x00"),
        ],
        &ciphers,
        random,
        &[0; 32],
    )
}

fn paths(found: &[super::Difference]) -> Vec<&str> {
    found
        .iter()
        .map(|difference| difference.path.as_str())
        .collect()
}

mod tls_client_hello_tests {
    use super::super::tls::{first_handshake_message, ja3, ja4};
    use super::*;

    #[test]
    fn test_ja4_matches_the_published_chrome_example() {
        let hello = parse_client_hello(&chrome_hello(0x0A0A, &[0; 32])).unwrap();

        assert_eq!(
            "t13d1516h2_8daaf6152771_e5627efa2ab1",
            ja4(&hello, TCP).unwrap()
        );
    }

    #[test]
    fn test_ja3_leaves_grease_out() {
        let hello = parse_client_hello(&chrome_hello(0x0A0A, &[0; 32])).unwrap();

        assert_eq!(
            format!(
                "771,{},0-23-65281-10-11-35-16-5-13-18-51-45-43-27-17513-21,29-23-24,0",
                CHROME_CIPHERS.map(|value| value.to_string()).join("-")
            ),
            ja3(&hello).unwrap()
        );
    }

    #[test]
    fn test_grease_values_and_random_bytes_do_not_change_the_record() {
        let records: Vec<Value> = GREASE_VALUES
            .iter()
            .enumerate()
            .map(|(index, grease)| {
                let random = [u8::try_from(index).unwrap(); 32];
                tls_record(
                    &parse_client_hello(&chrome_hello(*grease, &random)).unwrap(),
                    TCP,
                )
                .unwrap()
            })
            .collect();

        for record in &records[1..] {
            assert_eq!(
                Vec::<super::super::Difference>::new(),
                differences(&records[0], record)
            );
        }
        let hello = &records[0]["client_hello"];
        assert_eq!(json!(GREASE), hello["cipher_suites"][0]);
        assert_eq!(json!({"type": GREASE, "length": 0}), hello["extensions"][0]);
    }

    #[test]
    fn test_the_record_keeps_order_and_contents() {
        let record = tls_record(
            &parse_client_hello(&client_hello(&[
                extension(0x000A, &u16_vector(&[0x11EC, 0x001D], 2)),
                extension(0x0033, &key_share(&[(0x11EC, 1216), (0x001D, 32)], 0)),
                extension(0x0010, &alpn(&["h2", "http/1.1"])),
                extension(0x001C, &u16b(16385)),
            ]))
            .unwrap(),
            TCP,
        )
        .unwrap();

        let hello = &record["client_hello"];
        assert_eq!(
            json!(["0x1301", "0x1303", "0x1302"]),
            hello["cipher_suites"]
        );
        assert_eq!(json!(32), hello["session_id_length"]);
        assert_eq!(
            json!([
                {
                    "type": "0x000a",
                    "name": "supported_groups",
                    "data": ["0x11ec", "0x001d"],
                },
                {
                    "type": "0x0033",
                    "name": "key_share",
                    "data": [
                        {"group": "0x11ec", "length": 1216},
                        {"group": "0x001d", "length": 32},
                    ],
                },
                {
                    "type": "0x0010",
                    "name": "application_layer_protocol_negotiation",
                    "data": ["h2", "http/1.1"],
                },
                {"type": "0x001c", "name": "record_size_limit", "data": 16385},
            ]),
            hello["extensions"]
        );
    }

    #[test]
    fn test_a_reordered_extension_is_a_difference() {
        let first = extension(0x0017, b"");
        let second = extension(0xFF01, b"\x00");

        let found = differences(
            &tls_record(
                &parse_client_hello(&client_hello(&[first.clone(), second.clone()])).unwrap(),
                TCP,
            )
            .unwrap(),
            &tls_record(
                &parse_client_hello(&client_hello(&[second, first])).unwrap(),
                TCP,
            )
            .unwrap(),
        );

        assert!(paths(&found).contains(&"client_hello.extensions[0].type"));
    }

    #[test]
    fn test_ech_grease_keeps_its_shape_and_drops_its_random_choices() {
        let records: Vec<Value> = [0x0001, 0x0003]
            .iter()
            .enumerate()
            .map(|(index, aead)| {
                let index = u8::try_from(index).unwrap();
                tls_record(
                    &parse_client_hello(&client_hello(&[extension(
                        0xFE0D,
                        &ech_grease(*aead, index, index),
                    )]))
                    .unwrap(),
                    TCP,
                )
                .unwrap()
            })
            .collect();
        let other = tls_record(
            &parse_client_hello(&client_hello(&[extension(0xFE0D, &ech_grease(2, 0, 0))])).unwrap(),
            TCP,
        )
        .unwrap();

        assert!(differences(&records[0], &records[1]).is_empty());
        assert_eq!(
            json!([[
                "client_hello.extensions[0].data.aead",
                "0x0001|0x0003",
                "0x0002"
            ]]),
            super::super::differences_json(&records[0], &other)
        );
    }

    #[test]
    fn test_a_client_hello_across_records_is_reassembled() {
        let message = chrome_hello(0x0A0A, &[0; 32]);

        assert_eq!(
            None,
            first_handshake_message(&tls_records(&message, 100)[..150]).unwrap()
        );
        assert_eq!(
            Some(message.clone()),
            first_handshake_message(&tls_records(&message, 100)).unwrap()
        );
    }
}

mod hpack_tests {
    use super::super::hpack::{HeaderField, HpackDecoder, Representation, huffman_decode};
    use super::unhex;

    #[test]
    fn test_huffman_decoding_matches_rfc_7541() {
        assert_eq!(
            b"www.example.com".to_vec(),
            huffman_decode(&unhex("f1e3c2e5f23a6ba0ab90f4ff")).unwrap()
        );
    }

    #[test]
    fn test_the_rfc_7541_request_examples_decode_in_sequence() {
        let mut decoder = HpackDecoder::default();
        let blocks = [
            "828684418cf1e3c2e5f23a6ba0ab90f4ff",
            "828684be5886a8eb10649cbf",
            "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf",
        ];

        let decoded: Vec<Vec<(String, String)>> = blocks
            .iter()
            .map(|block| {
                decoder
                    .decode(&unhex(block))
                    .unwrap()
                    .into_iter()
                    .map(|field| (field.name, field.value))
                    .collect()
            })
            .collect();

        let pairs = |listed: &[(&str, &str)]| -> Vec<(String, String)> {
            listed
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect()
        };
        let common = [(":method", "GET"), (":scheme", "http"), (":path", "/")];
        let authority = (":authority", "www.example.com");
        assert_eq!(
            vec![
                pairs(&[common[0], common[1], common[2], authority]),
                pairs(&[
                    common[0],
                    common[1],
                    common[2],
                    authority,
                    ("cache-control", "no-cache")
                ]),
                pairs(&[
                    (":method", "GET"),
                    (":scheme", "https"),
                    (":path", "/index.html"),
                    authority,
                    ("custom-key", "custom-value"),
                ]),
            ],
            decoded
        );
        assert_eq!(164, decoder.table_size());
    }

    #[test]
    fn test_never_indexed_fields_are_marked() {
        assert_eq!(
            vec![HeaderField::new(
                "password",
                "secret",
                Representation::NeverIndexed
            )],
            HpackDecoder::default()
                .decode(&unhex("100870617373776f726406736563726574"))
                .unwrap()
        );
    }
}

fn request_block(path: &str, authority: &str) -> Vec<u8> {
    [
        (":method", "GET".to_owned()),
        (":path", path.to_owned()),
        (":authority", authority.to_owned()),
        (":scheme", "https".to_owned()),
        ("referer", format!("https://{authority}/netfp/page")),
    ]
    .iter()
    .flat_map(|(name, value)| super::hpack::hpack_literal(name, value))
    .collect()
}

mod http2_tests {
    use super::super::http2::{
        CONTINUATION, END_HEADERS, END_STREAM, FrameBuffer, HEADERS, Http2Connection,
        PRIORITY_FLAG, PRIORITY_UPDATE, SETTINGS, WINDOW_UPDATE, frame, http2_record,
        settings_payload,
    };
    use super::super::server::{LOOPBACK, ORIGIN_PLACEHOLDER};
    use super::*;

    #[test]
    fn test_frames_are_split_however_the_bytes_arrive() {
        let mut data = frame(SETTINGS, 0, 0, &settings_payload(&[(1, 65536)]));
        data.extend(frame(WINDOW_UPDATE, 0, 0, &12_517_377_u32.to_be_bytes()));
        let mut buffer = FrameBuffer::default();

        let mut frames = buffer.feed(&data[..5]);
        frames.extend(buffer.feed(&data[5..20]));
        frames.extend(buffer.feed(&data[20..]));

        assert_eq!(
            vec![SETTINGS, WINDOW_UPDATE],
            frames.iter().map(|found| found.kind).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_the_record_separates_the_opening_from_requests() {
        let authority = format!("{LOOPBACK}:4433");
        let block = request_block("/netfp/page", &authority);
        let mut priority = 0_u32.to_be_bytes().to_vec();
        priority.push(41);
        let mut headers = priority;
        headers.extend_from_slice(&block[..10]);
        let mut update = 1_u32.to_be_bytes().to_vec();
        update.extend_from_slice(b"u=1");
        let frames = [
            frame(
                SETTINGS,
                0,
                0,
                &settings_payload(&[(1, 65536), (2, 0), (4, 131_072), (5, 16384)]),
            ),
            frame(WINDOW_UPDATE, 0, 0, &12_517_377_u32.to_be_bytes()),
            frame(HEADERS, END_STREAM | PRIORITY_FLAG, 1, &headers),
            frame(CONTINUATION, END_HEADERS, 1, &block[10..]),
            frame(PRIORITY_UPDATE, 0, 0, &update),
        ]
        .concat();
        let mut connection = Http2Connection::default();
        for received in FrameBuffer::default().feed(&frames) {
            connection.receive(received).unwrap();
        }

        let record = http2_record(
            &connection,
            &[
                (
                    format!("https://{authority}"),
                    ORIGIN_PLACEHOLDER.to_owned(),
                ),
                (authority.clone(), ORIGIN_PLACEHOLDER.to_owned()),
            ],
        )
        .unwrap();

        assert_eq!(
            json!({
                "opening": [
                    {
                        "type": "SETTINGS",
                        "flags": [],
                        "settings": [
                            ["HEADER_TABLE_SIZE", 65536],
                            ["ENABLE_PUSH", 0],
                            ["INITIAL_WINDOW_SIZE", 131_072],
                            ["MAX_FRAME_SIZE", 16384],
                        ],
                    },
                    {
                        "type": "WINDOW_UPDATE",
                        "flags": [],
                        "stream": 0,
                        "increment": 12_517_377,
                    },
                ],
                "requests": {
                    "/netfp/page": {
                        "flags": ["END_STREAM", "PRIORITY"],
                        "priority": {
                            "exclusive": false,
                            "depends_on": 0,
                            "weight": 42,
                        },
                        "headers": [
                            [":method", "GET"],
                            [":path", "/netfp/page"],
                            [":authority", ORIGIN_PLACEHOLDER],
                            [":scheme", "https"],
                            ["referer", format!("{ORIGIN_PLACEHOLDER}/netfp/page")],
                        ],
                        "never_indexed": [],
                    }
                },
                "later": [
                    {
                        "type": "PRIORITY_UPDATE",
                        "flags": [],
                        "stream": "/netfp/page",
                        "priority": "u=1",
                    }
                ],
                "table_size_updates": [],
            }),
            record
        );
    }
}

fn varint(value: u64) -> Vec<u8> {
    if value < 0x40 {
        return vec![u8::try_from(value).unwrap()];
    }
    be(0x4000 | value, 2)
}

fn protected_initial(destination: &[u8], crypto_frames: &[(u64, &[u8])], number: u64) -> Vec<u8> {
    use super::quic::{aes128_ctr, client_initial_keys, header_protection_mask};

    let keys = client_initial_keys(destination);
    let mut plaintext: Vec<u8> = crypto_frames
        .iter()
        .flat_map(|(offset, data)| {
            let mut encoded = vec![0x06];
            encoded.extend(varint(*offset));
            encoded.extend(varint(data.len() as u64));
            encoded.extend_from_slice(data);
            encoded
        })
        .collect();
    plaintext.extend(vec![0; 1200 - destination.len() - plaintext.len()]);
    let number_bytes = be(number, 4);
    let mut padded_number = vec![0_u8; 4];
    padded_number.extend(be(number, 8));
    let mut nonce: Vec<u8> = keys
        .iv
        .iter()
        .zip(padded_number)
        .map(|(left, right)| left ^ right)
        .collect();
    nonce.extend(2_u32.to_be_bytes());
    let mut sealed = aes128_ctr(&keys.key, &nonce, &plaintext).unwrap();
    sealed.extend([0_u8; 16]);
    let mut header = vec![0xc3];
    header.extend(1_u32.to_be_bytes());
    header.extend(vector(destination, 1));
    header.extend(vector(b"\x01\x02\x03", 1));
    header.extend(varint(0));
    header.extend(be(0x4000 | (number_bytes.len() + sealed.len()) as u64, 2));
    let mask = header_protection_mask(&keys.hp, &sealed[..16]).unwrap();
    let mut packet = vec![header[0] ^ mask[0] & 0x0F];
    packet.extend_from_slice(&header[1..]);
    packet.extend(
        number_bytes
            .iter()
            .zip(&mask[1..5])
            .map(|(left, right)| left ^ right),
    );
    packet.extend(sealed);
    packet
}

fn quic_hello(order: &[u64]) -> Vec<u8> {
    let extension_for = |kind: u64| match kind {
        0x0017 => extension(0x0017, b""),
        0xFF01 => extension(0xFF01, b"\x00"),
        0x0010 => extension(0x0010, &alpn(&["h3"])),
        _ => extension(0x002B, &u16_vector(&[0x0304], 1)),
    };
    client_hello_with(
        &order
            .iter()
            .map(|kind| extension_for(*kind))
            .collect::<Vec<_>>(),
        &[0x1301, 0x1303, 0x1302],
        &[0; 32],
        b"",
    )
}

mod quic_initial_tests {
    use super::super::quic::{
        aes128_encrypt_block, aes128_round_keys, client_initial_keys, header_protection_mask,
        quic_record,
    };
    use super::super::tls::{QUIC, VARIES, hex};
    use super::*;

    #[test]
    fn test_aes_matches_fips_197() {
        let key: Vec<u8> = (0..16).collect();
        assert_eq!(
            "69c4e0d86a7b0430d8cdb78070b4c55a",
            hex(&aes128_encrypt_block(
                &aes128_round_keys(&key).unwrap(),
                &unhex("00112233445566778899aabbccddeeff"),
            )
            .unwrap())
        );
    }

    #[test]
    fn test_initial_keys_and_mask_match_rfc_9001() {
        let keys = client_initial_keys(&unhex("8394c8f03e515708"));

        assert_eq!("1f369613dd76d5467730efcbe3b1a22d", hex(&keys.key));
        assert_eq!("fa044b2f42a3fd3b46fb255c", hex(&keys.iv));
        assert_eq!("9f50449e04a0e810283a1e9933adedd2", hex(&keys.hp));
        assert_eq!(
            "437b9aec36",
            hex(
                &header_protection_mask(&keys.hp, &unhex("d1b1c98dd7689fb8ec11d242b123dc9b"))
                    .unwrap()[..5]
            )
        );
    }

    #[test]
    fn test_a_split_client_hello_is_read_from_the_first_flight() {
        let hello = quic_hello(&[0x0017, 0xFF01, 0x0010, 0x002B]);
        let destination: Vec<u8> = (0..8).collect();
        let first = protected_initial(&destination, &[(40, &hello[40..])], 0);
        let second = protected_initial(&destination, &[(0, &hello[..40])], 1);

        let record = quic_record(&[first.clone(), second, first.clone()]).unwrap();

        let packets = record["packets"].as_array().unwrap();
        assert_eq!(2, packets.len());
        assert_eq!(
            json!({
                "version": "0x00000001",
                "type": "Initial",
                "destination_length": "8..20",
                "source_length": 3,
                "token_length": 0,
                "frames": ["CRYPTO"],
                "datagram_length": first.len(),
            }),
            packets[0]
        );
        assert_eq!(
            tls_record(&parse_client_hello(&hello).unwrap(), QUIC).unwrap(),
            record["tls"]
        );
    }

    #[test]
    fn test_permuted_extensions_and_initial_connection_ids_are_normalised() {
        let records: Vec<Value> = [
            (8, [0x0017, 0xFF01, 0x0010, 0x002B]),
            (20, [0x002B, 0x0010, 0xFF01, 0x0017]),
        ]
        .iter()
        .map(|(length, order)| {
            quic_record(&[protected_initial(
                &vec![0; *length],
                &[(0, &quic_hello(order))],
                0,
            )])
            .unwrap()
        })
        .collect();

        assert!(differences(&records[0], &records[1]).is_empty());
        assert_eq!(json!(VARIES), records[0]["tls"]["ja3"]);
    }
}

mod differences_tests {
    use super::super::differences_json;
    use super::*;

    #[test]
    fn test_paths_name_each_difference() {
        assert_eq!(
            json!([
                ["a.b[1]", 2, 3],
                ["a.c", [1], [1, 2]],
                ["d", "x", null],
                ["e", null, "y"],
            ]),
            differences_json(
                &json!({"a": {"b": [1, 2], "c": [1]}, "d": "x"}),
                &json!({"a": {"b": [1, 3], "c": [1, 2]}, "e": "y"}),
            )
        );
    }
}

fn http2_request(server_port: u16, path: &str) -> Vec<u8> {
    use super::http2::{
        END_HEADERS, END_STREAM, H2_PREFACE, HEADERS, SETTINGS, frame, settings_payload,
    };
    use super::server::LOOPBACK;

    [
        H2_PREFACE.to_vec(),
        frame(SETTINGS, 0, 0, &settings_payload(&[(4, 131_072)])),
        frame(
            HEADERS,
            END_STREAM | END_HEADERS,
            1,
            &request_block(path, &format!("{LOOPBACK}:{server_port}")),
        ),
    ]
    .concat()
}

mod fingerprint_server_tests {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpStream};
    use std::path::Path;
    use std::sync::Arc;

    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, ServerName};
    use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

    use super::super::server::{
        DONE, LOOPBACK, ORIGIN_PLACEHOLDER, OVERRIDE_FILE, colon_fingerprint, fingerprint_server,
        override_line,
    };
    use super::*;
    use crate::broker::HANG_GUARD;
    use crate::tempdir::TempDir;

    fn client(
        cafile: &Path,
        protocols: &[&str],
        port: u16,
    ) -> StreamOwned<ClientConnection, TcpStream> {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_file(cafile).unwrap())
            .unwrap();
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
        config.alpn_protocols = protocols
            .iter()
            .map(|protocol| protocol.as_bytes().to_vec())
            .collect();
        let connection = ClientConnection::new(
            Arc::new(config),
            ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into()),
        )
        .unwrap();
        StreamOwned::new(connection, TcpStream::connect((LOOPBACK, port)).unwrap())
    }

    #[test]
    fn test_a_page_request_is_captured_from_its_client_hello_on() {
        let server = fingerprint_server().unwrap();
        let presented = {
            let mut tls = client(&server.certificate.certificate, &["h2"], server.port);
            tls.write_all(&http2_request(server.port, DONE)).unwrap();
            let presented = tls.conn.peer_certificates().unwrap()[0].to_vec();
            server.wait_for(DONE, HANG_GUARD).unwrap();
            presented
        };
        let record = server.capture().unwrap();
        let sha256 = server.certificate.sha256.clone();
        drop(server);

        assert_eq!(colon_fingerprint(&presented), sha256);
        assert_eq!(json!([DONE]), record["served"]);
        let connections = record["connections"].as_array().unwrap();
        assert_eq!(1, connections.len());
        let connection = &connections[0];
        assert_eq!(json!("h2"), connection["alpn"]);
        let extensions = connection["tls"]["client_hello"]["extensions"]
            .as_array()
            .unwrap();
        assert!(
            extensions
                .iter()
                .filter(|entry| entry["type"] == "0x0010")
                .any(|entry| entry["data"] == json!(["h2"]))
        );
        let request = &connection["http2"]["requests"][DONE];
        assert!(
            request["headers"]
                .as_array()
                .unwrap()
                .contains(&json!([":authority", ORIGIN_PLACEHOLDER]))
        );
    }

    #[test]
    fn test_connections_that_request_no_fixture_path_are_left_out() {
        let server = fingerprint_server().unwrap();
        {
            let mut tls = client(&server.certificate.certificate, &["http/1.1"], server.port);
            tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut received = vec![0; 4096];
            let read = tls.read(&mut received).unwrap();
            assert!(String::from_utf8_lossy(&received[..read]).contains("404 Not Found"));
        }
        let record = server.capture().unwrap();
        drop(server);

        assert_eq!(
            json!({"connections": [], "served": [], "quic": null}),
            record
        );
    }

    #[test]
    fn test_the_profile_trusts_only_the_servers_port() {
        let server = fingerprint_server().unwrap();
        let profile = TempDir::new("tmp", None).unwrap();
        server.trust_in(profile.path()).unwrap();

        assert_eq!(
            override_line(server.port, &server.certificate.sha256),
            std::fs::read_to_string(profile.path().join(OVERRIDE_FILE)).unwrap()
        );
        drop(profile);
        drop(server);
        assert_eq!(
            format!("{LOOPBACK}:4433:\tOID.2.16.840.1.101.3.4.2.1\tAB:CD\t\n"),
            override_line(4433, "AB:CD")
        );
    }
}
