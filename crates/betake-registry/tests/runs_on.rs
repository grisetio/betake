use std::collections::BTreeSet;
use std::ffi::OsString;

use betake_registry::{
    Component, Engine, Installed, LAB_TAB_OPERATIONS, Missing, Operation, TabKind, TabUse,
    commands, dump,
};

const CHROME_VARIABLE: &str = "BETAKE_CHROME_FOR_TESTING_DIR";
const WEBKIT_VARIABLE: &str = "BETAKE_WEBKIT_DIR";
const LIGHTHOUSE_VARIABLE: &str = "BETAKE_LIGHTHOUSE_DIR";

const SHARED: &str = "existing signed-in lab";

type Declaration = (
    &'static str,
    String,
    Vec<&'static str>,
    Vec<Component>,
    Option<&'static str>,
);

const DECLARATIONS: &[(&str, &str, &[&str], Option<&str>)] = &[
    ("web.search", "own signed-in", &["core", "observe"], None),
    ("web.fetch", "own signed-in", &["core", "observe"], None),
    ("page.open", SHARED, &["core"], None),
    ("page.back", SHARED, &["core"], None),
    ("page.forward", SHARED, &["core"], None),
    ("page.reload", SHARED, &["core"], None),
    ("page.read", SHARED, &["observe"], None),
    ("page.snapshot", SHARED, &["observe"], None),
    ("page.look", SHARED, &["observe", "view"], None),
    ("page.match", SHARED, &["view"], None),
    ("page.measure", SHARED, &["view"], None),
    ("page.orient", SHARED, &["view"], None),
    ("page.save", SHARED, &["observe", "page_data"], None),
    ("page.data", SHARED, &["page_data"], None),
    ("page.find_role", SHARED, &["observe"], None),
    ("page.find_label", SHARED, &["observe"], None),
    ("page.find_text", SHARED, &["observe"], None),
    ("page.click", SHARED, &["observe", "input"], None),
    ("page.hover", SHARED, &["observe", "input"], None),
    ("page.check", SHARED, &["observe", "input"], None),
    ("page.uncheck", SHARED, &["observe", "input"], None),
    ("page.fill", SHARED, &["observe", "input"], None),
    (
        "page.fill_secret",
        "existing signed-in",
        &["observe", "input", "credentials"],
        None,
    ),
    (
        "page.capture_secret",
        "existing signed-in",
        &["observe", "input", "credentials"],
        None,
    ),
    (
        "page.capture_reveal",
        "existing signed-in",
        &["observe", "input", "credentials"],
        None,
    ),
    (
        "page.capture_end",
        "existing signed-in",
        &["observe", "input", "credentials"],
        None,
    ),
    ("page.type", SHARED, &["observe", "input"], None),
    ("page.press", SHARED, &["observe", "input"], None),
    ("page.drag", SHARED, &["observe", "input"], None),
    ("page.select", SHARED, &["observe", "input"], None),
    ("page.scroll", SHARED, &["observe", "input"], None),
    ("page.upload", SHARED, &["observe", "uploads"], None),
    ("dialog.accept", SHARED, &["dialogs"], None),
    ("dialog.dismiss", SHARED, &["dialogs"], None),
    ("page.wait_ref", SHARED, &["observe"], None),
    ("page.wait_url", SHARED, &["observe"], None),
    ("page.wait_text", SHARED, &["observe"], None),
    ("page.wait_idle", SHARED, &["observe"], None),
    ("page.wait_download", SHARED, &["downloads"], None),
    ("page.get_url", SHARED, &["core"], None),
    ("page.get_title", SHARED, &["core"], None),
    ("page.get_text", SHARED, &["observe"], None),
    ("page.get_value", SHARED, &["observe"], None),
    ("page.get_attribute", SHARED, &["observe"], None),
    ("tab.list", "no tab", &[], None),
    ("tab.new", "opens signed-in", &["core"], Some("lab.open")),
    ("tab.select", SHARED, &[], None),
    ("tab.close", SHARED, &["core"], None),
    (
        "tab.handoff",
        "existing signed-in",
        &["encoded_stream", "handoff_input"],
        None,
    ),
    ("tab.take_back", "existing signed-in", &[], None),
    ("lab.open", "opens lab", &["core"], Some("tab.new")),
    ("logs.list", "no tab", &[], None),
    ("logs.export", "no tab", &[], None),
    ("request.status", "no tab", &[], None),
    ("detection.report", "no tab", &[], None),
    ("usage.report", "no tab", &[], None),
    ("machine.setup", "no tab", &[], None),
    ("view.setup", "no tab", &[], None),
    ("view.status", "no tab", &[], None),
    ("security.status", "no tab", &[], None),
    ("diagnostics.capture.start", "no tab", &[], None),
    ("diagnostics.capture.status", "no tab", &[], None),
    ("diagnostics.capture.stop", "no tab", &[], None),
    ("diagnostics.capture.purge", "no tab", &[], None),
];

