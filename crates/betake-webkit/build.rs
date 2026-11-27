use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

const PROTOCOL_PATH: &str = "data/protocol.json";
const IOS_ONLY_CONDITION: &str = "defined(WTF_PLATFORM_IOS_FAMILY) && WTF_PLATFORM_IOS_FAMILY";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Domain {
    domain: String,
    #[serde(default)]
    target_types: Vec<String>,
    #[serde(default)]
    availability: Vec<String>,
    #[serde(default)]
    types: Vec<TypeDef>,
    #[serde(default)]
    commands: Vec<CommandDef>,
    #[serde(default)]
    events: Vec<EventDef>,
}

#[derive(Deserialize)]
struct TypeDef {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, rename = "enum")]
    variants: Vec<String>,
    #[serde(default)]
    properties: Vec<FieldDef>,
    items: Option<Box<ItemDef>>,
}

#[derive(Deserialize)]
struct CommandDef {
    name: String,
    condition: Option<String>,
    #[serde(default)]
    parameters: Vec<FieldDef>,
    #[serde(default)]
    returns: Vec<FieldDef>,
}

#[derive(Deserialize)]
struct EventDef {
    name: String,
    #[serde(default)]
    parameters: Vec<FieldDef>,
}

#[derive(Deserialize)]
struct FieldDef {
    name: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "$ref")]
    reference: Option<String>,
    #[serde(default)]
    optional: bool,
    #[serde(default, rename = "enum")]
    variants: Vec<String>,
    items: Option<Box<ItemDef>>,
}

#[derive(Deserialize)]
struct ItemDef {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "$ref")]
    reference: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeCategory {
    StringNewtype,
    IntNewtype,
    FloatNewtype,
    Enum,
    Struct,
    Alias,
}

struct SchemaIndex {
    categories: BTreeMap<String, TypeCategory>,
    cyclic_structs: BTreeSet<String>,
}

impl SchemaIndex {
    fn build(domains: &[Domain]) -> Self {
        let mut categories = BTreeMap::new();
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for domain in domains {
            for ty in &domain.types {
                let full = format!("{}.{}", domain.domain, ty.id);
                let category = if !ty.variants.is_empty() {
                    TypeCategory::Enum
                } else {
                    match ty.kind.as_str() {
                        "string" => TypeCategory::StringNewtype,
                        "integer" => TypeCategory::IntNewtype,
                        "number" => TypeCategory::FloatNewtype,
                        "object" if !ty.properties.is_empty() => TypeCategory::Struct,
                        _ => TypeCategory::Alias,
                    }
                };
                categories.insert(full.clone(), category);
                let mut direct = BTreeSet::new();
                for prop in &ty.properties {
                    if let Some(reference) = &prop.reference {
                        direct.insert(qualify(&domain.domain, reference));
                    }
                }
                edges.insert(full, direct);
            }
        }
        let mut cyclic_structs = BTreeSet::new();
        for name in edges.keys() {
            if categories.get(name) != Some(&TypeCategory::Struct) {
                continue;
            }
            let mut visited = BTreeSet::new();
            let mut stack = vec![name.as_str()];
            while let Some(current) = stack.pop() {
                if let Some(targets) = edges.get(current) {
                    for target in targets {
                        if target == name {
                            cyclic_structs.insert(name.clone());
                            break;
                        }
                        if visited.insert(target.as_str()) {
                            stack.push(target.as_str());
                        }
                    }
                }
            }
        }
        Self {
            categories,
            cyclic_structs,
        }
    }
}

fn qualify(domain: &str, reference: &str) -> String {
    if reference.contains('.') {
        reference.to_owned()
    } else {
        format!("{domain}.{reference}")
    }
}

