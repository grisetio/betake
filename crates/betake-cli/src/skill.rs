use betake_registry::{Engine, Installed, Operation};

use crate::help::render_overview;

pub const SKILL_NAME: &str = "betake";
pub const SKILL_DESCRIPTION: &str = "Use to search the internet, read pages, and act on sites that need the user's \
    accounts, and before you say what you can do on a site, including sign-ins, sign-ups, \
    verification codes, and bot checks; the user can take over a tab.";
pub const GUIDANCE: &str = "betake is a real browser in the background that keeps the accounts the user has \
    signed in to through it. A new profile has none, so expect a site to ask for a \
    sign-in and hand that step off. Other agents cannot see your tabs.\n\n\
    To look something up, search, then fetch the best results together in one call. Open \
    a page only to act on it.\n\n\
    Use --private to see what a signed-out visitor sees, or to keep a site away from the \
    user's accounts; private tabs share their own cookie jar, emptied when the last \
    closes. Private is not anonymous: sites still see the user's address and device and \
    can link the visit to them.\n\n\
    read shows the page as text with refs such as @e1 on its links, buttons, and form \
    controls, while find returns only matching elements, with refs; pass a ref to any \
    element command. Element actions report what they changed, so read again only for \
    content you have not seen. betake reports each download with the path of the saved \
    file, on the command that started it or as a late download on a later command. If an \
    action's download is not reported, run wait --download, not a folder listing, a wait \
    for text, or the action again.\n\n\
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
    A request decides the steps it implies; take them without asking. When a step needs \
    the person, such as a sign-in, a code sent to them, or a puzzle betake did not \
    clear, do all you can around it, then run handoff once, unasked. Give a REASON \
    naming all that is left for them, such as a password they choose. They can click, \
    type, and paste, but not use passkeys or browser pop-ups. Put its link in your reply \
    and end your turn; run takeback only after they reply.";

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

fn unsupported_engines(operation: Operation, installed: Installed) -> Vec<&'static str> {
    if !operation.runs_on().available(installed) {
        return Vec::new();
    }
    installed
        .engines()
        .filter(|engine| !operation.served_by(*engine))
        .map(Engine::name)
        .collect()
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
