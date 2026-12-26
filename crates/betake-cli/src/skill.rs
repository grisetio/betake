use betake_registry::{Engine, Installed, Operation, TabKind};

use crate::help::render_overview;

pub const SKILL_NAME: &str = "betake";
pub const SKILL_DESCRIPTION: &str = "Use to search the internet, read pages, and act on sites that need the user's \
    accounts, and before you say what you can do on a site, including sign-ins, sign-ups, \
    verification codes, capturing API tokens, and bot checks; the user can take over a tab.";
pub const GUIDANCE: &str = "betake is a real browser in the background that keeps the accounts the user has \
    signed in to through it. Other agents cannot see your tabs.\n\n\
    To look something up, search, then fetch the best results together in one call. Open \
    a page only to act on it.\n\n\
    Use --private to see what a signed-out visitor sees, or to keep a site away from the \
    user's accounts; private tabs share their own cookie jar, emptied when the last \
    closes. Private is not anonymous: sites still see the user's address and device and \
    can link the visit to them.\n\n\
    read shows the page as text with refs such as @e1 on its links, buttons, and form \
    controls, while find returns only matching elements, with refs; pass a ref to any \
    element command. When you know a control's role and name, give click, fill or select \
    --role and --name instead of a ref: it acts on the one element that matches, and \
    otherwise changes nothing and lists the refs to choose from. When a page is still \
    filling in, run wait --idle, never sleep, then read; data waits for its responses \
    itself. Element actions report what they changed, so read again only for content \
    you have not seen. betake prints the saved path on the command that started a \
    download or as a late download on a later command. Answer any open dialog first. If \
    the path is missing, run wait --download instead of repeating the action.\n\n\
    When meaning is visual, such as canvases, charts, colours, layout, or controls \
    without names, run look first and view the image it saves. When an exact number \
    matters and the image does not show it, run data: charts and configurators often \
    draw from JSON. Skip data when the image already answered. To keep or inspect a \
    picture itself, save its ref.\n\n\
    Points are pixels of the latest look's image, as each look says; use them only for \
    what no ref reaches, from a look taken since the page last changed. To read or hit \
    small detail, look --region with a box in plain-look pixels and point in the \
    enlarged image; regions need no plain look between them. The page's own widgets and \
    custom controls, such as sliders, croppers, configurators, and maps, take more. To \
    line something up, drag --hold, check, correct with drag --by --hold, then drag \
    --release. Calibrate a control that may not move one to one with drag --measure. To \
    choose where a part fits among similar places, match the part and look again at \
    close scores, with --loose for copies shown turned, resized or recoloured. To turn a \
    round part to fit its surroundings, orient it in a plain look. help COMMAND says \
    more.\n\n\
    betake dismisses cookie banners, waits out automatic bot checks, and answers \
    single-click ones itself. A puzzle it does not clear ends the command with \
    challenge_needs_human: give it to the person with handoff and never try it \
    yourself, because a failed attempt puts the user's account at risk. Each page load \
    can still trip a check, so get what you need from a page you already fetched, with \
    another --find, before loading more from that site. Read every command's output whole, never through \
    2>/dev/null, tail or head: one that fails or warns prints why and what to run next \
    together, and any can carry a late download. On a security_update_pending warning, \
    tell the user a browser update is pending and keep going. Never retry a site that \
    blocked or challenged you before it reopens.\n\n\
    Before clicking a button that creates or reveals an API token, key, or recovery \
    secret, run capture reveal @REF instead of click, and do not hand off just because \
    a secret is about to appear. capture reveal checks latch, hides the tab's output, \
    clicks once, and lists safe candidates without showing any secret. Then run capture \
    @REF on the token element or its Copy button to send the value straight to latch, \
    and run capture end when you are done with the page. When a sign-up needs a new \
    password, username, or email alias, run latch generate login first and fill the \
    form with fill --secret instead of inventing a password in context or handing off.\n\n\
    Take every step a request implies without asking, including sign-ins with fill \
    --secret and checks across other tabs or accounts. Probe what your tools and \
    accounts can reach before stopping; hand off only on a proven blocker (an uncleared \
    puzzle, an unreachable code or secret, or an open choice). Do all you can around it, \
    then run handoff once, unasked, with a REASON naming what is left. They can click, \
    type, and paste, not use passkeys or browser pop-ups. Share the link, end your turn, \
    and run takeback only after they reply.";

