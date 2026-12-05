use std::ffi::OsString;
use std::io;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use betake_cli::{GUIDANCE, SKILL_DESCRIPTION, parse_command, render_skill};
use betake_protocol::Value;
use betake_registry::{Installed, Operation, RECOVERY_RULES, RecoveryTag, error_recovery_tags};

const CHROME_VARIABLE: &str = "BETAKE_CHROME_FOR_TESTING_DIR";
const WEBKIT_VARIABLE: &str = "BETAKE_WEBKIT_DIR";
const SOCKET_VARIABLE: &str = "BETAKE_SOCKET_PATH";
const NO_LAB_ENGINE: &[&str] = &[];
const CHROME: &[&str] = &[CHROME_VARIABLE];
const CHROME_AND_WEBKIT: &[&str] = &[CHROME_VARIABLE, WEBKIT_VARIABLE];
const TAKEBACK_SUMMARY: &str = "how its handoff ended.\n";
const OPTIONS_HEADING: &str = "\nOptions:\n";
const LAB_OPEN_SUMMARY: &str = "      Open an HTTP or HTTPS URL of the user's own site, such as localhost, in a new current lab tab: a stock browser without the user's accounts that reaches only those sites.\n";
const TAB_SELECT_SYNTAX: &str = "  betake tab select TAB_ID\n";
const ONLY_SIGNED_IN: &str = "Only on signed-in tabs (firefox).";
const OWN_SIGNED_IN: &str = "Uses its own signed-in tabs (firefox).";
const UNCLEARED_PUZZLE: &str = "A puzzle it does not clear ends the command with challenge_needs_human: give it to the person with handoff and never try it yourself";
const PUZZLE_HANDOFF: &str =
    "or a puzzle betake did not clear, do all you can around it, then run handoff once, unasked";
const PENDING_UPDATE: &str = "On a security_update_pending warning, tell the user a browser update is pending and keep going.";
const NEW_PROFILE: &str =
    "A new profile has none, so expect a site to ask for a sign-in and hand that step off.";
const PAGE_WIDGETS: &str = "The page's own widgets and custom controls, such as sliders, croppers, configurators, and maps, take more.";
const VISUAL_COMMANDS: &[&str] = &["drag", "match", "orient"];
const CHALLENGE_WORDS: &[&str] = &["challenge", "puzzle", "bot check", "captcha"];
const ACCOUNT_FLOWS: &[&str] = &["sign-ins", "sign-ups", "verification codes", "bot checks"];
const NOT_INSTALLED: &str = "betake: error: lab open needs a lab engine, which this installation does not have; on a signed-in tab, run betake tab new [URL] [--private]\n";

struct Broker {
    listener: UnixListener,
    path: PathBuf,
}

impl Broker {
    fn listen(test: &str) -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("betake-{}-{test}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, path })
    }

