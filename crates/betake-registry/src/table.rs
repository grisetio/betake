use crate::argument::{
    Argument, ArgumentName, CommonOption, Count, Milliseconds, Need, Shape, ValueType,
};
use crate::command::{
    AfterHandoff, Audience, Command, CommandKind, Gate, InputLane, OutputBound, PlainResult,
    Session, Timeout,
};
use crate::operation::Operation;
use crate::recovery::RecoveryTag;

const SESSION_OPTIONS: &[CommonOption] = &[
    CommonOption::Tab,
    CommonOption::Timeout,
    CommonOption::QueueTimeout,
    CommonOption::Json,
    CommonOption::Debug,
];
const NO_TAB_OPTIONS: &[CommonOption] = &[
    CommonOption::Timeout,
    CommonOption::QueueTimeout,
    CommonOption::Json,
    CommonOption::Debug,
];
const MAINTENANCE_OPTIONS: &[CommonOption] = NO_TAB_OPTIONS;
const STATUS_OPTIONS: &[CommonOption] = &[
    CommonOption::QueueTimeout,
    CommonOption::Json,
    CommonOption::Debug,
];
const LOG_LIST_OPTIONS: &[CommonOption] = &[
    CommonOption::Full,
    CommonOption::QueueTimeout,
    CommonOption::Json,
];
const LOG_EXPORT_OPTIONS: &[CommonOption] = &[CommonOption::Full, CommonOption::QueueTimeout];
const REPORT_OPTIONS: &[CommonOption] = &[
    CommonOption::Timeout,
    CommonOption::QueueTimeout,
    CommonOption::Json,
];

const fn count(value: u64) -> Option<Count> {
    Some(Count::of(value))
}

const fn milliseconds(value: u64) -> Option<Milliseconds> {
    Some(Milliseconds::of(value))
}

const fn positional(name: ArgumentName, metavar: &'static str, value: ValueType) -> Argument {
    Argument {
        name,
        shape: Shape::Positional {
            metavar,
            value,
            need: Need::Required,
        },
    }
}

const fn optional(name: ArgumentName, metavar: &'static str, value: ValueType) -> Argument {
    Argument {
        name,
        shape: Shape::Positional {
            metavar,
            value,
            need: Need::Optional,
        },
    }
}

const fn repeated(
    name: ArgumentName,
    metavar: &'static str,
    value: ValueType,
    max_items: u64,
) -> Argument {
    Argument {
        name,
        shape: Shape::Repeated {
            metavar,
            value,
            max_items: Count::of(max_items),
        },
    }
}

const fn option(
    name: ArgumentName,
    flag: &'static str,
    metavar: &'static str,
    value: ValueType,
) -> Argument {
    Argument {
        name,
        shape: Shape::Named {
            flag,
            metavar,
            value,
            need: Need::Optional,
        },
    }
}

const fn required_option(
    name: ArgumentName,
    flag: &'static str,
    metavar: &'static str,
    value: ValueType,
) -> Argument {
    Argument {
        name,
        shape: Shape::Named {
            flag,
            metavar,
            value,
            need: Need::Required,
        },
    }
}

const fn switch(name: ArgumentName, flag: &'static str) -> Argument {
    Argument {
        name,
        shape: Shape::Switch {
            flag,
            need: Need::Optional,
        },
    }
}

const fn required_switch(name: ArgumentName, flag: &'static str) -> Argument {
    Argument {
        name,
        shape: Shape::Switch {
            flag,
            need: Need::Required,
        },
    }
}

const REF: Argument = positional(ArgumentName::Ref, "@REF", ValueType::Ref);
const OPTIONAL_REF: Argument = optional(ArgumentName::Ref, "@REF", ValueType::Ref);
const FIND_LIMIT: Argument = option(
    ArgumentName::Limit,
    "--limit",
    "N",
    ValueType::PositiveInteger {
        maximum: Count::WIRE_LIMIT,
        default: count(100),
    },
);
const NAMED_ROLE: Argument = option(ArgumentName::Role, "--role", "ROLE", ValueType::Text);
const ELEMENT_NAME: Argument = option(ArgumentName::Name, "--name", "NAME", ValueType::Text);
const REF_OR_NAMED: &[&[ArgumentName]] = &[
    &[ArgumentName::Ref, ArgumentName::Role],
    &[ArgumentName::Ref, ArgumentName::Name],
];
const FIND_EXCLUSIVE: &[&[ArgumentName]] = &[&[ArgumentName::Full, ArgumentName::Limit]];
const LOG_ARGUMENTS: &[Argument] = &[
    switch(ArgumentName::Failed, "--failed"),
    option(
        ArgumentName::SinceMs,
        "--since",
        "DURATION",
        ValueType::Duration {
            maximum: Milliseconds::WIRE_LIMIT,
            default: None,
        },
    ),
    option(
        ArgumentName::Operation,
        "--operation",
        "OPERATION",
        ValueType::Identifier,
    ),
    option(
        ArgumentName::BeforeSequence,
        "--before",
        "SEQUENCE",
        ValueType::PositiveInteger {
            maximum: Count::WIRE_LIMIT,
            default: None,
        },
    ),
];