fn kinds(kinds: &[TabKind]) -> String {
    kinds
        .iter()
        .map(|kind| kind.name())
        .collect::<Vec<_>>()
        .join(" ")
}

fn described(tab: TabUse) -> String {
    match tab {
        TabUse::NoTab => "no tab".to_owned(),
        TabUse::OwnTabs(kind) => format!("own {}", kind.name()),
        TabUse::Existing(existing) => format!("existing {}", kinds(existing)),
        TabUse::Opens(kind) => format!("opens {}", kind.name()),
    }
}

fn environment(variables: &[&str]) -> Installed {
    Installed::from_variables(|name| {
        variables
            .contains(&name)
            .then(|| OsString::from("/nix/store/engine"))
    })
}

fn installations() -> [(&'static str, Installed); 3] {
    [
        ("no lab engine", environment(&[])),
        ("chrome", environment(&[CHROME_VARIABLE])),
        (
            "chrome and webkit",
            environment(&[CHROME_VARIABLE, WEBKIT_VARIABLE]),
        ),
    ]
}

fn capabilities(engine: Engine) -> Vec<&'static str> {
    engine
        .capabilities()
        .iter()
        .map(|capability| capability.as_str())
        .collect()
}

#[test]
fn every_operation_declares_its_tabs_needs_components_and_counterpart() {
    let declared: Vec<Declaration> = Operation::ALL
        .iter()
        .map(|operation| {
            let runs_on = operation.runs_on();
            (
                operation.name(),
                described(runs_on.tab),
                runs_on.needs.iter().map(|need| need.as_str()).collect(),
                runs_on.requires.to_vec(),
                runs_on.elsewhere.map(Operation::name),
            )
        })
        .collect();
    let expected: Vec<Declaration> = DECLARATIONS
        .iter()
        .map(|(operation, tab, needs, elsewhere)| {
            (
                *operation,
                (*tab).to_owned(),
                needs.to_vec(),
                Vec::new(),
                *elsewhere,
            )
        })
        .collect();
    assert_eq!(expected, declared);
}

#[test]
fn a_counterpart_does_the_job_on_the_other_kind_and_names_the_command_back() {
    for operation in Operation::ALL {
        let Some(elsewhere) = operation.runs_on().elsewhere else {
            continue;
        };
        assert_eq!(
            Some(*operation),
            elsewhere.runs_on().elsewhere,
            "{operation:?}"
        );
        let here: BTreeSet<TabKind> = operation.runs_on().tab.kinds().iter().copied().collect();
        let there: BTreeSet<TabKind> = elsewhere.runs_on().tab.kinds().iter().copied().collect();
        assert_eq!(1, here.len(), "{operation:?}");
        assert!(here.is_disjoint(&there), "{operation:?}");
    }
}

#[test]
fn each_engine_has_its_kind_and_its_static_capabilities() {
    assert_eq!(TabKind::SignedIn, Engine::FirefoxPatched.kind());
    assert_eq!(TabKind::Lab, Engine::ChromeForTesting.kind());
    assert_eq!(TabKind::Lab, Engine::WebKit.kind());
    assert_eq!(
        vec![
            "core",
            "observe",
            "page_script",
            "page_data",
            "page_signals",
            "page_activity",
            "view",
            "input",
            "uploads",
            "dialogs",
            "downloads",
            "frame_stream",
            "encoded_stream",
            "handoff_input",
            "window",
            "private_jars",
            "serial_input",
            "credentials",
            "cookies"
        ],
        capabilities(Engine::FirefoxPatched)
    );
    assert_eq!(
        vec![
            "core",
            "observe",
            "page_script",
            "page_data",
            "page_activity",
            "view",
            "input",
            "uploads",
            "dialogs",
            "downloads",
            "frame_stream",
            "window",
            "credentials",
            "cookies"
        ],
        capabilities(Engine::ChromeForTesting)
    );
    assert_eq!(
        vec![
            "core",
            "observe",
            "page_script",
            "view",
            "input",
            "uploads",
            "dialogs",
            "downloads",
            "window"
        ],
        capabilities(Engine::WebKit)
    );
}

#[test]
fn components_are_read_from_their_variables_and_the_signed_in_engine_is_always_installed() {
    let names = |installed: Installed| -> Vec<&str> {
        Component::ALL
            .iter()
            .filter(|component| installed.contains(**component))
            .map(|component| component.name())
            .collect()
    };
    assert_eq!(vec!["firefox"], names(environment(&[])));
    assert_eq!(Installed::SIGNED_IN, environment(&[]));
    assert_eq!(
        vec!["firefox", "chrome"],
        names(environment(&[CHROME_VARIABLE]))
    );
    assert_eq!(
        vec!["firefox", "webkit"],
        names(environment(&[WEBKIT_VARIABLE]))
    );
    assert_eq!(
        vec!["firefox", "chrome", "webkit", "lighthouse"],
        names(environment(&[
            CHROME_VARIABLE,
            WEBKIT_VARIABLE,
            LIGHTHOUSE_VARIABLE
        ]))
    );
    assert_eq!(
        Installed::SIGNED_IN,
        Installed::from_variables(|_| Some(OsString::new()))
    );
    assert_eq!(
        vec![
            None,
            Some(CHROME_VARIABLE),
            Some(WEBKIT_VARIABLE),
            Some(LIGHTHOUSE_VARIABLE)
        ],
        Component::ALL
            .iter()
            .map(|component| component.variable())
            .collect::<Vec<_>>()
    );
}