fn split_words(input: &str) -> Vec<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (index, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if ch.is_ascii_uppercase() && !current.is_empty() {
            let prev = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
            let next = chars.get(index + 1).copied();
            let split = match (prev, next) {
                (Some(p), _) if p.is_ascii_lowercase() || p.is_ascii_digit() => true,
                (Some(p), Some(n)) if p.is_ascii_uppercase() && n.is_ascii_lowercase() => true,
                _ => false,
            };
            if split {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn to_snake(input: &str) -> String {
    let mut joined = split_words(input)
        .into_iter()
        .map(|word| word.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_");
    if joined.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        joined.insert(0, '_');
    }
    escape_keyword(&joined)
}

fn to_pascal(input: &str) -> String {
    let mut result = String::new();
    for word in split_words(input) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            result.push(first.to_ascii_uppercase());
            for rest in chars {
                result.push(rest.to_ascii_lowercase());
            }
        }
    }
    if result.is_empty() {
        return "Empty".to_owned();
    }
    if result.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        result.insert(0, 'V');
    }
    if matches!(result.as_str(), "Self") {
        result.push('_');
    }
    result
}

fn escape_keyword(ident: &str) -> String {
    match ident {
        "self" | "Self" | "super" | "crate" => format!("{ident}_"),
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum"
        | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
        | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "static" | "struct" | "trait"
        | "true" | "type" | "unsafe" | "use" | "where" | "while" | "abstract" | "become"
        | "box" | "do" | "final" | "macro" | "override" | "priv" | "try" | "typeof" | "unsized"
        | "virtual" | "yield" | "gen" => format!("r#{ident}"),
        _ => ident.to_owned(),
    }
}

fn domain_scope(domain: &Domain) -> &'static str {
    if domain.domain == "Playwright" {
        "crate::command::BrowserScope"
    } else if domain.target_types.as_slice() == ["web-page"]
        || (domain.target_types.is_empty()
            && domain.availability.iter().any(|entry| entry == "web"))
    {
        "crate::command::PageProxyScope"
    } else {
        "crate::command::TargetScope"
    }
}

fn emit_enum(out: &mut String, name: &str, variants: &[String]) {
    let _ = writeln!(
        out,
        "    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]"
    );
    let _ = writeln!(out, "    pub enum {name} {{");
    let mut used = BTreeSet::new();
    for raw in variants {
        let mut variant = to_pascal(raw);
        let mut suffix = 2usize;
        while !used.insert(variant.clone()) {
            variant = format!("{}{suffix}", to_pascal(raw));
            suffix += 1;
        }
        let _ = writeln!(out, "        #[serde(rename = {raw:?})]");
        let _ = writeln!(out, "        {variant},");
    }
    let _ = writeln!(out, "    }}\n");
}

fn resolve_ref(current_domain: &str, reference: &str, index: &SchemaIndex) -> (String, bool) {
    if reference == "boolean" {
        return ("bool".to_owned(), false);
    }
    let qualified = qualify(current_domain, reference);
    let is_cyclic = index.cyclic_structs.contains(&qualified);
    let rust_path = match reference.split_once('.') {
        Some((dom, ty)) => format!("super::{}::{}", to_snake(dom), to_pascal(ty)),
        None => to_pascal(reference),
    };
    (rust_path, is_cyclic)
}

fn field_type(
    domain: &str,
    owner: &str,
    field: &FieldDef,
    index: &SchemaIndex,
    box_cyclic: bool,
    inline_enums: &mut Vec<(String, Vec<String>)>,
) -> String {
    let base = if !field.variants.is_empty() {
        let enum_name = format!("{owner}{}", to_pascal(&field.name));
        inline_enums.push((enum_name.clone(), field.variants.clone()));
        enum_name
    } else if let Some(reference) = &field.reference {
        let (path, cyclic) = resolve_ref(domain, reference, index);
        if box_cyclic && cyclic {
            format!("Box<{path}>")
        } else {
            path
        }
    } else {
        match field.kind.as_deref() {
            Some("string") => "String".to_owned(),
            Some("integer") => "i64".to_owned(),
            Some("number") => "f64".to_owned(),
            Some("boolean") => "bool".to_owned(),
            Some("array") => {
                let inner = match &field.items {
                    Some(item) => {
                        if let Some(reference) = &item.reference {
                            resolve_ref(domain, reference, index).0
                        } else {
                            match item.kind.as_deref() {
                                Some("string") => "String".to_owned(),
                                Some("integer") => "i64".to_owned(),
                                Some("number") => "f64".to_owned(),
                                Some("boolean") => "bool".to_owned(),
                                _ => "serde_json::Value".to_owned(),
                            }
                        }
                    }
                    None => "serde_json::Value".to_owned(),
                };
                format!("Vec<{inner}>")
            }
            Some("object") | Some("any") | None => "serde_json::Value".to_owned(),
            Some(_) => "serde_json::Value".to_owned(),
        }
    };
    if field.optional {
        format!("Option<{base}>")
    } else {
        base
    }
}