const VAULT_ITEM: Argument = option(ArgumentName::Item, "--item", "ITEM", ValueType::Text);
const VAULT_PURPOSE: Argument = option(ArgumentName::Purpose, "--purpose", "TEXT", ValueType::Text);
const SIGN_IN_DETAILS: &str = "The result is a status and never a username, password or \
    code: filled, needs_2fa/totp_missing, needs_approval with a request_id, denied, \
    origin_mismatch, unsafe_form, not_sign_in, ambiguous_item with each candidate's item ID and name for \
    --item, vault_locked or vault_unavailable; next says what to do. --purpose tells the user \
    why the agent needs the secret. Filled values read back as [REDACTED] and look shows \
    black boxes over the filled fields.";

const CAPTURE_DETAILS: &str = "capture @REF hands latch the secret that a revealed \
    element shows or that a Copy button writes to the clipboard; the result is a capture \
    ID, never the value. --via clipboard or --via dom forces one way, and --label names \
    the capture in latch. Before clicking a button that creates a secret only once, such \
    as Create Token, run capture reveal @REF: it checks latch, hides the tab's output, \
    clicks, and lists the candidates to capture. Bare capture rescans a blind tab or \
    retries a held capture once latch is unlocked or has a free slot; capture end leaves \
    blind mode. Use the secret with latch run --capture ID --stdin -- CMD or --env NAME \
    -- CMD, or keep it with latch capture save ID --name NAME.";

const BROWSER_RUNNING: &[Gate] = &[Gate::BrowserRunning];

const fn observing(after_handoff: AfterHandoff) -> Session {
    Session {
        after_handoff,
        input_lane: InputLane::NotRequired,
        gates: BROWSER_RUNNING,
        targets_existing_tab: false,
        recovery_tags: &[],
    }
}

const fn acting(after_handoff: AfterHandoff) -> Session {
    Session {
        targets_existing_tab: true,
        ..observing(after_handoff)
    }
}

const fn typing() -> Session {
    Session {
        input_lane: InputLane::Required,
        ..acting(AfterHandoff::NeedsRefOrView)
    }
}

const MODEL_DEFAULTS: Command = Command {
    operation: Operation::WebSearch,
    path: &[],
    summary: "",
    details: None,
    audience: Audience::Model(observing(AfterHandoff::Unguarded)),
    kind: CommandKind::Observation,
    arguments: &[],
    common_options: SESSION_OPTIONS,
    output_bound: OutputBound::Unbounded,
    plain_result: PlainResult::Nothing,
    timeout: None,
    exclusive: &[],
};

const MAINTENANCE_DEFAULTS: Command = Command {
    audience: Audience::Maintenance,
    common_options: MAINTENANCE_OPTIONS,
    ..MODEL_DEFAULTS
};

