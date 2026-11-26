#![cfg(test)]

mod support;

use std::collections::BTreeMap;

use betake_adapter_protocol::types::Capability;
use betake_adapter_protocol::{
    Bytes, Definition, EventName, FiniteF64, Json, MAJOR, MAX_FRAME_BYTES, MAX_MESSAGE_BYTES,
    MINORS, Object, Operation, Shape, Value, Wire, envelope_fields, handshake_fields, reflect,
};
use support::{get, list, load, object, repository, text};

fn schema() -> Object {
    load(&repository().join("schema/adapter.json"))
}

fn shape(value: &Value) -> Shape {
    let Value::Object(wrapper) = value else {
        return Shape::Named(leak(text(value)));
    };
    let (kind, item) = wrapper.iter().next().unwrap();
    let item = Box::new(shape(item));
    match kind.to_utf8().unwrap().as_str() {
        "list" => Shape::List(item),
        "option" => Shape::Option(item),
        other => panic!("unknown type expression {other}"),
    }
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn fields(value: &Value) -> Vec<(&'static str, Shape)> {
    list(value)
        .iter()
        .map(|field| {
            let field = list(field);
            (leak(text(&field[0])), shape(&field[1]))
        })
        .collect()
}

fn names(value: &Value) -> Vec<String> {
    list(value).iter().map(text).collect()
}

fn keys(object: &Object) -> Vec<String> {
    object
        .iter()
        .map(|(key, _)| key.to_utf8().unwrap())
        .collect()
}

fn definition(value: &Object) -> Definition {
    match text(get(value, "kind")).as_str() {
        "struct" => Definition::Struct(fields(get(value, "fields"))),
        "enum" => Definition::Enum(names(get(value, "values")).into_iter().map(leak).collect()),
        "union" => Definition::Union {
            tag: leak(text(get(value, "tag"))),
            variants: list(get(value, "variants"))
                .iter()
                .map(|variant| {
                    let variant = list(variant);
                    (leak(text(&variant[0])), leak(text(&variant[1])))
                })
                .collect(),
        },
        "token" => Definition::Token,
        other => panic!("unknown kind {other}"),
    }
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

#[test]
fn every_schema_type_has_the_same_rust_definition_and_the_reverse() {
    let schema = schema();
    let expected: BTreeMap<String, Definition> = object(get(&schema, "types"))
        .iter()
        .map(|(name, value)| (name.to_utf8().unwrap(), definition(object(value))))
        .collect();
    let actual: BTreeMap<String, Definition> = reflect::types()
        .into_iter()
        .map(|entry| (entry.name.to_owned(), (entry.definition)()))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn the_primitives_are_the_rust_primitives() {
    let expected = sorted(keys(object(get(&schema(), "primitives"))));
    let actual = sorted(
        [
            bool::shape(),
            i64::shape(),
            FiniteF64::shape(),
            String::shape(),
            Bytes::shape(),
            Json::shape(),
            <()>::shape(),
        ]
        .map(|shape| {
            let Shape::Named(name) = shape else {
                panic!("{shape:?} is not a primitive");
            };
            name.to_owned()
        })
        .to_vec(),
    );
    assert_eq!(actual, expected);
}

#[test]
fn every_request_has_the_same_operation_and_the_reverse() {
    let requests = object(get(&schema(), "requests")).clone();
    assert_eq!(
        sorted(keys(&requests)),
        sorted(
            Operation::ALL
                .iter()
                .map(|operation| operation.as_str().to_owned())
                .collect()
        )
    );
    for operation in Operation::ALL {
        let request = object(get(&requests, operation.as_str()));
        let capabilities: Vec<&str> = operation
            .capabilities()
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        let ordered = request.get("ordered") == Some(&Value::Bool(true));
        assert_eq!(
            names(get(request, "capabilities")),
            capabilities,
            "{operation}"
        );
        assert_eq!(ordered, operation.ordered(), "{operation}");
        assert_eq!(
            operation.argument_shapes(),
            fields(get(request, "arguments")),
            "{operation}"
        );
        assert_eq!(
            operation.output_shape(),
            shape(get(request, "result")),
            "{operation}"
        );
    }
}

#[test]
fn every_event_has_the_same_rust_event_and_the_reverse() {
    let events = object(get(&schema(), "events")).clone();
    assert_eq!(
        sorted(keys(&events)),
        sorted(
            EventName::ALL
                .iter()
                .map(|name| name.as_str().to_owned())
                .collect()
        )
    );
    for name in EventName::ALL {
        let event = object(get(&events, name.as_str()));
        let capabilities: Vec<&str> = name
            .capabilities()
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        assert_eq!(names(get(event, "capabilities")), capabilities, "{name}");
        assert_eq!(name.field_shapes(), fields(get(event, "fields")), "{name}");
    }
}

#[test]
fn the_capabilities_handshake_and_envelopes_are_the_schema_ones() {
    let schema = schema();
    assert_eq!(
        keys(object(get(&schema, "capabilities"))),
        Capability::ALL
            .iter()
            .map(|capability| capability.as_str().to_owned())
            .collect::<Vec<_>>()
    );
    let handshake = object(get(&schema, "handshake"));
    let expected: Vec<(String, Vec<(&'static str, Shape)>)> = keys(handshake)
        .into_iter()
        .filter(|kind| kind != "doc")
        .map(|kind| {
            let shapes = fields(get(handshake, &kind));
            (kind, shapes)
        })
        .collect();
    let actual: Vec<(String, Vec<(&'static str, Shape)>)> = handshake_fields()
        .into_iter()
        .map(|(kind, shapes)| (kind.to_owned(), shapes))
        .collect();
    assert_eq!(actual, expected);
    let messages = object(get(&schema, "messages"));
    let expected: Vec<(String, Vec<String>)> = keys(messages)
        .into_iter()
        .filter(|kind| kind != "doc")
        .map(|kind| {
            let names = list(get(object(get(messages, &kind)), "fields"))
                .iter()
                .map(|field| text(&list(field)[0]))
                .collect();
            (kind, names)
        })
        .collect();
    let actual: Vec<(String, Vec<String>)> = envelope_fields()
        .into_iter()
        .map(|(kind, names)| {
            (
                kind.to_owned(),
                names.into_iter().map(str::to_owned).collect(),
            )
        })
        .collect();
    assert_eq!(actual, expected);
    let version = object(get(&schema, "version"));
    assert_eq!(get(version, "major"), &Value::Integer(MAJOR.into()));
    let minors: Vec<Value> = MINORS
        .iter()
        .map(|minor| Value::Integer((*minor).into()))
        .collect();
    assert_eq!(list(get(version, "minors")), minors.as_slice());
    let frame = object(get(&schema, "frame"));
    assert_eq!(
        get(frame, "length_prefix_bytes"),
        &Value::Integer(4_u64.into())
    );
    assert_eq!(
        get(frame, "max_frame_bytes"),
        &Value::Integer(i64::try_from(MAX_FRAME_BYTES).unwrap().into())
    );
    assert_eq!(
        get(frame, "max_message_bytes"),
        &Value::Integer(i64::try_from(MAX_MESSAGE_BYTES).unwrap().into())
    );
}