    fn was_contacted(&self) -> bool {
        self.listener.accept().is_ok()
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn checked_in_skill() -> io::Result<String> {
    std::fs::read_to_string(root().join("boundary/cli/skill.md"))
}

fn checked_in_help() -> Option<String> {
    let skill = checked_in_skill().ok()?;
    let (_, block) = skill.split_once("```text\n")?;
    let (help, _) = block.rsplit_once("```")?;
    Some(help.to_owned())
}

fn installed(variables: &[&str]) -> Installed {
    Installed::from_variables(|name| {
        variables
            .contains(&name)
            .then(|| OsString::from("/nix/store/engine"))
    })
}

fn run(
    program: &str,
    arguments: &[&str],
    variables: &[&str],
    broker: &Broker,
) -> io::Result<Output> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .env_clear()
        .env(SOCKET_VARIABLE, &broker.path)
        .stdin(Stdio::null());
    for variable in variables {
        command.env(variable, "/nix/store/engine");
    }
    command.output()
}

fn betake(arguments: &[&str], variables: &[&str], broker: &Broker) -> io::Result<Output> {
    run(env!("CARGO_BIN_EXE_betake"), arguments, variables, broker)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn help_with_lab(engines: &str, lines: &[&str]) -> Option<String> {
    let lab_open = format!("  betake lab open URL [--engine {engines}]\n{LAB_OPEN_SUMMARY}");
    let mut tab_kinds = String::from("\nTab kinds:\n");
    for line in lines {
        tab_kinds.push_str(&format!("  {line}\n"));
    }
    Some(
        checked_in_help()?
            .replacen(
                TAKEBACK_SUMMARY,
                &format!("{TAKEBACK_SUMMARY}{lab_open}"),
                1,
            )
            .replacen(OPTIONS_HEADING, &format!("{tab_kinds}{OPTIONS_HEADING}"), 1),
    )
}

fn expected_help(variables: &[&str]) -> Option<String> {
    match variables.len() {
        0 => checked_in_help(),
        1 => help_with_lab(
            "chrome",
            &[
                "signed-in (firefox): every command but lab open",
                "lab (chrome): only open, back, forward, reload, get url, get title, tab select, tab close, lab open",
            ],
        ),
        _ => help_with_lab(
            "chrome|webkit",
            &[
                "signed-in (firefox): every command but lab open",
                "lab (chrome, webkit): only open, back, forward, reload, get url, get title, tab select, tab close, lab open",
            ],
        ),
    }
}

#[test]
fn help_lists_exactly_the_available_commands_and_engines() {
    let broker = Broker::listen("help").unwrap();
    for variables in [NO_LAB_ENGINE, CHROME, CHROME_AND_WEBKIT] {
        let output = betake(&["help"], variables, &broker).unwrap();
        assert_eq!(Some(0), output.status.code(), "{variables:?}");
        assert_eq!("", text(&output.stderr), "{variables:?}");
        assert_eq!(
            expected_help(variables).unwrap(),
            text(&output.stdout),
            "{variables:?}"
        );
    }
    assert!(!broker.was_contacted());
}

fn recorded_help(case: &str) -> io::Result<String> {
    std::fs::read_to_string(root().join("boundary/cli/cases").join(case).join("stdout"))
}

struct HelpCase<'a> {
    arguments: &'a [&'a str],
    recorded: &'a str,
    next_entry: &'a str,
    chrome_note: Option<&'a str>,
    both_note: Option<&'a str>,
}

fn with_note(help: &str, next_entry: &str, note: Option<&str>) -> String {
    note.map_or_else(
        || help.to_owned(),
        |note| help.replacen(next_entry, &format!("      {note}\n{next_entry}"), 1),
    )
}

#[test]
fn command_help_names_the_tabs_a_command_runs_on_only_when_a_lab_engine_is_installed() {
    let broker = Broker::listen("command-help").unwrap();
    let tab_new = |engines: &str| {
        format!(
            "Opens a signed-in tab (firefox); for a lab tab, run betake lab open URL [--engine {engines}]."
        )
    };
    let chrome_tab_new = tab_new("chrome");
    let both_tab_new = tab_new("chrome|webkit");
    let cases = [
        HelpCase {
            arguments: &["help", "data"],
            recorded: "help-data",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(ONLY_SIGNED_IN),
            both_note: Some(ONLY_SIGNED_IN),
        },
        HelpCase {
            arguments: &["data", "--help"],
            recorded: "help-data",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(ONLY_SIGNED_IN),
            both_note: Some(ONLY_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "save"],
            recorded: "help-save",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(ONLY_SIGNED_IN),
            both_note: Some(ONLY_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "handoff"],
            recorded: "help-handoff",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(ONLY_SIGNED_IN),
            both_note: Some(ONLY_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "takeback"],
            recorded: "help-takeback",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(ONLY_SIGNED_IN),
            both_note: Some(ONLY_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "search"],
            recorded: "help-search",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(OWN_SIGNED_IN),
            both_note: Some(OWN_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "fetch"],
            recorded: "help-fetch",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(OWN_SIGNED_IN),
            both_note: Some(OWN_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "tab", "new"],
            recorded: "help-tab-new",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(&chrome_tab_new),
            both_note: Some(&both_tab_new),
        },
        HelpCase {
            arguments: &["help", "tab"],
            recorded: "help-tab",
            next_entry: TAB_SELECT_SYNTAX,
            chrome_note: Some(&chrome_tab_new),
            both_note: Some(&both_tab_new),
        },
        HelpCase {
            arguments: &["help", "read"],
            recorded: "help-read",
            next_entry: OPTIONS_HEADING,
            chrome_note: Some(ONLY_SIGNED_IN),
            both_note: Some(ONLY_SIGNED_IN),
        },
        HelpCase {
            arguments: &["help", "open"],
            recorded: "help-open",
            next_entry: OPTIONS_HEADING,
            chrome_note: None,
            both_note: None,
        },
    ];
    for case in cases {
        let recorded = recorded_help(case.recorded).unwrap();
        let arguments = case.arguments;
        for (variables, note) in [
            (NO_LAB_ENGINE, None),
            (CHROME, case.chrome_note),
            (CHROME_AND_WEBKIT, case.both_note),
        ] {
            let output = betake(arguments, variables, &broker).unwrap();
            assert_eq!(Some(0), output.status.code(), "{arguments:?} {variables:?}");
            assert_eq!("", text(&output.stderr), "{arguments:?} {variables:?}");
            assert_eq!(
                with_note(&recorded, case.next_entry, note),
                text(&output.stdout),
                "{arguments:?} {variables:?}"
            );
        }
    }
    let output = betake(&["help", "lab", "open"], CHROME_AND_WEBKIT, &broker).unwrap();
    assert_eq!(Some(0), output.status.code());
    assert!(
        text(&output.stdout).contains(&format!(
            "  betake lab open URL [--engine chrome|webkit]\n{LAB_OPEN_SUMMARY}      Opens a lab tab (chrome, webkit); for a signed-in tab, run betake tab new [URL] [--private].\n\nOptions:\n"
        )),
        "{}",
        text(&output.stdout)
    );
    assert!(!broker.was_contacted());
}