#[test]
fn only_lab_open_depends_on_the_installation() {
    for (installation, installed) in installations() {
        let available: Vec<&str> = commands()
            .filter(|command| command.runs_on().available(installed))
            .map(|command| command.operation.name())
            .collect();
        let mut expected: Vec<&str> = Operation::ALL
            .iter()
            .map(|operation| operation.name())
            .collect();
        if !installed.has_lab_engine() {
            expected.retain(|operation| *operation != "lab.open");
        }
        assert_eq!(expected, available, "{installation}");
    }
}

#[test]
fn lab_open_offers_the_installed_lab_engines() {
    let offered = |installed: Installed| -> Vec<&str> {
        Operation::LabOpen
            .command()
            .offered_engines(installed)
            .map(Engine::name)
            .collect()
    };
    let [none, chrome, both] = installations().map(|(_, installed)| offered(installed));
    assert_eq!(Vec::<&str>::new(), none);
    assert_eq!(vec!["chrome"], chrome);
    assert_eq!(vec!["chrome", "webkit"], both);
    assert_eq!(
        Some(Missing::Engine(&[TabKind::Lab])),
        Operation::LabOpen.runs_on().missing(Installed::SIGNED_IN)
    );
    assert_eq!(
        None,
        Operation::LabOpen
            .runs_on()
            .missing(environment(&[WEBKIT_VARIABLE]))
    );
}

#[test]
fn a_shared_command_runs_on_each_engine_that_has_what_it_needs() {
    let engines = |operation: Operation| -> Vec<&str> {
        operation
            .runs_on()
            .engines(environment(&[CHROME_VARIABLE, WEBKIT_VARIABLE]))
            .map(Engine::name)
            .collect()
    };
    assert_eq!(
        vec!["firefox", "chrome", "webkit"],
        engines(Operation::PageRead)
    );
    assert_eq!(vec!["firefox", "chrome"], engines(Operation::PageData));
    assert_eq!(vec!["firefox"], engines(Operation::WebSearch));
    assert_eq!(vec!["firefox"], engines(Operation::TabHandoff));
    assert_eq!(Vec::<&str>::new(), engines(Operation::LogsList));
}

#[test]
fn a_lab_engine_serves_only_what_lab_tabs_have_built() {
    let served = |engine: Engine| -> Vec<&str> {
        Operation::ALL
            .iter()
            .filter(|operation| operation.served_by(engine))
            .map(|operation| operation.name())
            .collect()
    };
    let lab = vec![
        "page.open",
        "page.back",
        "page.forward",
        "page.reload",
        "page.get_url",
        "page.get_title",
        "tab.select",
        "tab.close",
        "lab.open",
    ];
    assert_eq!(lab, served(Engine::ChromeForTesting));
    assert_eq!(lab, served(Engine::WebKit));
    let signed_in: Vec<&str> = Operation::ALL
        .iter()
        .filter(|operation| operation.runs_on().runs_on(Engine::FirefoxPatched))
        .map(|operation| operation.name())
        .collect();
    assert_eq!(signed_in, served(Engine::FirefoxPatched));
    let mut on_existing_lab_tabs: Vec<&str> = LAB_TAB_OPERATIONS
        .iter()
        .map(|operation| operation.name())
        .collect();
    on_existing_lab_tabs.sort_unstable();
    let mut expected = lab.clone();
    expected.retain(|operation| *operation != "lab.open");
    expected.sort_unstable();
    assert_eq!(expected, on_existing_lab_tabs);
}

#[test]
fn the_syntax_names_the_offered_engines() {
    let command = Operation::LabOpen.command();
    assert_eq!("betake lab open URL [--engine ENGINE]", command.syntax());
    let [none, chrome, both] = installations().map(|(_, installed)| command.syntax_on(installed));
    assert_eq!("betake lab open URL [--engine ENGINE]", none);
    assert_eq!("betake lab open URL [--engine chrome]", chrome);
    assert_eq!("betake lab open URL [--engine chrome|webkit]", both);
    for command in commands().filter(|command| command.operation != Operation::LabOpen) {
        for (installation, installed) in installations() {
            assert_eq!(
                command.syntax(),
                command.syntax_on(installed),
                "{installation}"
            );
        }
    }
}

#[test]
fn the_dump_leaves_out_commands_python_does_not_have() {
    assert!(!dump().contains("lab.open"));
}
