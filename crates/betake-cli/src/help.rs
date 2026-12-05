use betake_registry::{
    Command, CommonOption, Engine, Installed, Operation, Shape, TabKind, TabUse, commands,
};

use crate::doctor::{DOCTOR_COMMAND, DOCTOR_HELP};
use crate::install::uninstall::{UNINSTALL_COMMAND, UNINSTALL_HELP};
use crate::install::{INSTALL_COMMAND, INSTALL_HELP};
use crate::parse::{UsageError, kinds, starts, unavailable};
use crate::skill_cmd::{SKILL_COMMAND, SKILL_HELP};

pub const HELP_COMMAND: &str = "help";
const HELP_FLAGS: [&str; 2] = ["-h", "--help"];
const HELP_SYNTAX: &str = "betake help [COMMAND...]";
const SEPARATOR: &str = "--";

fn local_help(topic: &str) -> Option<&'static str> {
    match topic {
        SKILL_COMMAND => Some(SKILL_HELP),
        INSTALL_COMMAND => Some(INSTALL_HELP),
        UNINSTALL_COMMAND => Some(UNINSTALL_HELP),
        DOCTOR_COMMAND => Some(DOCTOR_HELP),
        _ => None,
    }
}

fn is_help_flag(token: &str) -> bool {
    HELP_FLAGS.contains(&token)
}

fn help_prefix(tokens: &[String]) -> Vec<String> {
    if let Some(first) = tokens.first()
        && local_help(first).is_some()
    {
        return vec![first.clone()];
    }
    commands()
        .filter(|command| starts(tokens, command.path))
        .map(|command| command.path)
        .max_by_key(|path| path.len())
        .map_or_else(
            || tokens.to_vec(),
            |path| path.iter().map(|word| (*word).to_owned()).collect(),
        )
}

pub fn help_topic(arguments: &[String]) -> Option<Vec<String>> {
    if arguments.first().map(String::as_str) == Some(HELP_COMMAND) {
        let named: Vec<String> = arguments
            .iter()
            .skip(1)
            .filter(|token| !is_help_flag(token))
            .cloned()
            .collect();
        return Some(help_prefix(&named));
    }
    let before_separator = arguments
        .iter()
        .position(|token| token == SEPARATOR)
        .unwrap_or(arguments.len());
    let flag = arguments
        .iter()
        .take(before_separator)
        .position(|token| is_help_flag(token))?;
    Some(help_prefix(arguments.get(..flag)?))
}

fn is_maintenance(command: &Command) -> bool {
    command.session().is_none()
}

fn is_shared(option: CommonOption) -> bool {
    option.summary().is_some()
}

fn syntax_with(
    command: &Command,
    installed: Installed,
    shown: impl Fn(CommonOption) -> bool,
) -> String {
    std::iter::once(command.syntax_on(installed))
        .chain(
            command
                .accepted_common_options()
                .filter(|option| *option != CommonOption::Full && shown(*option))
                .map(|option| option.argument().usage()),
        )
        .collect::<Vec<_>>()
        .join(" ")
}

fn accepted_syntax(command: &Command, installed: Installed) -> String {
    syntax_with(command, installed, |_| true)
}

fn listed_syntax(command: &Command, installed: Installed) -> String {
    syntax_with(command, installed, |option| !is_shared(option))
}

fn distinct(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = Vec::new();
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    seen
}

fn shared_option_lines(listed: &[&Command]) -> Vec<String> {
    let paths = distinct(listed.iter().map(|command| command.path.join(" ")));
    CommonOption::ALL
        .iter()
        .filter_map(|option| {
            let summary = option.summary()?;
            let lacking = distinct(
                listed
                    .iter()
                    .filter(|command| !command.accepts(*option))
                    .map(|command| command.path.join(" ")),
            );
            if lacking.len() == paths.len() {
                return None;
            }
            let usage = match option.argument().shape {
                Shape::Named { flag, metavar, .. } => format!("{flag} {metavar}"),
                Shape::Switch { flag, .. } => flag.to_owned(),
                Shape::Positional { .. } | Shape::Repeated { .. } => return None,
            };
            let mut line = format!("  {usage}  {summary}");
            if !lacking.is_empty() {
                line.push_str(&format!(" Not on {}.", lacking.join(", ")));
            }
            Some(line)
        })
        .collect()
}

fn is_maintenance_root(root: &str) -> bool {
    commands().any(|command| is_maintenance(command) && command.path.first() == Some(&root))
}

fn under(path: &[String], maintenance: bool) -> impl Iterator<Item = &'static Command> {
    commands().filter(move |command| {
        is_maintenance(command) == maintenance
            && command.path.len() >= path.len()
            && command
                .path
                .iter()
                .zip(path)
                .all(|(word, token)| word == token)
    })
}

fn listed(path: &[String], maintenance: bool, installed: Installed) -> Vec<&'static Command> {
    under(path, maintenance)
        .filter(|command| command.runs_on().available(installed))
        .collect()
}