fn expected_guidance(variables: &[&str]) -> String {
    let lab_engines = match variables.len() {
        0 => return GUIDANCE.to_owned(),
        1 => "chrome",
        _ => "chrome or webkit",
    };
    let mut guidance = GUIDANCE.to_owned();
    for (phrase, rest) in [
        ("run data", ":"),
        ("save its ref", "."),
        ("run handoff once, unasked", "."),
        ("run takeback only after they reply", "."),
    ] {
        let plain = format!("{phrase}{rest}");
        assert_eq!(1, guidance.matches(&plain).count(), "{plain}");
        guidance = guidance.replacen(
            &plain,
            &format!("{phrase} (not on a {lab_engines} tab){rest}"),
            1,
        );
    }
    format!(
        "{guidance}\n\nLab tabs, from lab open, are not signed in and run only the commands Tab kinds lists for them."
    )
}

#[test]
fn the_skill_lists_exactly_the_available_commands_and_engines() {
    let broker = Broker::listen("skill").unwrap();
    for variables in [NO_LAB_ENGINE, CHROME, CHROME_AND_WEBKIT] {
        let expected = checked_in_skill()
            .unwrap()
            .replacen(
                &checked_in_help().unwrap(),
                &expected_help(variables).unwrap(),
                1,
            )
            .replacen(GUIDANCE, &expected_guidance(variables), 1);
        let output = run(env!("CARGO_BIN_EXE_betake-skill"), &[], variables, &broker).unwrap();
        assert_eq!(Some(0), output.status.code(), "{variables:?}");
        assert_eq!(expected, text(&output.stdout), "{variables:?}");
        assert_eq!(
            expected,
            render_skill(installed(variables)),
            "{variables:?}"
        );
    }
}

fn guidance_sentences(skill: &str) -> Option<Vec<String>> {
    let (_, body) = skill.split_once("# Betake\n\n")?;
    let (guidance, _) = body.split_once("```text\n")?;
    Some(
        guidance
            .split("\n\n")
            .flat_map(|paragraph| paragraph.split(". "))
            .map(str::to_lowercase)
            .collect(),
    )
}

fn names_command(sentence: &str, command: &str) -> bool {
    sentence
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| word == command)
}

#[test]
fn the_skill_gives_an_uncleared_puzzle_to_the_person_and_keeps_visual_commands_for_page_content() {
    for variables in [NO_LAB_ENGINE, CHROME, CHROME_AND_WEBKIT] {
        let skill = render_skill(installed(variables));
        for wording in [UNCLEARED_PUZZLE, PUZZLE_HANDOFF, PAGE_WIDGETS] {
            assert_eq!(1, skill.matches(wording).count(), "{wording}");
        }
        let visual: Vec<String> = guidance_sentences(&skill)
            .unwrap()
            .into_iter()
            .filter(|sentence| {
                VISUAL_COMMANDS
                    .iter()
                    .any(|command| names_command(sentence, command))
            })
            .collect();
        assert!(!visual.is_empty(), "{variables:?}");
        for sentence in visual {
            for word in CHALLENGE_WORDS {
                assert!(!sentence.contains(word), "{sentence}");
            }
        }
    }
    assert_eq!(
        &[RecoveryTag::HandOff],
        error_recovery_tags("challenge_needs_human", None)
    );
}