struct StructOptions<'a> {
    derives: &'a str,
    with_new: bool,
    box_cyclic: bool,
}

fn emit_struct(
    out: &mut String,
    domain: &str,
    name: &str,
    fields: &[FieldDef],
    options: StructOptions<'_>,
    index: &SchemaIndex,
) {
    let mut inline_enums = Vec::new();
    let mut resolved = Vec::with_capacity(fields.len());
    for field in fields {
        let rust_name = to_snake(&field.name);
        let rust_type = field_type(
            domain,
            name,
            field,
            index,
            options.box_cyclic,
            &mut inline_enums,
        );
        resolved.push((field, rust_name, rust_type));
    }
    for (enum_name, variants) in inline_enums {
        emit_enum(out, &enum_name, &variants);
    }
    let all_optional = resolved.iter().all(|(field, _, _)| field.optional);
    let default_derive = if all_optional { ", Default" } else { "" };
    let derives = options.derives;
    let _ = writeln!(out, "    #[derive({derives}{default_derive})]");
    let _ = writeln!(out, "    pub struct {name} {{");
    for (field, rust_name, rust_type) in &resolved {
        let raw = &field.name;
        if field.optional {
            let _ = writeln!(
                out,
                "        #[serde(rename = {raw:?}, default, skip_serializing_if = \"Option::is_none\")]"
            );
        } else {
            let _ = writeln!(out, "        #[serde(rename = {raw:?})]");
        }
        let _ = writeln!(out, "        pub {rust_name}: {rust_type},");
    }
    let _ = writeln!(out, "    }}\n");
    if options.with_new && !all_optional && resolved.iter().any(|(field, _, _)| field.optional) {
        let _ = writeln!(out, "    impl {name} {{");
        let args = resolved
            .iter()
            .filter(|(field, _, _)| !field.optional)
            .map(|(_, rust_name, rust_type)| format!("{rust_name}: {rust_type}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "        pub fn new({args}) -> Self {{");
        let _ = writeln!(out, "            Self {{");
        for (field, rust_name, _) in &resolved {
            if field.optional {
                let _ = writeln!(out, "                {rust_name}: None,");
            } else {
                let _ = writeln!(out, "                {rust_name},");
            }
        }
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "    }}\n");
    }
}

fn generate(domains: &[Domain]) -> String {
    let index = SchemaIndex::build(domains);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]"
    );
    let _ = writeln!(out, "pub struct Empty {{}}\n");

    let mut event_domains = Vec::new();
    for domain in domains {
        let mod_name = to_snake(&domain.domain);
        let _ = writeln!(out, "pub mod {mod_name} {{");
        let has_event_type = domain.types.iter().any(|ty| to_pascal(&ty.id) == "Event");
        let event_enum_name = if has_event_type {
            "DomainEvent"
        } else {
            "Event"
        };

        for ty in &domain.types {
            let name = to_pascal(&ty.id);
            let full = format!("{}.{}", domain.domain, ty.id);
            match index
                .categories
                .get(&full)
                .copied()
                .unwrap_or(TypeCategory::Alias)
            {
                TypeCategory::Enum => {
                    emit_enum(&mut out, &name, &ty.variants);
                }
                TypeCategory::StringNewtype => {
                    let _ = writeln!(
                        out,
                        "    #[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]"
                    );
                    let _ = writeln!(out, "    #[serde(transparent)]");
                    let _ = writeln!(out, "    pub struct {name}(pub String);\n");
                    let _ = writeln!(out, "    impl {name} {{");
                    let _ = writeln!(
                        out,
                        "        pub fn as_str(&self) -> &str {{\n            &self.0\n        }}"
                    );
                    let _ = writeln!(out, "    }}\n");
                    let _ = writeln!(out, "    impl From<String> for {name} {{");
                    let _ = writeln!(
                        out,
                        "        fn from(value: String) -> Self {{\n            Self(value)\n        }}"
                    );
                    let _ = writeln!(out, "    }}\n");
                    let _ = writeln!(out, "    impl std::fmt::Display for {name} {{");
                    let _ = writeln!(
                        out,
                        "        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n            formatter.write_str(&self.0)\n        }}"
                    );
                    let _ = writeln!(out, "    }}\n");
                }
                TypeCategory::IntNewtype => {
                    let _ = writeln!(
                        out,
                        "    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]"
                    );
                    let _ = writeln!(out, "    #[serde(transparent)]");
                    let _ = writeln!(out, "    pub struct {name}(pub i64);\n");
                }
                TypeCategory::FloatNewtype => {
                    let _ = writeln!(
                        out,
                        "    #[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]"
                    );
                    let _ = writeln!(out, "    #[serde(transparent)]");
                    let _ = writeln!(out, "    pub struct {name}(pub f64);\n");
                }
                TypeCategory::Struct => {
                    emit_struct(
                        &mut out,
                        &domain.domain,
                        &name,
                        &ty.properties,
                        StructOptions {
                            derives: "Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize",
                            with_new: false,
                            box_cyclic: true,
                        },
                        &index,
                    );
                }
                TypeCategory::Alias => {
                    let rust_type = match ty.kind.as_str() {
                        "array" => {
                            let inner = match &ty.items {
                                Some(item) => {
                                    if let Some(reference) = &item.reference {
                                        resolve_ref(&domain.domain, reference, &index).0
                                    } else {
                                        match item.kind.as_deref() {
                                            Some("string") => "String".to_owned(),
                                            Some("integer") => "i64".to_owned(),
                                            Some("number") => "f64".to_owned(),
                                            Some("boolean") => "bool".to_owned(),
                                            _ => "serde_json::Value".to_owned(),
                                        }
                                    }
                                }
                                None => "serde_json::Value".to_owned(),
                            };
                            format!("Vec<{inner}>")
                        }
                        "boolean" => "bool".to_owned(),
                        _ => "serde_json::Value".to_owned(),
                    };
                    let _ = writeln!(out, "    pub type {name} = {rust_type};\n");
                }
            }
        }

        let scope = domain_scope(domain);
        for cmd in &domain.commands {
            if cmd.condition.as_deref() == Some(IOS_ONLY_CONDITION) {
                continue;
            }
            let name = to_pascal(&cmd.name);
            emit_struct(
                &mut out,
                &domain.domain,
                &name,
                &cmd.parameters,
                StructOptions {
                    derives: "Debug, Clone, PartialEq, serde::Serialize",
                    with_new: true,
                    box_cyclic: false,
                },
                &index,
            );
            let returns_type = if cmd.returns.is_empty() {
                "super::Empty".to_owned()
            } else {
                let return_name = format!("{name}Return");
                emit_struct(
                    &mut out,
                    &domain.domain,
                    &return_name,
                    &cmd.returns,
                    StructOptions {
                        derives: "Debug, Clone, PartialEq, serde::Deserialize",
                        with_new: false,
                        box_cyclic: false,
                    },
                    &index,
                );
                return_name
            };
            let method = format!("{}.{}", domain.domain, cmd.name);
            let _ = writeln!(out, "    impl crate::command::Command for {name} {{");
            let _ = writeln!(out, "        const METHOD: &'static str = {method:?};");
            let _ = writeln!(out, "        type Scope = {scope};");
            let _ = writeln!(out, "        type Returns = {returns_type};");
            let _ = writeln!(out, "    }}\n");
        }

        if !domain.events.is_empty() {
            for event in &domain.events {
                let payload = format!("{}Event", to_pascal(&event.name));
                emit_struct(
                    &mut out,
                    &domain.domain,
                    &payload,
                    &event.parameters,
                    StructOptions {
                        derives: "Debug, Clone, PartialEq, serde::Deserialize",
                        with_new: false,
                        box_cyclic: false,
                    },
                    &index,
                );
            }
            let _ = writeln!(out, "    #[derive(Debug, Clone, PartialEq)]");
            let _ = writeln!(out, "    pub enum {event_enum_name} {{");
            for event in &domain.events {
                let variant = to_pascal(&event.name);
                let payload = format!("{variant}Event");
                let _ = writeln!(out, "        {variant}(Box<{payload}>),");
            }
            let _ = writeln!(out, "    }}\n");
            let _ = writeln!(out, "    impl {event_enum_name} {{");
            let _ = writeln!(
                out,
                "        pub(crate) fn decode(method: &str, params: serde_json::Value) -> Option<Result<Self, serde_json::Error>> {{"
            );
            let _ = writeln!(out, "            match method {{");
            for event in &domain.events {
                let method = format!("{}.{}", domain.domain, event.name);
                let variant = to_pascal(&event.name);
                let _ = writeln!(
                    out,
                    "                {method:?} => Some(serde_json::from_value(params).map(|payload| Self::{variant}(Box::new(payload)))),"
                );
            }
            let _ = writeln!(out, "                _ => None,");
            let _ = writeln!(out, "            }}");
            let _ = writeln!(out, "        }}");
            let _ = writeln!(out, "    }}\n");
            event_domains.push((
                domain.domain.clone(),
                mod_name,
                to_pascal(&domain.domain),
                event_enum_name.to_owned(),
            ));
        }

        let _ = writeln!(out, "}}\n");
    }

    let _ = writeln!(out, "#[derive(Debug, Clone, PartialEq)]");
    let _ = writeln!(out, "pub enum ProtocolEvent {{");
    for (_, mod_name, variant, enum_name) in &event_domains {
        let _ = writeln!(out, "    {variant}({mod_name}::{enum_name}),");
    }
    let _ = writeln!(out, "    Unrecognized(crate::event::Unrecognized),");
    let _ = writeln!(out, "}}\n");

    let _ = writeln!(out, "impl ProtocolEvent {{");
    let _ = writeln!(
        out,
        "    pub(crate) fn decode(method: String, params: serde_json::Value) -> Self {{"
    );
    let _ = writeln!(
        out,
        "        let decoded = match method.split_once('.').map(|(domain, _)| domain) {{"
    );
    for (domain_name, mod_name, variant, enum_name) in &event_domains {
        let _ = writeln!(
            out,
            "            Some({domain_name:?}) => {mod_name}::{enum_name}::decode(&method, params).map(|event| event.map(Self::{variant})),"
        );
    }
    let _ = writeln!(out, "            Some(_) | None => None,");
    let _ = writeln!(out, "        }};");
    let _ = writeln!(out, "        match decoded {{");
    let _ = writeln!(out, "            Some(Ok(event)) => event,");
    let _ = writeln!(
        out,
        "            Some(Err(error)) => Self::Unrecognized(crate::event::Unrecognized {{"
    );
    let _ = writeln!(out, "                method,");
    let _ = writeln!(out, "                detail: Some(error.to_string()),");
    let _ = writeln!(out, "            }}),");
    let _ = writeln!(
        out,
        "            None => Self::Unrecognized(crate::event::Unrecognized {{"
    );
    let _ = writeln!(out, "                method,");
    let _ = writeln!(out, "                detail: None,");
    let _ = writeln!(out, "            }}),");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");

    out
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={PROTOCOL_PATH}");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let protocol_text = fs::read_to_string(manifest_dir.join(PROTOCOL_PATH))?;
    let domains: Vec<Domain> = serde_json::from_str(&protocol_text)?;
    let generated = generate(&domains);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out_dir.join("protocol.rs"), generated)?;
    Ok(())
}
