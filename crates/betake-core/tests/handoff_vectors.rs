#[cfg(test)]
mod vectors {
    use std::collections::VecDeque;
    use std::path::PathBuf;

    use betake_core::handoff::adapter::{
        FocusedField, ForwardedInput, LoginRole, Point, PointerButton, Rect, WindowRoom, WindowSize,
    };
    use betake_core::handoff::merge::{
        FAST_POINTER_GAP_MS, MAX_PATH_SPAN_MS, Pressed, Step, answers_press, moves_focus, next_step,
    };
    use betake_core::handoff::message::{
        Field, MAX_CLICKS, MAX_FILL_CHARS, MAX_KEY_STROKES, MAX_PASTE_CHARS, MAX_PATH_POINTS,
        MAX_TEXT_CHARS, NAMED_KEYS, POINTER_COORDINATE_LIMIT, PasteMiss, Refusal, ViewerInput,
        ViewerMessage, field_message, paste_miss_message,
    };
    use betake_core::handoff::window::{
        MAX_VIEWER_SIDE, MIN_VIEWER_SIDE, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, ViewerArea,
        WINDOW_STEP, window_size,
    };
    use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value, decode_payload};

    fn vectors(file: &str) -> Object {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/core/handoff")
            .join(file);
        decode_payload(&std::fs::read(path).unwrap()).unwrap()
    }

    fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
        let Value::Object(object) = value else {
            panic!("{value:?} has no {key}");
        };
        object.get(key).unwrap_or(&Value::Null)
    }

    fn entries<'a>(object: &'a Object, key: &str) -> &'a [Value] {
        let Some(Value::Array(items)) = object.get(key) else {
            panic!("{key} is not a list");
        };
        assert!(!items.is_empty(), "{key} is empty");
        items
    }

    fn list(value: &Value) -> &[Value] {
        let Value::Array(items) = value else {
            panic!("{value:?} is not a list");
        };
        items
    }

    fn text(value: &Value) -> String {
        let Value::String(text) = value else {
            panic!("{value:?} is not a string");
        };
        text.to_string()
    }

    fn number(value: &Value) -> f64 {
        if let Value::Float(float) = value {
            return float.get();
        }
        let Value::Integer(integer) = value else {
            panic!("{value:?} is not a number");
        };
        integer.as_str().parse().unwrap()
    }

    fn integer(value: &Value) -> i64 {
        let Value::Integer(integer) = value else {
            panic!("{value:?} is not an integer");
        };
        integer.as_i64().unwrap()
    }

    fn object(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
        let mut object = Object::new();
        for (key, value) in pairs {
            object.insert(key, value);
        }
        Value::Object(object)
    }

    fn string(text: &str) -> Value {
        Value::String(JsonString::from(text))
    }

    fn float(value: f64) -> Value {
        Value::Float(FiniteF64::new(value).unwrap())
    }

    fn int(value: i64) -> Value {
        Value::Integer(Integer::from(value))
    }

    fn optional(text: Option<&JsonString>) -> Value {
        text.map_or(Value::Null, |text| Value::String(text.clone()))
    }

    fn point(point: Point) -> Value {
        object([("x", float(point.x)), ("y", float(point.y))])
    }

    fn same(expected: &Value, actual: &Value) -> bool {
        match (expected, actual) {
            (Value::Float(expected), Value::Float(actual)) => {
                expected.get().to_bits() == actual.get().to_bits()
            }
            (Value::Array(expected), Value::Array(actual)) => {
                expected.len() == actual.len()
                    && expected
                        .iter()
                        .zip(actual)
                        .all(|(expected, actual)| same(expected, actual))
            }
            (Value::Object(expected), Value::Object(actual)) => {
                expected.len() == actual.len()
                    && expected.iter().all(|(key, expected)| {
                        actual
                            .iter()
                            .find(|(name, _)| *name == key)
                            .is_some_and(|(_, actual)| same(expected, actual))
                    })
            }
            (expected, actual) => expected == actual,
        }
    }

    fn forwarded(input: &ForwardedInput) -> Value {
        let fields: Vec<(&'static str, Value)> = match input {
            ForwardedInput::PointerMove { point: at }
            | ForwardedInput::PointerAim { point: at } => {
                vec![("point", point(*at))]
            }
            ForwardedInput::PointerPath { points } => vec![(
                "points",
                Value::Array(
                    points
                        .iter()
                        .map(|sample| {
                            object([
                                ("point", point(sample.point)),
                                ("at_ms", float(sample.at_ms)),
                            ])
                        })
                        .collect(),
                ),
            )],
            ForwardedInput::PointerPress {
                point: at,
                button,
                pressed,
                clicks,
            } => vec![
                ("point", point(*at)),
                ("button", string(button.as_str())),
                ("pressed", Value::Bool(*pressed)),
                ("clicks", int(*clicks)),
            ],
            ForwardedInput::PointerTap {
                point: at,
                button,
                clicks,
            } => vec![
                ("point", point(*at)),
                ("button", string(button.as_str())),
                ("clicks", int(*clicks)),
            ],
            ForwardedInput::WheelTurn { point: at, delta } => {
                vec![("point", point(*at)), ("delta", point(*delta))]
            }
            ForwardedInput::PanGesture {
                point: at,
                phase,
                delta,
            } => vec![
                ("point", point(*at)),
                ("phase", string(phase.as_str())),
                ("delta", point(*delta)),
            ],
            ForwardedInput::KeyPress { key, pressed } => {
                vec![("key", string(key)), ("pressed", Value::Bool(*pressed))]
            }
            ForwardedInput::KeyStroke { key, count } => {
                vec![("key", string(key)), ("count", int(*count))]
            }
            ForwardedInput::TextEntry { text } => vec![("text", Value::String(text.clone()))],
            ForwardedInput::PastedText { text, chord } => {
                vec![("text", string(text)), ("chord", Value::Bool(*chord))]
            }
            ForwardedInput::FilledLogin {
                username,
                password,
                code,
            } => vec![
                ("username", optional(username.as_ref())),
                ("password", optional(password.as_ref())),
                ("code", optional(code.as_ref())),
            ],
        };
        object(std::iter::once(("kind", string(input.kind()))).chain(fields))
    }

    fn step(step: &Step) -> Value {
        match step {
            Step::Forward(input) => object([("forward", forwarded(input))]),
            Step::Traverse(direction) => object([("history", string(direction.as_str()))]),
            Step::ReportMiss(miss) => object([("paste_missed", string(miss.as_str()))]),
        }
    }

    fn refused(refusal: Refusal) -> Value {
        let raised = match refusal {
            Refusal::Overflow(_) => "OverflowError",
            Refusal::TooDeep => "RecursionError",
            Refusal::UnhashableType => "TypeError",
            Refusal::NotJson
            | Refusal::NotAnObject
            | Refusal::UnknownType
            | Refusal::Invalid(_)
            | Refusal::EmptyFill => return Value::Null,
        };
        object([("raises", string(raised))])
    }

    fn area(area: ViewerArea) -> Value {
        object([(
            "area",
            object([
                ("width", float(area.width())),
                ("height", float(area.height())),
            ]),
        )])
    }

    fn payload(entry: &Value) -> String {
        let depth = field(entry, "nested_depth");
        if *depth == Value::Null {
            return text(field(entry, "payload"));
        }
        let arrays = usize::try_from(integer(depth)).unwrap() - 1;
        let inner = field(entry, "inner");
        let inner = if *inner == Value::Null {
            String::new()
        } else {
            text(inner)
        };
        let opened = format!(
            "{{\"type\":\"move\",\"x\":1,\"y\":2,\"z\":{}{inner}",
            "[".repeat(arrays)
        );
        if *field(entry, "closed") == Value::Bool(false) {
            return opened;
        }
        format!("{opened}{}}}", "]".repeat(arrays))
    }

    #[test]
    fn the_limits_match_python() {
        let vectors = vectors("messages.json");
        let constants = Value::Object(vectors);
        let constants = field(&constants, "constants");
        let limit = |key: &str| number(field(constants, key));
        assert_eq!(POINTER_COORDINATE_LIMIT, limit("pointer_coordinate_limit"));
        assert_eq!(MAX_TEXT_CHARS as f64, limit("max_text_chars"));
        assert_eq!(MAX_PASTE_CHARS as f64, limit("max_paste_chars"));
        assert_eq!(MAX_FILL_CHARS as f64, limit("max_fill_chars"));
        assert_eq!(MAX_CLICKS as f64, limit("max_clicks"));
        assert_eq!(MAX_KEY_STROKES as f64, limit("max_key_strokes"));
        assert_eq!(MAX_PATH_POINTS as f64, limit("max_path_points"));
        assert_eq!(MAX_PATH_SPAN_MS, limit("max_path_span_ms"));
        assert_eq!(FAST_POINTER_GAP_MS, limit("fast_pointer_gap_ms"));
        assert_eq!(MIN_VIEWER_SIDE, limit("min_viewer_side"));
        assert_eq!(MAX_VIEWER_SIDE, limit("max_viewer_side"));
        let named: Vec<String> = list(field(constants, "named_keys"))
            .iter()
            .map(text)
            .collect();
        assert_eq!(NAMED_KEYS.to_vec(), named);
        let window = Value::Object(vectors_window());
        let window = field(&window, "constants");
        assert_eq!(WINDOW_STEP, integer(field(window, "window_step")));
        assert_eq!(MIN_WINDOW_WIDTH, integer(field(window, "min_window_width")));
        assert_eq!(
            MIN_WINDOW_HEIGHT,
            integer(field(window, "min_window_height"))
        );
    }

    fn vectors_window() -> Object {
        vectors("window.json")
    }

    #[test]
    fn viewer_messages_parse_or_are_refused_as_python_does() {
        let vectors = vectors("messages.json");
        for entry in entries(&vectors, "parse") {
            let name = text(field(entry, "name"));
            let payload = payload(entry);
            let input = ViewerInput::parse(&payload);
            let parsed = match &input {
                Ok(input) => step(&Step::from(input.clone())),
                Err(refusal) => refused(*refusal),
            };
            assert!(
                same(field(entry, "input"), &parsed),
                "{name}: input {parsed:?}"
            );
            if let Ok(Step::Forward(forward)) = input.map(Step::from) {
                assert_eq!(
                    (field(entry, "moves_focus"), field(entry, "answers_press")),
                    (
                        &Value::Bool(moves_focus(&forward)),
                        &Value::Bool(answers_press(&forward))
                    ),
                    "{name}"
                );
            }
            let reported = ViewerArea::parse(&payload).map_or_else(refused, area);
            assert!(
                same(field(entry, "area"), &reported),
                "{name}: area {reported:?}"
            );
            let loopback = match ViewerMessage::parse(&payload) {
                Ok(ViewerMessage::Ping) => object([("ping", Value::Bool(true))]),
                Ok(ViewerMessage::Area(viewer)) => area(viewer),
                Ok(ViewerMessage::Input(input)) => step(&Step::from(input)),
                Err(refusal) => refused(refusal),
            };
            assert!(
                same(field(entry, "loopback"), &loopback),
                "{name}: loopback {loopback:?}"
            );
        }
    }

    fn paste_payload(text: &str, chord: &str) -> String {
        format!(r#"{{"type": "paste", "text": "{text}"{chord}}}"#)
    }

    fn pasted(payload: &str) -> Result<(String, bool), Result<PasteMiss, Refusal>> {
        let input = ViewerInput::parse(payload);
        let loopback = ViewerMessage::parse(payload);
        assert_eq!(input.clone().map(ViewerMessage::Input), loopback);
        match input {
            Ok(ViewerInput::Paste { text, chord }) => Ok((text.as_str().to_owned(), chord)),
            Ok(ViewerInput::PasteMissed(miss)) => Err(Ok(miss)),
            Ok(other) => unreachable!("{other:?}"),
            Err(refusal) => Err(Err(refusal)),
        }
    }

    #[test]
    fn a_paste_is_forwarded_up_to_its_character_bound_and_missed_past_it() {
        const KEY: &str = "\u{1F511}";
        const ESCAPED_KEY: &str = r"\ud83d\udd11";
        for (unit, escaped) in [("x", "x"), (KEY, ESCAPED_KEY)] {
            assert_eq!(
                Ok((unit.repeat(MAX_PASTE_CHARS), false)),
                pasted(&paste_payload(&escaped.repeat(MAX_PASTE_CHARS), "")),
                "{unit}"
            );
            assert_eq!(
                Err(Ok(PasteMiss::TooLong)),
                pasted(&paste_payload(&escaped.repeat(MAX_PASTE_CHARS + 1), "")),
                "{unit}"
            );
        }
        let over = "x".repeat(MAX_PASTE_CHARS + 1);
        assert_eq!(
            Err(Ok(PasteMiss::TooLong)),
            pasted(&paste_payload(&r"\u0000".repeat(MAX_PASTE_CHARS + 1), ""))
        );
        assert_eq!(
            Err(Ok(PasteMiss::TooLong)),
            pasted(&paste_payload(&over, r#", "chord": true"#))
        );
        assert_eq!(
            Err(Err(Refusal::Invalid(Field::Chord))),
            pasted(&paste_payload(&over, r#", "chord": null"#))
        );
    }

    fn rect(value: &Value) -> Option<Rect> {
        (*value != Value::Null).then(|| Rect {
            x: number(field(value, "x")),
            y: number(field(value, "y")),
            width: number(field(value, "width")),
            height: number(field(value, "height")),
        })
    }

    #[test]
    fn messages_to_the_viewer_match_python() {
        let vectors = vectors("messages.json");
        for entry in entries(&vectors, "field_messages") {
            let given = field(entry, "field");
            let login = text(field(given, "login"));
            let focused = FocusedField {
                editable: field(given, "editable") == &Value::Bool(true),
                password: field(given, "password") == &Value::Bool(true),
                rect: rect(field(given, "box")),
                caret: rect(field(given, "caret")),
                login: LoginRole::ALL
                    .into_iter()
                    .find(|role| role.as_str() == login)
                    .unwrap(),
                paired: field(given, "paired") == &Value::Bool(true),
            };
            let message = Value::Object(field_message(&focused));
            assert!(same(field(entry, "message"), &message), "{focused:?}");
        }
        for entry in entries(&vectors, "paste_miss_messages") {
            let miss = [
                PasteMiss::TooLong,
                PasteMiss::Characters,
                PasteMiss::NotTaken,
            ]
            .into_iter()
            .find(|miss| miss.as_str() == text(field(entry, "miss")))
            .unwrap();
            let message = Value::Object(paste_miss_message(miss));
            assert!(same(field(entry, "message"), &message), "{miss:?}");
        }
    }

    #[test]
    fn queued_input_merges_as_python_forwards_it() {
        let vectors = vectors("merges.json");
        for entry in entries(&vectors, "merges") {
            let name = text(field(entry, "name"));
            let mut queue: VecDeque<ViewerInput> = list(field(entry, "queue"))
                .iter()
                .map(|payload| ViewerInput::parse(&text(payload)).unwrap())
                .collect();
            let mut pressed = Pressed::default();
            let mut steps = Vec::new();
            while let Some(next) = next_step(&mut queue) {
                if let Step::Forward(input) = &next {
                    pressed.note(input);
                }
                steps.push(step(&next));
            }
            steps.extend(
                pressed
                    .releases()
                    .into_iter()
                    .map(|release| step(&Step::Forward(release))),
            );
            let steps = Value::Array(steps);
            assert!(same(field(entry, "steps"), &steps), "{name}: {steps:?}");
        }
    }

    #[test]
    fn the_window_fits_the_viewer_as_python_fits_it() {
        let vectors = vectors_window();
        for entry in entries(&vectors, "fits") {
            let given = field(entry, "area");
            let viewer = ViewerArea::new(
                number(field(given, "width")),
                number(field(given, "height")),
            )
            .unwrap();
            let size = |value: &Value| WindowSize {
                width: integer(field(value, "width")),
                height: integer(field(value, "height")),
            };
            let room = field(entry, "room");
            let room = WindowRoom {
                normal: size(field(room, "normal")),
                chrome: size(field(room, "chrome")),
                available_height: integer(field(room, "available_height")),
            };
            let fitted = field(entry, "size");
            let expected = (*fitted != Value::Null).then(|| size(fitted));
            assert_eq!(
                expected,
                window_size(viewer, room),
                "{viewer:?} in {room:?}"
            );
        }
    }

    #[test]
    fn secrets_stay_out_of_debug_output() {
        let shown = [
            ViewerInput::parse(r#"{"type":"paste","text":"hunter2"}"#),
            ViewerInput::parse(r#"{"type":"fill","username":"hunter2","code":"hunter2"}"#),
            ViewerInput::parse(r#"{"type":"text","text":"hunter2"}"#),
            ViewerInput::parse(r#"{"type":"keydown","key":"Q"}"#),
        ]
        .into_iter()
        .map(|input| {
            let input = input.unwrap();
            format!("{input:?} {:?}", Step::from(input.clone()))
        })
        .collect::<String>();
        let mut pressed = Pressed::default();
        pressed.note(&ForwardedInput::KeyPress {
            key: "Q".to_owned(),
            pressed: true,
        });
        pressed.note(&ForwardedInput::PointerPress {
            point: Point { x: 1.0, y: 2.0 },
            button: PointerButton::Left,
            pressed: true,
            clicks: 1,
        });
        let shown = format!("{shown} {pressed:?}");
        assert!(shown.contains("Left"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(!shown.contains("\"Q\""), "{shown}");
    }
}