#[test]
fn the_skill_says_what_a_new_profile_and_a_pending_update_ask_of_the_agent() {
    let skill = render_skill(Installed::SIGNED_IN);
    for wording in [NEW_PROFILE, PENDING_UPDATE] {
        assert_eq!(1, skill.matches(wording).count(), "{wording}");
    }
    assert!(
        RECOVERY_RULES
            .iter()
            .any(|rule| rule.code == "security_update_pending")
    );
}

#[test]
fn the_skill_description_is_one_sentence_that_covers_account_flows() {
    for flow in ACCOUNT_FLOWS {
        assert!(SKILL_DESCRIPTION.contains(flow), "{flow}");
    }
    assert_eq!(
        Some(SKILL_DESCRIPTION.len() - 1),
        SKILL_DESCRIPTION.find('.')
    );
    assert!(
        render_skill(Installed::SIGNED_IN)
            .contains(&format!("\ndescription: {SKILL_DESCRIPTION}\n---\n"))
    );
}

#[test]
fn a_command_without_its_engine_is_refused_in_one_line_before_the_broker() {
    let broker = Broker::listen("refused").unwrap();
    let cases: &[(&[&str], &[&str], &str)] = &[
        (
            &["lab", "open", "http://localhost:8000/"],
            NO_LAB_ENGINE,
            NOT_INSTALLED,
        ),
        (&["lab", "open", "--help"], NO_LAB_ENGINE, NOT_INSTALLED),
        (&["help", "lab"], NO_LAB_ENGINE, NOT_INSTALLED),
        (
            &[
                "lab",
                "open",
                "http://localhost:8000/",
                "--engine",
                "webkit",
            ],
            CHROME,
            "betake: error: ENGINE must be one of: chrome\n",
        ),
        (
            &[
                "lab",
                "open",
                "http://localhost:8000/",
                "--engine",
                "firefox",
            ],
            CHROME_AND_WEBKIT,
            "betake: error: ENGINE must be one of: chrome, webkit\n",
        ),
    ];
    for (arguments, variables, refusal) in cases {
        let output = betake(arguments, variables, &broker).unwrap();
        assert_eq!(Some(2), output.status.code(), "{arguments:?}");
        assert_eq!("", text(&output.stdout), "{arguments:?}");
        assert_eq!(*refusal, text(&output.stderr), "{arguments:?}");
    }
    assert!(!broker.was_contacted());
}

#[test]
fn an_unknown_help_topic_stays_unknown() {
    let broker = Broker::listen("unknown").unwrap();
    for variables in [NO_LAB_ENGINE, CHROME_AND_WEBKIT] {
        let output = betake(&["help", "laboratory"], variables, &broker).unwrap();
        assert_eq!(Some(2), output.status.code());
        assert_eq!(
            "betake: error: unknown help topic: laboratory\n",
            text(&output.stderr)
        );
    }
}

#[test]
fn lab_open_sends_the_chosen_engine_or_the_first_installed_one() {
    let engine = |arguments: &[&str], variables: &[&str]| {
        let tokens: Vec<String> = arguments.iter().map(|token| (*token).to_owned()).collect();
        let parsed = parse_command(&tokens, installed(variables)).unwrap();
        assert_eq!(Operation::LabOpen, parsed.command.operation);
        let keys: Vec<String> = parsed
            .arguments
            .iter()
            .map(|(key, _)| key.to_string())
            .collect();
        assert_eq!(
            vec!["url", "engine", "timeout_ms", "queue_timeout_ms"],
            keys
        );
        match parsed.arguments.get("engine") {
            Some(Value::String(engine)) => engine.to_string(),
            other => panic!("expected an engine, found {other:?}"),
        }
    };
    let url = ["lab", "open", "http://localhost:8000/"];
    assert_eq!("chrome", engine(&url, CHROME));
    assert_eq!("chrome", engine(&url, CHROME_AND_WEBKIT));
    assert_eq!(
        "webkit",
        engine(
            &[
                "lab",
                "open",
                "http://localhost:8000/",
                "--engine",
                "webkit"
            ],
            CHROME_AND_WEBKIT
        )
    );
    assert_eq!("webkit", engine(&url, &[WEBKIT_VARIABLE]));
}