fn engine_names(engines: impl IntoIterator<Item = Engine>) -> String {
    engines
        .into_iter()
        .map(Engine::name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn tab_kind_lines(listed: &[&Command], installed: Installed) -> Vec<String> {
    if !installed.has_lab_engine() {
        return Vec::new();
    }
    let served = |engine: Engine| {
        distinct(
            listed
                .iter()
                .filter(|command| command.operation.served_by(engine))
                .map(|command| command.path.join(" ")),
        )
    };
    let on_tabs = distinct(installed.engines().flat_map(served));
    let mut groups: Vec<(TabKind, Vec<String>, Vec<Engine>)> = Vec::new();
    for engine in installed.engines() {
        let served = served(engine);
        match groups
            .iter_mut()
            .find(|(kind, paths, _)| *kind == engine.kind() && *paths == served)
        {
            Some((_, _, engines)) => engines.push(engine),
            None => groups.push((engine.kind(), served, vec![engine])),
        }
    }
    let mut lines = vec![String::new(), "Tab kinds:".to_owned()];
    for (kind, served, engines) in groups {
        let lacking: Vec<&str> = on_tabs
            .iter()
            .filter(|path| !served.contains(path))
            .map(String::as_str)
            .collect();
        let commands = match lacking.as_slice() {
            [] => "every command".to_owned(),
            lacking if lacking.len() < served.len() => {
                format!("every command but {}", lacking.join(", "))
            }
            _ => format!("only {}", served.join(", ")),
        };
        lines.push(format!(
            "  {} ({}): {commands}",
            kind.name(),
            engine_names(engines)
        ));
    }
    lines
}

fn serving_engines(command: &Command, installed: Installed) -> Vec<Engine> {
    installed
        .engines()
        .filter(|engine| command.operation.served_by(*engine))
        .collect()
}

fn tab_kind_note(command: &Command, installed: Installed) -> Option<String> {
    if !installed.has_lab_engine() {
        return None;
    }
    let runs_on = command.runs_on();
    let serving = serving_engines(command, installed);
    let served_kinds: Vec<TabKind> = TabKind::ALL
        .iter()
        .copied()
        .filter(|kind| serving.iter().any(|engine| engine.kind() == *kind))
        .collect();
    let mut sentences = Vec::new();
    if let [kind] = served_kinds.as_slice() {
        let engines = engine_names(serving.iter().copied());
        let mut sentence = match runs_on.tab {
            TabUse::OwnTabs(_) => format!("Uses its own {} tabs ({engines})", kind.name()),
            TabUse::Opens(_) => format!("Opens a {} tab ({engines})", kind.name()),
            TabUse::NoTab | TabUse::Existing(_) => {
                format!("Only on {} tabs ({engines})", kind.name())
            }
        };
        if let Some(other) = runs_on
            .elsewhere
            .map(Operation::command)
            .filter(|other| other.runs_on().available(installed))
        {
            sentence.push_str(&format!(
                "; for a {} tab, run {}",
                kinds(other.runs_on().tab.kinds()),
                other.syntax_on(installed)
            ));
        }
        sentences.push(format!("{sentence}."));
    }
    let lacking: Vec<Engine> = installed
        .engines()
        .filter(|engine| !serving.contains(engine) && served_kinds.contains(&engine.kind()))
        .collect();
    if !lacking.is_empty() {
        sentences.push(format!("Not on {} tabs.", engine_names(lacking)));
    }
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

fn render(path: &[String], maintenance: bool, listed: &[&Command], installed: Installed) -> String {
    let usage = if path.is_empty() {
        "  betake COMMAND [ARGS] [OPTIONS]".to_owned()
    } else {
        format!("  betake {} COMMAND [ARGS] [OPTIONS]", path.join(" "))
    };
    let heading = if maintenance {
        "Maintenance commands:"
    } else {
        "Commands:"
    };
    let mut lines = vec![
        "Usage:".to_owned(),
        usage,
        format!("  {HELP_SYNTAX}"),
        String::new(),
        heading.to_owned(),
    ];
    for command in listed {
        let syntax = if maintenance {
            accepted_syntax(command, installed)
        } else {
            listed_syntax(command, installed)
        };
        lines.push(format!("  {syntax}"));
        lines.push(format!("      {}", command.summary));
        if let Some(details) = command.details
            && command.path.len() == path.len()
        {
            lines.push(format!("      {details}"));
        }
        if !path.is_empty()
            && let Some(note) = tab_kind_note(command, installed)
        {
            lines.push(format!("      {note}"));
        }
    }
    if !maintenance && path.is_empty() {
        lines.extend(tab_kind_lines(listed, installed));
    }
    if !maintenance {
        lines.push(String::new());
        lines.push("Options:".to_owned());
        lines.extend(shared_option_lines(listed));
        lines.push(String::new());
        lines.push("Durations use ms, s, m, or h units.".to_owned());
    }
    lines.join("\n") + "\n"
}

pub fn render_help(path: &[String], installed: Installed) -> Result<String, UsageError> {
    if let [only] = path
        && let Some(text) = local_help(only)
    {
        return Ok(text.to_owned());
    }
    let maintenance = path.first().is_some_and(|root| is_maintenance_root(root));
    let listed = listed(path, maintenance, installed);
    if listed.is_empty() {
        return Err(under(path, maintenance)
            .find_map(|command| unavailable(command, installed))
            .unwrap_or_else(|| UsageError::UnknownHelpTopic(path.join(" "))));
    }
    Ok(render(path, maintenance, &listed, installed))
}

pub fn render_overview(installed: Installed) -> String {
    render(&[], false, &listed(&[], false, installed), installed)
}
