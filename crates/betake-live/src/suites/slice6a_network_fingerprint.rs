pub mod addons;
pub mod hpack;
pub mod http2;
pub mod md5;
pub mod quic;
pub mod repr;
pub mod server;
pub mod tls;

#[cfg(test)]
mod tests;

use serde_json::Value;

use crate::registry::python_equal;

#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub path: String,
    pub reference: Value,
    pub candidate: Value,
}

impl Difference {
    pub fn to_json(&self) -> Value {
        Value::Array(vec![
            Value::from(self.path.as_str()),
            self.reference.clone(),
            self.candidate.clone(),
        ])
    }
}

pub fn differences(reference: &Value, candidate: &Value) -> Vec<Difference> {
    differences_at(reference, candidate, "")
}

fn found(path: &str, reference: &Value, candidate: &Value) -> Vec<Difference> {
    vec![Difference {
        path: path.to_owned(),
        reference: reference.clone(),
        candidate: candidate.clone(),
    }]
}

pub fn differences_at(reference: &Value, candidate: &Value, path: &str) -> Vec<Difference> {
    match (reference, candidate) {
        (Value::Object(reference), Value::Object(candidate)) => {
            let mut listed = Vec::new();
            let keys = reference
                .keys()
                .chain(candidate.keys().filter(|key| !reference.contains_key(*key)));
            for key in keys {
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match (reference.get(key), candidate.get(key)) {
                    (Some(left), Some(right)) => {
                        listed.extend(differences_at(left, right, &child));
                    }
                    (Some(left), None) => listed.extend(found(&child, left, &Value::Null)),
                    (None, Some(right)) => listed.extend(found(&child, &Value::Null, right)),
                    (None, None) => {}
                }
            }
            listed
        }
        (Value::Array(left), Value::Array(right)) => {
            if left.len() != right.len() {
                return found(path, reference, candidate);
            }
            left.iter()
                .zip(right)
                .enumerate()
                .flat_map(|(index, (left, right))| {
                    differences_at(left, right, &format!("{path}[{index}]"))
                })
                .collect()
        }
        _ if python_equal(reference, candidate) => Vec::new(),
        _ => found(path, reference, candidate),
    }
}

pub fn differences_json(reference: &Value, candidate: &Value) -> Value {
    Value::Array(
        differences(reference, candidate)
            .iter()
            .map(Difference::to_json)
            .collect(),
    )
}