pub static COMMANDS: [Command; Operation::ALL.len()] = [
    Command {
        operation: Operation::WebSearch,
        path: &["search"],
        summary: "Search the web; lists title, URL, and snippet per result. \
            --private searches in a private tab.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::NoTab)),
        arguments: &[
            positional(ArgumentName::Query, "QUERY", ValueType::Text),
            option(
                ArgumentName::Limit,
                "--limit",
                "N",
                ValueType::PositiveInteger {
                    maximum: Count::of(20),
                    default: count(8),
                },
            ),
            switch(ArgumentName::Private, "--private"),
        ],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::SearchResults,
        timeout: Some(Timeout::of(60_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::WebFetch,
        path: &["fetch"],
        summary: "Read up to eight pages, four at a time; each returns at most 12 KB of \
            main content, all of them together at most 24 KB, and a page cut \
            short ends with the command that continues it. For specific facts, \
            --find PATTERN returns only the lines around those matching \
            PATTERN, a case-insensitive regular expression such as \
            'price|cost'; a page where no line matches returns only its size \
            and headings. --private reads through private tabs.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::NoTab)),
        details: Some(
            "Fetching a page again within 2 minutes, to continue or try another \
            pattern, reuses that load unless the session has since acted on a \
            page.",
        ),
        arguments: &[
            repeated(ArgumentName::Urls, "URL", ValueType::Url, 8),
            option(
                ArgumentName::FromByte,
                "--from",
                "N",
                ValueType::NonNegativeInteger {
                    maximum: Count::WIRE_LIMIT,
                },
            ),
            option(ArgumentName::Find, "--find", "PATTERN", ValueType::Text),
            switch(ArgumentName::Private, "--private"),
        ],
        common_options: &[
            CommonOption::Full,
            CommonOption::Timeout,
            CommonOption::QueueTimeout,
            CommonOption::Json,
            CommonOption::Debug,
        ],
        plain_result: PlainResult::FetchPages,
        timeout: Some(Timeout::of(90_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageOpen,
        path: &["open"],
        summary: "Open an HTTP or HTTPS URL in the current tab.",
        kind: CommandKind::Action,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::OpenUrl],
            ..acting(AfterHandoff::ReplacesPage)
        }),
        arguments: &[positional(ArgumentName::Url, "URL", ValueType::Url)],
        plain_result: PlainResult::Navigation,
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageBack,
        path: &["back"],
        summary: "Go back in the current tab.",
        kind: CommandKind::Action,
        audience: Audience::Model(acting(AfterHandoff::NeedsRefOrView)),
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageForward,
        path: &["forward"],
        summary: "Go forward in the current tab.",
        kind: CommandKind::Action,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::GoForward],
            ..acting(AfterHandoff::NeedsRefOrView)
        }),
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageReload,
        path: &["reload"],
        summary: "Reload the current tab.",
        kind: CommandKind::Action,
        audience: Audience::Model(acting(AfterHandoff::NeedsRefOrView)),
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageRead,
        path: &["read"],
        summary: "Read the page, a PDF, or a ref as text, with refs on its links, \
            buttons, form controls, and the named images and figures that save \
            keeps.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::FreshRead],
            ..observing(AfterHandoff::ShowsPage)
        }),
        arguments: &[OPTIONAL_REF],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageSnapshot,
        path: &["snapshot"],
        summary: "Show the accessibility tree of the page or a ref; -i keeps \
            interactive elements.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::FreshSnapshot, RecoveryTag::InteractiveSnapshot],
            ..observing(AfterHandoff::ShowsPage)
        }),
        arguments: &[switch(ArgumentName::Interactive, "-i"), OPTIONAL_REF],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageLook,
        path: &["look"],
        summary: "Save an image of the page or a ref, print its path, and list its \
            visible refs with boxes in its pixels. --region X,Y,W,H enlarges \
            that box of the latest plain look.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::FreshLook],
            ..observing(AfterHandoff::ShowsPage)
        }),
        details: Some(
            "A plain look, without --region, images the page or the ref and \
            sets the pixels that every later --region counts. A region box \
            always counts pixels of that plain look, even right after another \
            region, so move from one region to the next without looking again. \
            The image line names the space: the plain look, or the region's \
            box in the plain look and how many times the region image enlarges \
            it. Points given after a look count pixels of that look's image, \
            region or plain, until the next look. Looking keeps a held drag \
            held.",
        ),
        arguments: &[
            OPTIONAL_REF,
            option(ArgumentName::Region, "--region", "X,Y,W,H", ValueType::Box),
        ],
        plain_result: PlainResult::Image,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageMatch,
        path: &["match"],
        summary: "Rank where each box X,Y,W,H of the latest look reappears, by \
            outline not colour, within --in X,Y,W,H or the whole look; --loose \
            allows turned, resized or recoloured copies.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        details: Some(
            "Use it to pick which of several similar slots, gaps, tiles or \
            icons fits a part, or to find a repeated mark. Boxes count pixels \
            of the latest look of the page, region or plain. Matching compares \
            edges, so a part and its shadow, hole or outline match although \
            their colours differ; places mostly covering the box itself are \
            skipped. Scores run up to 1: a clear leader is a good answer, \
            close scores need a look. The offset from the box is how far the \
            part must travel in the look's pixels, which is the drag needed \
            only when the part follows the pointer one to one; otherwise \
            measure a known move first. --loose suits symbols, glyphs or icons \
            shown again turned, recoloured, or at 0.8 to 1.8 times their size, \
            as when a sample row asks for its symbols to be clicked in a \
            picture. Small symbols match far more reliably enlarged, so first \
            look --region over the sample row and the picture together. Then \
            box each sample on its own, snugly, never the whole row, and pass \
            the boxes in order with --in around the picture. It reports each \
            place's centre, turn and size against the box, best score first, \
            and how far it stands out from other places. With several boxes it \
            also names the best set of distinct places, one per box, in box \
            order. Lines or clutter crossing a symbol lower its score; look \
            again when the leaders are close.",
        ),
        arguments: &[
            repeated(ArgumentName::Boxes, "X,Y,W,H", ValueType::Box, 6),
            option(ArgumentName::Within, "--in", "X,Y,W,H", ValueType::Box),
            switch(ArgumentName::Loose, "--loose"),
        ],
        plain_result: PlainResult::ImageMatches,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageMeasure,
        path: &["measure"],
        summary: "Report how box X,Y,W,H's content shifted and turned since the \
            previous look showing it, in latest-look pixels and degrees \
            clockwise.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        details: Some(
            "The box counts pixels of the latest look of the page, region or \
            plain. The shift fits content that slides; the turn fits roughly \
            round content spinning about the box's centre. Each has a score up \
            to 1, and a low score means that kind of change does not explain \
            the difference. To learn how a control drives what it changes, as \
            with sliders that pan, zoom or rotate something, look, move the \
            control a known amount, look again and measure, then scale the \
            remaining move.",
        ),
        arguments: &[positional(ArgumentName::Box, "X,Y,W,H", ValueType::Box)],
        plain_result: PlainResult::ImageChange,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageOrient,
        path: &["orient"],
        summary: "Rank clockwise turns that make the round part in box X,Y,W,H \
            continue the picture around it.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        details: Some(
            "Box the round part snugly in a plain look; an enlarged region look \
            makes it less reliable. It finds the part's edge within a few \
            pixels, then compares the colours and grain just inside the edge \
            with those just outside, across any plain ring between them. A \
            leader that stands out is a good answer; on a close call, turn by \
            it, look, and try the next if it does not fit. To turn the part, \
            learn how far its control turns it: drag --hold the control a \
            short way with --measure on the part's box, divide the remaining \
            turn by the degrees each pixel gave, drag on by that, look, and \
            run orient again: a leader near 0° means it fits. It needs picture \
            around the part; a part alone cannot be set upright this way.",
        ),
        arguments: &[positional(ArgumentName::Box, "X,Y,W,H", ValueType::Box)],
        plain_result: PlainResult::RoundTurns,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageSave,
        path: &["save"],
        summary: "Save the media a ref shows, or with no ref the file the tab shows, \
            such as a PDF, in its original form; print its path, type, and \
            size.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        details: Some(
            "It saves an image at its largest source, an SVG, a CSS background \
            image, a video poster, or a canvas as drawn. It reuses what the \
            page already received, and loads anything else as the page would. \
            With no ref it keeps the file the tab received, such as a PDF in \
            the viewer, and requests nothing.",
        ),
        arguments: &[OPTIONAL_REF],
        plain_result: PlainResult::Saved,
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageData,
        path: &["data"],
        summary: "List the JSON the page received and the data it embeds, with each \
            source's size and top-level keys; sends no request. --find \
            PATTERN, as in fetch, lists matching keys and values in context; \
            SOURCE prints one source, or its value at --path.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        details: Some(
            "Listing and searching wait up to 10 seconds for responses still \
             loading. The page's meta tags are one source, m1, keyed by name, such as \
            data m1 --path citation_pdf_url; a name the page repeats holds a \
            list.",
        ),
        arguments: &[
            optional(ArgumentName::Source, "SOURCE", ValueType::Identifier),
            option(ArgumentName::Find, "--find", "PATTERN", ValueType::Text),
            option(ArgumentName::Path, "--path", "PATH", ValueType::Text),
        ],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        exclusive: &[&[ArgumentName::Find, ArgumentName::Path]],
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageFindRole,
        path: &["find", "role"],
        summary: "Find elements by accessibility role; --name matches whole names, or parts \
            of names when no whole name does, and --with-url adds link or img URLs.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::SemanticLookup],
            ..observing(AfterHandoff::Unguarded)
        }),
        arguments: &[
            positional(ArgumentName::Role, "ROLE", ValueType::Text),
            ELEMENT_NAME,
            FIND_LIMIT,
            switch(ArgumentName::WithUrl, "--with-url"),
        ],
        output_bound: OutputBound::List("matches"),
        plain_result: PlainResult::MatchList,
        exclusive: FIND_EXCLUSIVE,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageFindLabel,
        path: &["find", "label"],
        summary: "Find elements by label.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::SemanticLookup],
            ..observing(AfterHandoff::Unguarded)
        }),
        arguments: &[
            positional(ArgumentName::Label, "LABEL", ValueType::Text),
            FIND_LIMIT,
        ],
        output_bound: OutputBound::List("matches"),
        plain_result: PlainResult::MatchList,
        exclusive: FIND_EXCLUSIVE,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageFindText,
        path: &["find", "text"],
        summary: "Find elements by literal text; lists the text around each match.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::SemanticLookup],
            ..observing(AfterHandoff::Unguarded)
        }),
        arguments: &[
            positional(ArgumentName::Text, "TEXT", ValueType::Text),
            FIND_LIMIT,
        ],
        output_bound: OutputBound::List("matches"),
        plain_result: PlainResult::MatchList,
        exclusive: FIND_EXCLUSIVE,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageClick,
        path: &["click"],
        summary: "Click a ref, the one element --role and --name match, or --at X,Y in \
            pixels of the latest look of that ref or else the page.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        details: Some(
            "--at X,Y counts pixels of the latest look of the ref, or without a \
            ref of the page; after look --region it counts pixels of the \
            region image. The pointer lands on whole page pixels, so an \
            enlarged image picks finer spots than the plain look. When a click \
            adds no control, the report says whether the page's pixels around \
            the point changed.",
        ),
        arguments: &[
            OPTIONAL_REF,
            NAMED_ROLE,
            ELEMENT_NAME,
            option(ArgumentName::At, "--at", "X,Y", ValueType::Point),
        ],
        exclusive: &[
            &[ArgumentName::Ref, ArgumentName::Role],
            &[ArgumentName::Ref, ArgumentName::Name],
            &[ArgumentName::At, ArgumentName::Role],
            &[ArgumentName::At, ArgumentName::Name],
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageHover,
        path: &["hover"],
        summary: "Hover over a ref.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[REF],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageCheck,
        path: &["check"],
        summary: "Check a checkbox or radio button.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[REF],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageUncheck,
        path: &["uncheck"],
        summary: "Uncheck a checkbox.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[REF],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageFill,
        path: &["fill"],
        summary: "Replace a field's value, by ref or by --role and --name. In rich-text \
            editors, send all paragraphs at once. Give dates and times as 2026-11-02T14:30.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[
            OPTIONAL_REF,
            positional(ArgumentName::Text, "TEXT", ValueType::Text),
            NAMED_ROLE,
            ELEMENT_NAME,
        ],
        exclusive: REF_OR_NAMED,
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageFillSecret,
        path: &["fill"],
        summary: "Fill a field from the user's vault without seeing the value; \
            --secret is username, password, totp or field:NAME.",
        details: Some(SIGN_IN_DETAILS),
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[
            REF,
            required_option(ArgumentName::Secret, "--secret", "KIND", ValueType::Text),
            VAULT_ITEM,
            VAULT_PURPOSE,
        ],
        plain_result: PlainResult::SignIn,
        timeout: Some(Timeout::of(55_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageCaptureSecret,
        path: &["capture"],
        summary: "Capture a revealed secret or copy-button clipboard write into latch \
            without showing its value.",
        details: Some(CAPTURE_DETAILS),
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[
            OPTIONAL_REF,
            option(ArgumentName::Label, "--label", "LABEL", ValueType::Text),
            option(
                ArgumentName::Via,
                "--via",
                "auto|clipboard|dom",
                ValueType::Choice {
                    choices: &["auto", "clipboard", "dom"],
                    default: Some("auto"),
                },
            ),
        ],
        plain_result: PlainResult::Capture,
        timeout: Some(Timeout::of(25_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageCaptureReveal,
        path: &["capture", "reveal"],
        summary: "Preflight latch, hide tab output, optionally click an irreversible \
            reveal/create control, and list safe secret candidates.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[OPTIONAL_REF],
        plain_result: PlainResult::Capture,
        timeout: Some(Timeout::of(25_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageCaptureEnd,
        path: &["capture", "end"],
        summary: "Leave blind capture mode on the tab.",
        kind: CommandKind::Action,
        audience: Audience::Model(acting(AfterHandoff::Unguarded)),
        plain_result: PlainResult::Capture,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageType,
        path: &["type"],
        summary: "Type after a field's current value, a key at a time; --timeout \
            defaults to 10s plus 0.3s per character.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[REF, positional(ArgumentName::Text, "TEXT", ValueType::Text)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout {
            per_text_character: Some(Milliseconds::of(300)),
            ..Timeout::of(10_000)
        }),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PagePress,
        path: &["press"],
        summary: "Press a key, such as Enter, on a ref or else the focused element.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[
            OPTIONAL_REF,
            positional(ArgumentName::Key, "KEY", ValueType::Text),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageDrag,
        path: &["drag"],
        summary: "Drag a ref onto a ref or --by DX,DY, or from --from X,Y to --to \
            X,Y or --by DX,DY, in latest-look pixels. --hold keeps the button \
            down for later drag --to or --by steps until drag --release. \
            --measure X,Y,W,H reports that box's shift and turn.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        details: Some(
            "--from, --to and --by count pixels of the latest look, as click \
            --at does; after look --region they count the region image's \
            pixels, so the same --by moves a shorter way on the page. To place \
            something where it must line up by eye: drag --from X,Y --to X,Y \
            --hold presses, moves and keeps the button down; look, or look \
            --region on the part that must line up; drag --by DX,DY --hold or \
            drag --to X,Y --hold corrects while holding; drag --release lets \
            go, which is when most pages act on the drop, and says whether the \
            page's pixels changed in the moment after. While the button is \
            down, other input is refused. Each move glides like a hand and \
            lands on whole page pixels; a step under one page pixel moves one. \
            --measure X,Y,W,H, a box of the latest look, compares that box \
            before and after the drag, as measure does between looks, so a \
            held step shows what it changed even where no ref changes: move a \
            control a known amount, read the shift or turn it caused, and \
            scale the remaining move.",
        ),
        arguments: &[
            OPTIONAL_REF,
            optional(ArgumentName::ToRef, "@REF", ValueType::Ref),
            option(ArgumentName::FromPoint, "--from", "X,Y", ValueType::Point),
            option(ArgumentName::ToPoint, "--to", "X,Y", ValueType::Point),
            option(ArgumentName::By, "--by", "DX,DY", ValueType::Offset),
            switch(ArgumentName::Hold, "--hold"),
            switch(ArgumentName::Release, "--release"),
            option(
                ArgumentName::Measure,
                "--measure",
                "X,Y,W,H",
                ValueType::Box,
            ),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageSelect,
        path: &["select"],
        summary: "Choose an option in a select control, by ref or by --role and --name.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[
            OPTIONAL_REF,
            positional(ArgumentName::Value, "VALUE", ValueType::Text),
            NAMED_ROLE,
            ELEMENT_NAME,
        ],
        exclusive: REF_OR_NAMED,
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageScroll,
        path: &["scroll"],
        summary: "Scroll the page or a ref.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[
            OPTIONAL_REF,
            positional(
                ArgumentName::Direction,
                "DIRECTION",
                ValueType::Choice {
                    choices: &["up", "down", "left", "right"],
                    default: None,
                },
            ),
            positional(
                ArgumentName::Pixels,
                "PIXELS",
                ValueType::PositiveInteger {
                    maximum: Count::WIRE_LIMIT,
                    default: None,
                },
            ),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageUpload,
        path: &["upload"],
        summary: "Give FILE (up to 45 MiB) to a file input or the control that opens its chooser.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[REF, positional(ArgumentName::File, "FILE", ValueType::File)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::DialogAccept,
        path: &["dialog", "accept"],
        summary: "Accept the dialog an action left open; TEXT answers a prompt in \
            place of its default.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        arguments: &[optional(ArgumentName::Text, "TEXT", ValueType::Text)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::DialogDismiss,
        path: &["dialog", "dismiss"],
        summary: "Dismiss the dialog an action left open.",
        kind: CommandKind::Action,
        audience: Audience::Model(typing()),
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageWaitRef,
        path: &["wait"],
        summary: "Wait until a ref is visible or hidden.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[
            REF,
            option(
                ArgumentName::State,
                "--state",
                "visible|hidden",
                ValueType::Choice {
                    choices: &["visible", "hidden"],
                    default: Some("visible"),
                },
            ),
        ],
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageWaitUrl,
        path: &["wait"],
        summary: "Wait until the URL matches a glob.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[required_option(
            ArgumentName::UrlGlob,
            "--url",
            "GLOB",
            ValueType::Text,
        )],
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageWaitText,
        path: &["wait"],
        summary: "Wait until literal text appears.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[required_option(
            ArgumentName::Text,
            "--text",
            "TEXT",
            ValueType::Text,
        )],
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageWaitIdle,
        path: &["wait"],
        summary: "Wait until the page has finished loading and drawing what it shows.",
        details: Some(
            "Use it in place of sleep when a page fills in after open or an action. \
             It ends once nothing on the page has loaded or changed for half a second. \
             A request still open after 10 seconds, or a page that never stops \
             changing, does not hold it: it prints a line that says so.",
        ),
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[required_switch(ArgumentName::Idle, "--idle")],
        plain_result: PlainResult::Idle,
        timeout: Some(Timeout {
            expiry_detail: Some(
                "the page kept loading for the whole wait; read shows what it has so far",
            ),
            ..Timeout::of(30_000)
        }),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageWaitDownload,
        path: &["wait"],
        summary: "Print the last action's saved path once, or wait for a late download. Answer \
            any open dialog first.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            gates: &[],
            ..observing(AfterHandoff::NoTab)
        }),
        arguments: &[required_switch(ArgumentName::Download, "--download")],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::LateDownloads,
        timeout: Some(Timeout {
            expiry_detail: Some("no late download was saved within the wait"),
            ..Timeout::of(30_000)
        }),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageGetUrl,
        path: &["get", "url"],
        summary: "Get the current URL.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::ConfirmUrl],
            ..observing(AfterHandoff::Unguarded)
        }),
        plain_result: PlainResult::Field("url"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageGetTitle,
        path: &["get", "title"],
        summary: "Get the current title.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        plain_result: PlainResult::Field("title"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageGetText,
        path: &["get", "text"],
        summary: "Get a ref's rendered text.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[REF],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageGetValue,
        path: &["get", "value"],
        summary: "Get a field's current value.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[REF],
        plain_result: PlainResult::Field("value"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::PageGetAttribute,
        path: &["get", "attribute"],
        summary: "Get a ref's attribute.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::Unguarded)),
        arguments: &[REF, positional(ArgumentName::Name, "NAME", ValueType::Text)],
        plain_result: PlainResult::Field("value"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::TabList,
        path: &["tab", "list"],
        summary: "List your tabs and mark the current and private ones.",
        kind: CommandKind::Observation,
        audience: Audience::Model(observing(AfterHandoff::NoTab)),
        common_options: NO_TAB_OPTIONS,
        output_bound: OutputBound::List("tabs"),
        plain_result: PlainResult::TabList,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::TabNew,
        path: &["tab", "new"],
        summary: "Open a new current tab; you can hold eight. --private opens a \
            private tab, which stays private until closed.",
        kind: CommandKind::Action,
        audience: Audience::Model(observing(AfterHandoff::NoTab)),
        arguments: &[
            optional(ArgumentName::Url, "URL", ValueType::Url),
            switch(ArgumentName::Private, "--private"),
        ],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::Field("tab_id"),
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::TabSelect,
        path: &["tab", "select"],
        summary: "Make a tab current.",
        kind: CommandKind::Action,
        audience: Audience::Model(acting(AfterHandoff::Unguarded)),
        arguments: &[positional(
            ArgumentName::TabId,
            "TAB_ID",
            ValueType::Identifier,
        )],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::Field("tab_id"),
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::TabClose,
        path: &["tab", "close"],
        summary: "Close a tab; closing the last leaves a blank one.",
        kind: CommandKind::Action,
        audience: Audience::Model(acting(AfterHandoff::Unguarded)),
        arguments: &[positional(
            ArgumentName::TabId,
            "TAB_ID",
            ValueType::Identifier,
        )],
        common_options: NO_TAB_OPTIONS,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::TabHandoff,
        path: &["handoff"],
        summary: "Give the tab to the person and print at once its link, or why the \
            view cannot open; REASON says what to do in at most 200 \
            characters. It ends at takeback, at --timeout (60 minutes by \
            default) or if the tab closes.",
        kind: CommandKind::Action,
        audience: Audience::Model(Session {
            recovery_tags: &[RecoveryTag::HandOff],
            ..acting(AfterHandoff::Unguarded)
        }),
        arguments: &[positional(ArgumentName::Reason, "REASON", ValueType::Text)],
        plain_result: PlainResult::HandoffStarted,
        timeout: Some(Timeout::of(3_600_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::TabTakeBack,
        path: &["takeback"],
        summary: "Take a handed-over tab back once the person has replied, and print \
            how its handoff ended.",
        kind: CommandKind::Action,
        audience: Audience::Model(Session {
            gates: &[],
            ..observing(AfterHandoff::Unguarded)
        }),
        plain_result: PlainResult::Handoff,
        timeout: Some(Timeout::of(10_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::LabOpen,
        path: &["lab", "open"],
        summary: "Open an HTTP or HTTPS URL of the user's own site, such as localhost, \
            in a new current lab tab: a stock browser without the user's accounts \
            that reaches only those sites.",
        kind: CommandKind::Action,
        audience: Audience::Model(observing(AfterHandoff::NoTab)),
        arguments: &[
            positional(ArgumentName::Url, "URL", ValueType::Url),
            option(
                ArgumentName::Engine,
                "--engine",
                "ENGINE",
                ValueType::Engine,
            ),
        ],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::Navigation,
        timeout: Some(Timeout::of(30_000)),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::LogsList,
        path: &["logs"],
        summary: "List sanitized operational records newest first.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            gates: &[],
            ..observing(AfterHandoff::NoTab)
        }),
        arguments: LOG_ARGUMENTS,
        common_options: LOG_LIST_OPTIONS,
        plain_result: PlainResult::LogList,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::LogsExport,
        path: &["logs", "export"],
        summary: "Export sanitized operational records as JSON Lines.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            gates: &[],
            ..observing(AfterHandoff::NoTab)
        }),
        arguments: LOG_ARGUMENTS,
        common_options: LOG_EXPORT_OPTIONS,
        plain_result: PlainResult::LogExport("content"),
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::RequestStatus,
        path: &["request", "status"],
        summary: "Get the final outcome of an earlier request.",
        kind: CommandKind::Observation,
        audience: Audience::Model(Session {
            gates: &[],
            recovery_tags: &[RecoveryTag::RequestStatus],
            ..observing(AfterHandoff::NoTab)
        }),
        arguments: &[positional(
            ArgumentName::RequestId,
            "REQUEST_ID",
            ValueType::Identifier,
        )],
        common_options: STATUS_OPTIONS,
        ..MODEL_DEFAULTS
    },
    Command {
        operation: Operation::DetectionReport,
        path: &["detection", "report"],
        summary: "Report page load challenge and block rates per site.",
        kind: CommandKind::Observation,
        arguments: &[
            option(
                ArgumentName::SinceMs,
                "--since",
                "DURATION",
                ValueType::Duration {
                    maximum: Milliseconds::of(316_224_000_000),
                    default: milliseconds(604_800_000),
                },
            ),
            switch(ArgumentName::ByLaunch, "--by-launch"),
        ],
        common_options: REPORT_OPTIONS,
        output_bound: OutputBound::List("rows"),
        plain_result: PlainResult::DetectionReport,
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::UsageReport,
        path: &["report", "usage"],
        summary: "Report how agents move between commands: retry loops, what follows \
            each error, late downloads, the first action after a handoff, and \
            which observation minted the refs used. Local only.",
        kind: CommandKind::Observation,
        arguments: &[option(
            ArgumentName::SinceMs,
            "--since",
            "DURATION",
            ValueType::Duration {
                maximum: Milliseconds::of(316_224_000_000),
                default: milliseconds(604_800_000),
            },
        )],
        common_options: REPORT_OPTIONS,
        plain_result: PlainResult::UsageReport,
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::MachineSetup,
        path: &["machine", "identity"],
        summary: "Show the machine identity the browser presents, measured from this \
            machine, and apply a change while the browser is stopped.",
        kind: CommandKind::Action,
        plain_result: PlainResult::Field("report"),
        timeout: Some(Timeout::of(10_000)),
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::ViewSetup,
        path: &["setup"],
        summary: "Interactive only. Set up the live view's tailnet node when one is \
            configured: its name, the Tailscale sign-in, the MagicDNS and \
            HTTPS certificate checks, and its key expiry.",
        kind: CommandKind::Action,
        timeout: Some(Timeout::of(10_000)),
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::ViewStatus,
        path: &["view", "status"],
        summary: "Show whether the live view can open: the mode, the tailnet node's \
            state and key expiry, and why the view is unavailable.",
        kind: CommandKind::Observation,
        plain_result: PlainResult::Field("report"),
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::SecurityStatus,
        path: &["security", "status"],
        summary: "Show the patched Firefox version, the newest Firefox release on \
            its line, how long it has been behind, and whether browsing warns \
            about a security update.",
        kind: CommandKind::Observation,
        plain_result: PlainResult::SecurityStatus,
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::DiagnosticsCaptureStart,
        path: &["diagnostics", "capture", "start"],
        summary: "Start a one-failure capture for at most one hour. Artifacts may \
            contain authenticated page data.",
        kind: CommandKind::Action,
        arguments: &[
            required_option(
                ArgumentName::Operation,
                "--operation",
                "OPERATION",
                ValueType::Identifier,
            ),
            required_option(
                ArgumentName::DurationMs,
                "--duration",
                "DURATION",
                ValueType::Duration {
                    maximum: Milliseconds::of(3_600_000),
                    default: None,
                },
            ),
            required_switch(ArgumentName::NextFailure, "--next-failure"),
        ],
        plain_result: PlainResult::Field("warning"),
        timeout: Some(Timeout::of(10_000)),
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::DiagnosticsCaptureStatus,
        path: &["diagnostics", "capture", "status"],
        summary: "Show whether a diagnostics capture is active.",
        kind: CommandKind::Observation,
        plain_result: PlainResult::CaptureStatus,
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::DiagnosticsCaptureStop,
        path: &["diagnostics", "capture", "stop"],
        summary: "Stop the active diagnostics capture.",
        kind: CommandKind::Action,
        timeout: Some(Timeout::of(10_000)),
        ..MAINTENANCE_DEFAULTS
    },
    Command {
        operation: Operation::DiagnosticsCapturePurge,
        path: &["diagnostics", "capture", "purge"],
        summary: "Purge stored diagnostics artifacts.",
        kind: CommandKind::Action,
        timeout: Some(Timeout::of(10_000)),
        ..MAINTENANCE_DEFAULTS
    },
];
const fn declares(arguments: &[Argument], name: ArgumentName) -> bool {
    let mut index = 0;
    while index < arguments.len() {
        if arguments[index].name as usize == name as usize {
            return true;
        }
        index += 1;
    }
    false
}

const fn repeats_only_alone(arguments: &[Argument]) -> bool {
    let (mut positionals, mut repeated, mut index) = (0, 0, 0);
    while index < arguments.len() {
        match arguments[index].shape {
            Shape::Positional { .. } => positionals += 1,
            Shape::Repeated { .. } => repeated += 1,
            Shape::Named { .. } | Shape::Switch { .. } => {}
        }
        index += 1;
    }
    repeated == 0 || (repeated == 1 && positionals == 0)
}

const fn validate(commands: &[Command]) {
    let mut index = 0;
    while index < commands.len() {
        let command = &commands[index];
        assert!(
            command.operation as usize == index,
            "commands are declared in operation order"
        );
        assert!(
            !command.path.is_empty() && !command.summary.is_empty(),
            "a command has a path and a summary"
        );
        if let Audience::Model(session) = command.audience {
            assert!(
                !session.targets_existing_tab || matches!(command.kind, CommandKind::Action),
                "only model actions target existing tabs"
            );
            assert!(
                !session.targets_existing_tab
                    || !matches!(session.after_handoff, AfterHandoff::NoTab),
                "a command that targets a tab cannot declare no tab"
            );
            assert!(
                matches!(session.input_lane, InputLane::NotRequired)
                    || matches!(session.after_handoff, AfterHandoff::NeedsRefOrView),
                "input commands need a ref or a viewed page after handoff"
            );
        }
        if let Some(Timeout {
            per_text_character: Some(_),
            ..
        }) = command.timeout
        {
            assert!(
                declares(command.arguments, ArgumentName::Text),
                "a per-character timeout needs a text"
            );
        }
        assert!(
            repeats_only_alone(command.arguments),
            "a variadic argument must be the only positional"
        );
        if let Some(elsewhere) = command.operation.runs_on().elsewhere {
            assert!(
                matches!(
                    elsewhere.runs_on().elsewhere,
                    Some(back) if back as usize == index
                ),
                "a command and the one doing its job elsewhere name each other"
            );
        }
        index += 1;
    }
}

const _: () = validate(&COMMANDS);
