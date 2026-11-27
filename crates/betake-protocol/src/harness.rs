use crate::python;
use crate::request::Request;
use crate::value::JsonString;
use crate::wire_enum::wire_enum;

wire_enum! {
    pub enum HarnessOperation {
        EndSession = "harness.end_session",
        CheckBrowser = "harness.check_browser",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HarnessError {
    #[error("operation {} is not a harness operation", python::repr(.0))]
    NotHarnessOperation(JsonString),
    #[error("unknown harness arguments: {}", joined(.0))]
    UnknownArguments(Vec<JsonString>),
}

fn joined(names: &[JsonString]) -> String {
    names
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

impl HarnessOperation {
    pub fn parse(request: &Request) -> Result<Self, HarnessError> {
        let operation = request.operation.text();
        let Some(parsed) = Self::from_json(operation) else {
            return Err(HarnessError::NotHarnessOperation(operation.clone()));
        };
        if !request.arguments.is_empty() {
            let mut unknown: Vec<JsonString> = request
                .arguments
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            unknown.sort_by(|left, right| left.code_points().cmp(right.code_points()));
            return Err(HarnessError::UnknownArguments(unknown));
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::{HarnessError, HarnessOperation};
    use crate::request::{Request, RequestId};
    use crate::value::{JsonString, NonEmptyText, Object, Value};

    fn request(operation: &'static str, arguments: &[(&str, Value)]) -> Request {
        let mut map = Object::new();
        for (name, value) in arguments {
            map.insert(*name, value.clone());
        }
        Request {
            request_id: RequestId::new(&JsonString::from("h1")).expect("request id"),
            operation: NonEmptyText::wire(operation),
            arguments: map,
            debug: false,
        }
    }

    #[test]
    fn parses_harness_operations_and_refuses_unknowns_or_arguments() {
        assert_eq!(
            Ok(HarnessOperation::EndSession),
            HarnessOperation::parse(&request("harness.end_session", &[]))
        );
        assert_eq!(
            Ok(HarnessOperation::CheckBrowser),
            HarnessOperation::parse(&request("harness.check_browser", &[]))
        );
        assert_eq!(
            "operation 'page.open' is not a harness operation",
            HarnessOperation::parse(&request("page.open", &[]))
                .expect_err("not harness")
                .to_string()
        );
        let extra = HarnessOperation::parse(&request(
            "harness.check_browser",
            &[("z", Value::Null), ("a", Value::Bool(true))],
        ))
        .expect_err("extra arguments");
        assert!(matches!(extra, HarnessError::UnknownArguments(_)));
        assert_eq!("unknown harness arguments: a, z", extra.to_string());
    }
}
