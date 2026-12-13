#[cfg(test)]
mod v1 {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    use betake_protocol::{
        Accepted, Admission, ClockCommand, ClockReading, CommandHello, ConnectionRole, ErrorCode,
        ErrorReply, Failure, Hello, Integer, JsonString, MAX_FRAME_BYTES, MAX_REQUEST_ID_BYTES,
        Major, Message, Minor, NonEmptyText, Object, Outcome, ProtocolRange, ProtocolVersion,
        Refusal, Reply, ReplyError, Request, RequestError, RequestId, SkillHash, StableErrorCode,
        StableWarningCode, TerminalResult, Value, WarningCode, Welcome, accepted_reply, admit,
        decode_frame, decode_payload, encode_frame, ensure_operation_available, negotiate,
        result_reply, welcome_reply,
    };

    const KINDS: [&str; 12] = [
        "handshake",
        "malformed-frame",
        "negotiation",
        "operation",
        "error-code",
        "warning-code",
        "request-lifecycle",
        "request-rejection",
        "message-rejection",
        "role-refusal",
        "clock-exchange",
        "reserialization",
    ];

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/protocol/v1")
    }

    fn load(path: &Path) -> Object {
        decode_payload(&std::fs::read(path).unwrap())
            .unwrap_or_else(|error| panic!("{path:?}: {error}"))
    }

    fn manifest() -> Object {
        load(&root().join("manifest.json"))
    }

    fn files_on_disk(directory: &Path, found: &mut BTreeSet<PathBuf>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_on_disk(&path, found);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                found.insert(path);
            }
        }
    }

    fn field<'a>(object: &'a Object, key: &str) -> &'a Value {
        object.get(key).unwrap_or_else(|| panic!("missing {key}"))
    }

    fn text(value: &Value) -> String {
        let Value::String(text) = value else {
            panic!("{value:?} is not a string")
        };
        text.to_utf8().unwrap()
    }

    fn json(value: &Value) -> &JsonString {
        let Value::String(text) = value else {
            panic!("{value:?} is not a string")
        };
        text
    }

    fn object(value: &Value) -> &Object {
        let Value::Object(object) = value else {
            panic!("{value:?} is not an object")
        };
        object
    }

    fn items(value: &Value) -> &[Value] {
        let Value::Array(items) = value else {
            panic!("{value:?} is not an array")
        };
        items
    }

    fn integer(value: &Value) -> &Integer {
        let Value::Integer(integer) = value else {
            panic!("{value:?} is not an integer")
        };
        integer
    }

    fn bytes(value: &Value) -> Vec<u8> {
        text(value)
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn fixtures(kind: &str) -> Vec<(String, Object)> {
        let found: Vec<(String, Object)> = items(field(&manifest(), "fixtures"))
            .iter()
            .map(|relative| {
                let relative = text(relative);
                let fixture = load(&root().join(&relative));
                (relative, fixture)
            })
            .filter(|(_, fixture)| text(field(fixture, "kind")) == kind)
            .collect();
        assert!(!found.is_empty(), "no {kind} fixtures");
        found
    }

    fn frame_message(frame: &[u8], fixture: &Object, name: &str) -> Object {
        let message = decode_frame(frame).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(object(field(fixture, "message")), &message, "{name}");
        message
    }

    fn range(value: &Value) -> ProtocolRange {
        let value = object(value);
        ProtocolRange {
            major: Major::parse(integer(field(value, "major"))).unwrap(),
            minors: items(field(value, "minors"))
                .iter()
                .map(|minor| Minor::parse(integer(minor)).unwrap())
                .collect(),
        }
    }

    fn wire(reply: &ErrorReply) -> (String, String) {
        (
            reply.code.text().to_utf8().unwrap(),
            reply.detail.to_utf8().unwrap(),
        )
    }

    #[test]
    fn the_manifest_indexes_every_fixture_and_names_known_kinds() {
        let manifest = manifest();
        let indexed: BTreeSet<PathBuf> = items(field(&manifest, "fixtures"))
            .iter()
            .map(|relative| root().join(text(relative)))
            .collect();
        let mut on_disk = BTreeSet::new();
        files_on_disk(&root(), &mut on_disk);
        on_disk.remove(&root().join("manifest.json"));
        assert_eq!(on_disk, indexed);
        for path in indexed {
            let kind = text(field(&load(&path), "kind"));
            assert!(KINDS.contains(&kind.as_str()), "{path:?} has kind {kind}");
        }
    }

    #[test]
    fn the_manifest_matches_the_crate() {
        let manifest = manifest();
        let supported = ProtocolRange::supported();
        assert_eq!(
            supported.major,
            Major::parse(integer(field(&manifest, "major"))).unwrap()
        );
        assert_eq!(
            supported.minors,
            range(&{
                let mut protocol = Object::new();
                protocol.insert("major", field(&manifest, "major").clone());
                protocol.insert("minors", field(&manifest, "minors").clone());
                Value::Object(protocol)
            })
            .minors
        );
        assert_eq!(
            Some(MAX_FRAME_BYTES.to_string().as_str()),
            Some(integer(field(&manifest, "frame_limit_bytes")).as_str())
        );
        assert_eq!(
            MAX_REQUEST_ID_BYTES.to_string(),
            integer(field(&manifest, "request_id_limit_bytes")).as_str()
        );
        let errors: BTreeSet<String> = items(field(&manifest, "stable_error_codes"))
            .iter()
            .map(text)
            .collect();
        let crate_errors: BTreeSet<String> = StableErrorCode::ALL
            .iter()
            .map(|code| code.to_string())
            .collect();
        assert_eq!(crate_errors, errors);
        let warnings: BTreeSet<String> = items(field(&manifest, "stable_warning_codes"))
            .iter()
            .map(text)
            .collect();
        let crate_warnings: BTreeSet<String> = StableWarningCode::ALL
            .iter()
            .map(|code| code.to_string())
            .collect();
        assert_eq!(crate_warnings, warnings);
    }

    #[test]
    fn handshake_fixtures_parse_and_encode_to_the_same_bytes() {
        for (name, fixture) in fixtures("handshake") {
            let frame = bytes(field(&fixture, "bytes_hex"));
            let message = frame_message(&frame, &fixture, &name);
            let encoded = if text(field(&message, "type")) == "hello" {
                Hello::parse(&message)
                    .unwrap_or_else(|error| panic!("{name}: {error}"))
                    .encode()
            } else {
                let Ok(Reply::Message(welcome)) = welcome_reply(&message) else {
                    panic!("{name}: the client refuses this welcome")
                };
                welcome.encode()
            };
            assert_eq!(frame, encoded.unwrap(), "{name}");
        }
    }

    #[test]
    fn the_cli_hello_matches_the_fixture_with_usage() {
        let fixture = load(&root().join("v1.0/handshake/command-hello-with-usage.json"));
        let hello = CommandHello {
            session: Some(JsonString::from("synthetic-session-not-secret")),
            vault_session: None,
            skill_hash: SkillHash::new("0123456789abcdef").unwrap(),
            stderr_discarded: Some(false),
        };
        assert_eq!(bytes(field(&fixture, "bytes_hex")), hello.encode().unwrap());
        let parsed = Hello::parse(&hello.to_object()).unwrap();
        assert_eq!(ConnectionRole::Command, parsed.role);
        assert_eq!(Some(JsonString::from(CommandHello::CLIENT)), parsed.client);
    }

    #[test]
    fn malformed_frames_are_refused_with_the_recorded_violation() {
        for (name, fixture) in fixtures("malformed-frame") {
            let violation = decode_frame(&bytes(field(&fixture, "bytes_hex"))).unwrap_err();
            let reason = text(field(&fixture, "violation"));
            assert_eq!(reason, violation.reason(), "{name}");
            let reply = Refusal::from(violation.clone()).to_reply();
            let (code, detail) = wire(&reply);
            assert_eq!("protocol_violation", code, "{name}");
            assert!(
                detail.starts_with(&format!("{reason}: ")),
                "{name}: {detail}"
            );
            let echoed = ErrorReply::parse(&decode_frame(&reply.encode().unwrap()).unwrap());
            assert_eq!(Some(Ok(reply)), echoed, "{name}");
            assert_eq!(
                format!("broker sent an invalid protocol message: {detail}"),
                ReplyError::from(violation).to_string(),
                "{name}"
            );
        }
    }

    #[test]
    fn negotiation_selects_or_refuses_as_recorded() {
        for (name, fixture) in fixtures("negotiation") {
            let outcome = negotiate(
                &range(field(&fixture, "client")),
                &range(field(&fixture, "broker")),
            );
            let expected = object(field(&fixture, "expected"));
            match (expected.get("version"), outcome) {
                (Some(version), Ok(selected)) => {
                    let version = object(version);
                    assert_eq!(
                        ProtocolVersion {
                            major: Major::parse(integer(field(version, "major"))).unwrap(),
                            minor: Minor::parse(integer(field(version, "minor"))).unwrap(),
                        },
                        selected,
                        "{name}"
                    );
                }
                (None, Err(error)) => {
                    let (code, detail) = wire(&Refusal::from(error).to_reply());
                    assert_eq!(text(field(expected, "error")), code, "{name}");
                    assert_eq!(text(field(expected, "detail")), detail, "{name}");
                }
                (expected, outcome) => panic!("{name}: expected {expected:?}, got {outcome:?}"),
            }
        }
    }

    #[test]
    fn operations_are_available_only_from_their_minor() {
        let shipped: Vec<String> = fixtures("operation")
            .iter()
            .filter(|(_, fixture)| text(field(fixture, "expected")) == "available")
            .map(|(_, fixture)| text(field(fixture, "operation")))
            .collect();
        for (name, fixture) in fixtures("operation") {
            let introduced: BTreeMap<String, Minor> = match fixture.get("introduced") {
                Some(table) => object(table)
                    .iter()
                    .map(|(operation, minor)| {
                        (
                            operation.to_utf8().unwrap(),
                            Minor::parse(integer(minor)).unwrap(),
                        )
                    })
                    .collect(),
                None => shipped
                    .iter()
                    .map(|operation| (operation.clone(), Minor::new(0)))
                    .collect(),
            };
            let negotiated = Minor::parse(integer(field(&fixture, "negotiated_minor"))).unwrap();
            let outcome = ensure_operation_available(
                json(field(&fixture, "operation")),
                &negotiated,
                |operation| introduced.get(&operation.to_utf8().unwrap()).cloned(),
            );
            match (text(field(&fixture, "expected")).as_str(), outcome) {
                ("available", Ok(())) => {}
                (expected, Err(error)) => {
                    assert_eq!(expected, error.code().to_string(), "{name}");
                    assert_eq!(text(field(&fixture, "detail")), error.to_string(), "{name}");
                }
                (expected, Ok(())) => panic!("{name}: expected {expected}"),
            }
        }
    }

    #[test]
    fn error_code_fixtures_cover_every_stable_code() {
        let mut seen = BTreeSet::new();
        for (name, fixture) in fixtures("error-code") {
            let frame = bytes(field(&fixture, "bytes_hex"));
            let message = decode_frame(&frame).unwrap();
            let Some(Reply::Error(reply)) = welcome_reply(&message).ok() else {
                panic!("{name}: not an error reply")
            };
            let code = StableErrorCode::from_wire(&text(field(&fixture, "code"))).unwrap();
            assert_eq!(ErrorCode::Stable(code), reply.code, "{name}");
            assert_eq!(
                text(field(&fixture, "detail")),
                reply.detail.to_utf8().unwrap(),
                "{name}"
            );
            assert_eq!(frame, reply.encode().unwrap(), "{name}");
            let failure = Failure {
                code: code.into(),
                detail: NonEmptyText::new(reply.detail.clone()).unwrap(),
            };
            assert_eq!(frame, ErrorReply::new(&failure).encode().unwrap(), "{name}");
            seen.insert(code);
        }
        assert_eq!(
            StableErrorCode::ALL
                .iter()
                .copied()
                .collect::<BTreeSet<_>>(),
            seen
        );
    }

    #[test]
    fn warning_code_fixtures_cover_every_stable_warning() {
        let mut seen = BTreeSet::new();
        for (name, fixture) in fixtures("warning-code") {
            let frame = bytes(field(&fixture, "bytes_hex"));
            let message = frame_message(&frame, &fixture, &name);
            let sent = RequestId::new(json(field(&message, "request_id"))).unwrap();
            let Ok(Reply::Message(result)) = result_reply(&message, &sent) else {
                panic!("{name}: the client refuses this result")
            };
            let code = StableWarningCode::from_wire(&text(field(&fixture, "code"))).unwrap();
            let codes: Vec<&WarningCode> = result
                .warnings
                .iter()
                .map(|warning| &warning.code)
                .collect();
            assert_eq!(vec![&WarningCode::Stable(code)], codes, "{name}");
            assert_eq!(frame, result.encode().unwrap(), "{name}");
            seen.insert(code);
        }
        assert_eq!(
            StableWarningCode::ALL
                .iter()
                .copied()
                .collect::<BTreeSet<_>>(),
            seen
        );
    }

    fn lifecycle_bytes(message: &Object, name: &str) -> Vec<u8> {
        let id = RequestId::new(json(field(message, "request_id"))).unwrap();
        let encoded = match text(field(message, "type")).as_str() {
            "request" => Request::parse(message).map(|request| request.encode()),
            "accepted" => match accepted_reply(message, &id) {
                Ok(Reply::Message(accepted)) => Ok(accepted.encode()),
                other => panic!("{name}: {other:?}"),
            },
            "result" => match result_reply(message, &id) {
                Ok(Reply::Message(result)) => Ok(result.encode()),
                other => panic!("{name}: {other:?}"),
            },
            other => panic!("{name}: unexpected type {other}"),
        };
        encoded
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .unwrap()
    }

    #[test]
    fn request_lifecycle_fixtures_parse_and_encode_to_the_same_bytes() {
        let mut seen = BTreeSet::new();
        for (name, fixture) in fixtures("request-lifecycle") {
            let frame = bytes(field(&fixture, "bytes_hex"));
            let message = frame_message(&frame, &fixture, &name);
            seen.insert(text(field(&message, "type")));
            assert_eq!(frame, lifecycle_bytes(&message, &name), "{name}");
        }
        let expected: BTreeSet<String> = ["accepted", "request", "result"].map(String::from).into();
        assert_eq!(expected, seen);
    }

    #[test]
    fn request_rejections_are_valid_requests_answered_by_a_protocol_violation() {
        for (name, fixture) in fixtures("request-rejection") {
            let request = object(field(&fixture, "request"));
            let request_frame = bytes(field(request, "bytes_hex"));
            let message = frame_message(&request_frame, request, &name);
            assert_eq!(request_frame, lifecycle_bytes(&message, &name), "{name}");

            let response = object(field(&fixture, "response"));
            let response_frame = bytes(field(response, "bytes_hex"));
            let reply = ErrorReply::parse(&frame_message(&response_frame, response, &name))
                .unwrap()
                .unwrap();
            assert_eq!(response_frame, reply.encode().unwrap(), "{name}");
            let detail = reply.detail.to_utf8().unwrap();
            let argument_error = detail.strip_prefix("invalid_request: ").unwrap();
            let refusal = Refusal::from(RequestError::Arguments(JsonString::from(argument_error)));
            assert_eq!(
                response_frame,
                refusal.to_reply().encode().unwrap(),
                "{name}"
            );
        }
    }

    fn refusal(parser: &str, message: &Object) -> Result<(), (Refusal, Option<ReplyError>)> {
        let sent =
            RequestId::new(&JsonString::from("9de9ddf5-e377-4469-be29-47e9b3b01cd1")).unwrap();
        match parser {
            "hello" => Hello::parse(message)
                .map(drop)
                .map_err(|error| (error.into(), None)),
            "welcome" => match welcome_reply(message) {
                Err(ReplyError::Invalid(invalid)) => {
                    Err((invalid.clone().into(), Some(ReplyError::Invalid(invalid))))
                }
                other => other.map(drop).map_err(|error| panic!("{error}")),
            },
            "request" => Request::parse(message)
                .map(drop)
                .map_err(|error| (error.into(), None)),
            "accepted" => match accepted_reply(message, &sent) {
                Err(ReplyError::Invalid(invalid)) => {
                    Err((invalid.clone().into(), Some(ReplyError::Invalid(invalid))))
                }
                other => other.map(drop).map_err(|error| panic!("{error}")),
            },
            "result" => match result_reply(message, &sent) {
                Err(ReplyError::Invalid(invalid)) => {
                    Err((invalid.clone().into(), Some(ReplyError::Invalid(invalid))))
                }
                other => other.map(drop).map_err(|error| panic!("{error}")),
            },
            "clock-request" => Request::parse(message)
                .map_err(Refusal::from)
                .and_then(|request| ClockCommand::parse(&request).map_err(Refusal::from))
                .map(drop)
                .map_err(|refusal| (refusal, None)),
            "clock-reading" => ClockReading::parse(message)
                .map(drop)
                .map_err(|error| (error.into(), None)),
            other => panic!("unknown parser {other}"),
        }
    }

    #[test]
    fn message_rejections_refuse_with_the_recorded_error() {
        let mut parsers = BTreeSet::new();
        for (name, fixture) in fixtures("message-rejection") {
            let parser = text(field(&fixture, "parser"));
            parsers.insert(parser.clone());
            for case in items(field(&fixture, "cases")) {
                let case = object(case);
                let label = format!("{name} {}", text(field(case, "name")));
                let error = object(field(case, "error"));
                let expected = (text(field(error, "code")), text(field(error, "detail")));
                let Err((refusal, client)) = refusal(&parser, object(field(case, "message")))
                else {
                    panic!("{label}: accepted")
                };
                assert_eq!(expected, wire(&refusal.to_reply()), "{label}");
                if let Some(client) = client {
                    assert_eq!(
                        format!("broker sent an invalid protocol message: {}", expected.1),
                        client.to_string(),
                        "{label}"
                    );
                }
            }
        }
        let expected: BTreeSet<String> = [
            "accepted",
            "clock-reading",
            "clock-request",
            "hello",
            "request",
            "result",
            "welcome",
        ]
        .map(String::from)
        .into();
        assert_eq!(expected, parsers);
    }

    fn reserialized(parser: &str, message: &Object, name: &str) -> Vec<u8> {
        let request_id = || RequestId::new(json(field(message, "request_id"))).unwrap();
        let encoded = match parser {
            "request" => Request::parse(message).unwrap().encode(),
            "accepted" => match accepted_reply(message, &request_id()) {
                Ok(Reply::Message(accepted)) => accepted.encode(),
                other => panic!("{name}: {other:?}"),
            },
            "result" => match result_reply(message, &request_id()) {
                Ok(Reply::Message(result)) => result.encode(),
                other => panic!("{name}: {other:?}"),
            },
            "clock-request" => {
                let request = Request::parse(message).unwrap();
                ClockCommand::parse(&request)
                    .unwrap()
                    .to_request(request.request_id)
                    .encode()
            }
            "clock-result" => {
                let Ok(Reply::Message(result)) = result_reply(message, &request_id()) else {
                    panic!("{name}: the client refuses this result")
                };
                let Outcome::Succeeded(fields) = &result.outcome else {
                    panic!("{name}: the clock answered with a failure")
                };
                let reading = ClockReading::parse(fields).unwrap();
                TerminalResult::new(result.request_id, Outcome::Succeeded(reading.to_result()))
                    .encode()
            }
            other => panic!("{name}: unknown parser {other}"),
        };
        encoded.unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    #[test]
    fn parsed_messages_serialize_to_the_bytes_python_writes() {
        let mut parsers = BTreeSet::new();
        for (name, fixture) in fixtures("reserialization") {
            for case in items(field(&fixture, "cases")) {
                let case = object(case);
                let label = format!("{name} {}", text(field(case, "name")));
                let parser = text(field(case, "parser"));
                let bytes_hex = bytes(field(case, "bytes_hex"));
                assert_eq!(
                    bytes_hex,
                    reserialized(&parser, object(field(case, "message")), &label),
                    "{label}"
                );
                parsers.insert(parser);
            }
        }
        let expected: BTreeSet<String> = [
            "accepted",
            "clock-request",
            "clock-result",
            "request",
            "result",
        ]
        .map(String::from)
        .into();
        assert_eq!(expected, parsers);
    }

    #[test]
    fn the_clock_role_is_refused_unless_the_broker_controls_the_clock() {
        let refusals = fixtures("role-refusal");
        assert_eq!(1, refusals.len());
        for (name, fixture) in refusals {
            let hello = Hello::parse(object(field(&fixture, "message"))).unwrap();
            assert_eq!(ConnectionRole::Clock, hello.role, "{name}");
            assert_eq!(Ok(Admission::Clock), admit(hello.role, true), "{name}");
            let Value::Bool(controllable_clock) = field(&fixture, "controllable_clock") else {
                panic!("{name}: controllable_clock must be a boolean")
            };
            let refusal = Refusal::from(admit(hello.role, *controllable_clock).unwrap_err());
            let error = object(field(&fixture, "error"));
            assert_eq!(
                (text(field(error, "code")), text(field(error, "detail"))),
                wire(&refusal.to_reply()),
                "{name}"
            );
        }
    }

    #[test]
    fn clock_exchanges_type_the_command_and_the_reading() {
        let mut seen = BTreeSet::new();
        for (name, fixture) in fixtures("clock-exchange") {
            for case in items(field(&fixture, "cases")) {
                let case = object(case);
                let label = format!("{name} {}", text(field(case, "name")));
                let message = object(field(case, "request"));
                let request = Request::parse(message).unwrap();
                let command = ClockCommand::parse(&request).unwrap();
                seen.insert(command.operation());
                assert_eq!(
                    encode_frame(message).unwrap(),
                    command
                        .to_request(request.request_id.clone())
                        .encode()
                        .unwrap(),
                    "{label}"
                );

                let message = object(field(case, "result"));
                let Ok(Reply::Message(result)) = result_reply(message, &request.request_id) else {
                    panic!("{label}: the client refuses this result")
                };
                let Outcome::Succeeded(fields) = &result.outcome else {
                    panic!("{label}: the clock answered with a failure")
                };
                let reading = ClockReading::parse(fields).unwrap();
                let answer = TerminalResult::new(
                    request.request_id.clone(),
                    Outcome::Succeeded(reading.to_result()),
                );
                assert_eq!(
                    encode_frame(message).unwrap(),
                    answer.encode().unwrap(),
                    "{label}"
                );
            }
        }
        assert_eq!(
            betake_protocol::ClockOperation::ALL
                .iter()
                .copied()
                .collect::<BTreeSet<_>>(),
            seen
        );
    }

    #[test]
    fn the_client_refuses_another_request_and_malformed_errors() {
        let sent = RequestId::new(&JsonString::from("sent")).unwrap();
        let other = RequestId::new(&JsonString::from("other")).unwrap();
        let accepted = Accepted::new(other.clone()).to_object();
        assert_eq!(
            Err(ReplyError::AcceptedAnotherRequest),
            accepted_reply(&accepted, &sent)
        );
        let result = TerminalResult::new(other, Outcome::Succeeded(Object::new())).to_object();
        assert_eq!(
            Err(ReplyError::ReturnedAnotherRequest),
            result_reply(&result, &sent)
        );
        let mut malformed = Object::new();
        malformed.insert("type", Value::String(JsonString::from("error")));
        malformed.insert("error", Value::Object(Object::new()));
        assert_eq!(Err(ReplyError::MalformedError), welcome_reply(&malformed));
        assert_eq!(
            "broker sent a malformed error",
            ReplyError::MalformedError.to_string()
        );

        let mut lenient = Object::new();
        lenient.insert("code", Value::String(JsonString::from("")));
        lenient.insert("detail", Value::String(JsonString::from("")));
        malformed.insert("error", Value::Object(lenient));
        assert!(matches!(
            accepted_reply(&malformed, &sent),
            Ok(Reply::Error(_))
        ));
    }

    #[test]
    fn the_broker_welcomes_with_the_negotiated_version() {
        let hello = Hello::parse(
            &decode_frame(&bytes(field(
                &load(&root().join("v1.0/handshake/command-hello.json")),
                "bytes_hex",
            )))
            .unwrap(),
        )
        .unwrap();
        let version = negotiate(&hello.protocol, &ProtocolRange::supported()).unwrap();
        let id = |text: &str| NonEmptyText::new(text).unwrap();
        let welcome = Welcome::new(
            version,
            id("broker-instance-1"),
            id("session-research"),
            id("session-research"),
        );
        let fixture = load(&root().join("v1.0/handshake/welcome.json"));
        assert_eq!(
            bytes(field(&fixture, "bytes_hex")),
            welcome.encode().unwrap()
        );
        assert_eq!(
            "invalid_handshake: this broker path requires a command connection",
            Refusal::from(betake_protocol::HandshakeError::NotCommandConnection).to_string()
        );
    }
}