const QUALIFIED: &[(Operation, &str)] = &[
    (Operation::PageData, "run data"),
    (Operation::PageSave, "save its ref"),
    (Operation::TabHandoff, "run handoff once, unasked"),
    (Operation::TabTakeBack, "run takeback only after they reply"),
];

fn either(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [first, second] => format!("{first} or {second}"),
        [rest @ .., last] => format!("{}, or {last}", rest.join(", ")),
    }
}

fn engines_not_serving(engines: &[Engine], serves: impl Fn(Engine) -> bool) -> Vec<&'static str> {
    let on_a_lab_tab = engines
        .iter()
        .any(|engine| engine.kind() == TabKind::Lab && serves(*engine));
    if !on_a_lab_tab {
        return Vec::new();
    }
    engines
        .iter()
        .filter(|engine| !serves(**engine))
        .map(|engine| engine.name())
        .collect()
}

fn unsupported_engines(operation: Operation, installed: Installed) -> Vec<&'static str> {
    if !operation.runs_on().available(installed) {
        return Vec::new();
    }
    let engines: Vec<Engine> = installed.engines().collect();
    engines_not_serving(&engines, |engine| operation.served_by(engine))
}

fn guidance(installed: Installed) -> String {
    if !installed.has_lab_engine() {
        return GUIDANCE.to_owned();
    }
    let mut guidance = GUIDANCE.to_owned();
    for (operation, phrase) in QUALIFIED {
        let unsupported = unsupported_engines(*operation, installed);
        if !unsupported.is_empty() {
            guidance = guidance.replacen(
                phrase,
                &format!("{phrase} (not on a {} tab)", either(&unsupported)),
                1,
            );
        }
    }
    let lab_open = Operation::LabOpen.command().path.join(" ");
    guidance.push_str(&format!(
        "\n\nLab tabs, from {lab_open}, are not signed in and run only the commands Tab kinds lists for them."
    ));
    guidance
}

pub fn render_skill(installed: Installed) -> String {
    let help = render_overview(installed);
    let guidance = guidance(installed);
    format!(
        "---\nname: {SKILL_NAME}\ndescription: {SKILL_DESCRIPTION}\n---\n\n# Betake\n\n{guidance}\n\n```text\n{help}```\n"
    )
}

#[cfg(test)]
mod tests {
    use betake_registry::Engine;

    use super::{GUIDANCE, QUALIFIED, engines_not_serving};

    #[test]
    fn each_qualified_phrase_appears_once_in_the_guidance() {
        for (_, phrase) in QUALIFIED {
            assert_eq!(1, GUIDANCE.matches(phrase).count(), "{phrase}");
        }
    }

    #[test]
    fn an_operation_no_lab_engine_serves_is_not_qualified() {
        assert!(
            engines_not_serving(Engine::ALL, |engine| engine == Engine::FirefoxPatched).is_empty()
        );
        assert!(engines_not_serving(Engine::ALL, |_| false).is_empty());
    }

    #[test]
    fn an_operation_some_lab_engine_serves_names_the_engines_that_do_not() {
        assert_eq!(
            vec!["webkit"],
            engines_not_serving(Engine::ALL, |engine| engine != Engine::WebKit)
        );
        assert_eq!(
            vec!["firefox", "chrome"],
            engines_not_serving(Engine::ALL, |engine| engine == Engine::WebKit)
        );
        assert!(engines_not_serving(Engine::ALL, |_| true).is_empty());
    }
}
