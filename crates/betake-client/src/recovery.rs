use betake_protocol::{JsonString, RequestId};
use betake_registry::{
    ArgumentName, Command, Need, Operation, RecoveryTag, Shape, error_recovery_tags,
    warning_recovery_tags,
};

use crate::text::{Text, text};

fn invocation(
    command: &Command,
    selected: &[ArgumentName],
    request_id: Option<&RequestId>,
) -> String {
    let mut parts: Vec<&str> = vec!["betake"];
    parts.extend(command.path.iter().copied());
    for argument in command.arguments {
        if argument.need() == Need::Optional && !selected.contains(&argument.name) {
            continue;
        }
        match argument.shape {
            Shape::Positional { metavar, .. } => match request_id {
                Some(id) if argument.name == ArgumentName::RequestId => parts.push(id.as_str()),
                Some(_) | None => parts.push(metavar),
            },
            Shape::Repeated { metavar, .. } => parts.push(metavar),
            Shape::Named { flag, metavar, .. } => {
                parts.push(flag);
                parts.push(metavar);
            }
            Shape::Switch { flag, .. } => parts.push(flag),
        }
    }
    parts.join(" ")
}

fn commands_for_tags(tags: &[RecoveryTag], request_id: Option<&RequestId>) -> Vec<String> {
    let mut invocations: Vec<String> = Vec::new();
    for tag in tags {
        for command in tag.commands() {
            let shown = invocation(command, tag.arguments(), request_id);
            if !invocations.contains(&shown) {
                invocations.push(shown);
            }
        }
    }
    invocations
}

fn with_commands(code: &JsonString, detail: &JsonString, commands: &[String]) -> Text {
    let mut message = text!(code, ": ", Text::from(detail).words_joined(), "\n");
    if !commands.is_empty() {
        message.push("Try:\n");
        for command in commands {
            message.push(text!("  ", command, "\n"));
        }
    }
    message
}

pub fn format_recovery(
    code: &JsonString,
    failure: &JsonString,
    operation: Operation,
    request_id: Option<&RequestId>,
) -> Text {
    let tags = code
        .to_utf8()
        .map_or(&[][..], |code| error_recovery_tags(&code, Some(operation)));
    with_commands(code, failure, &commands_for_tags(tags, request_id))
}

pub fn format_warning(code: &JsonString, detail: &JsonString) -> Text {
    let tags = code
        .to_utf8()
        .map_or(&[][..], |code| warning_recovery_tags(&code));
    with_commands(code, detail, &commands_for_tags(tags, None))
}

#[cfg(test)]
mod tests {
    use betake_protocol::{JsonString, RequestId};
    use betake_registry::Operation;

    use super::{format_recovery, format_warning};

    #[test]
    fn a_stale_ref_names_the_commands_that_mint_refs() {
        let shown = format_recovery(
            &JsonString::from("stale_ref"),
            &JsonString::from("ref  @e3\nis stale"),
            Operation::PageClick,
            None,
        );
        let shown = shown.to_utf8().unwrap();
        assert!(
            shown.starts_with("stale_ref: ref @e3 is stale\nTry:\n  betake "),
            "{shown}"
        );
    }

    #[test]
    fn an_unknown_outcome_names_the_request_it_happened_to() {
        let id = RequestId::new(&JsonString::from("550e8400-e29b-41d4-a716-446655440000")).unwrap();
        let shown = format_recovery(
            &JsonString::from("unknown_outcome"),
            &JsonString::from("the action may have started"),
            Operation::PageClick,
            Some(&id),
        );
        assert!(shown.is(
            "unknown_outcome: the action may have started\nTry:\n  betake request status 550e8400-e29b-41d4-a716-446655440000\n"
        ));
    }

    #[test]
    fn an_unknown_code_has_no_hint() {
        let shown = format_warning(&JsonString::from("new_code"), &JsonString::from("detail"));
        assert!(shown.is("new_code: detail\n"));
    }
}
