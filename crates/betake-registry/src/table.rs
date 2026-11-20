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
        maximum: None,
        default: count(100),
    },
);
const FIND_EXCLUSIVE: &[&[ArgumentName]] = &[&[ArgumentName::Full, ArgumentName::Limit]];
const LOG_ARGUMENTS: &[Argument] = &[
    switch(ArgumentName::Failed, "--failed"),
    option(
        ArgumentName::SinceMs,
        "--since",
        "DURATION",
        ValueType::Duration {
            maximum: None,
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
            maximum: None,
            default: None,
        },
    ),
];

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

const fn model(
    operation: Operation,
    path: &'static [&'static str],
    summary: &'static str,
    kind: CommandKind,
    session: Session,
) -> Command {
    Command {
        operation,
        path,
        summary,
        details: None,
        audience: Audience::Model(session),
        kind,
        arguments: &[],
        common_options: SESSION_OPTIONS,
        output_bound: OutputBound::Unbounded,
        plain_result: PlainResult::Nothing,
        timeout: None,
        exclusive: &[],
    }
}

const fn maintenance(
    operation: Operation,
    path: &'static [&'static str],
    summary: &'static str,
    kind: CommandKind,
) -> Command {
    Command {
        audience: Audience::Maintenance,
        common_options: MAINTENANCE_OPTIONS,
        ..model(
            operation,
            path,
            summary,
            kind,
            observing(AfterHandoff::NoTab),
        )
    }
}

pub static COMMANDS: [Command; Operation::ALL.len()] = [
    Command {
        arguments: &[
            positional(ArgumentName::Query, "QUERY", ValueType::Text),
            option(
                ArgumentName::Limit,
                "--limit",
                "N",
                ValueType::PositiveInteger {
                    maximum: count(20),
                    default: count(8),
                },
            ),
            switch(ArgumentName::Private, "--private"),
        ],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::SearchResults,
        timeout: Some(Timeout::of(60000)),
        ..model(
            Operation::WebSearch,
            &["search"],
            "Search the web; lists title, URL, and snippet per result. --private searches \
            in a private tab.",
            CommandKind::Observation,
            observing(AfterHandoff::NoTab),
        )
    },
    Command {
        details: Some(
            "Fetching a page again within 2 minutes, to continue or try another pattern, \
            reuses that load unless the session has since acted on a page.",
        ),
        arguments: &[
            repeated(ArgumentName::Urls, "URL", ValueType::Url, 8),
            option(
                ArgumentName::FromByte,
                "--from",
                "N",
                ValueType::PositiveInteger {
                    maximum: None,
                    default: None,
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
        timeout: Some(Timeout::of(90000)),
        ..model(
            Operation::WebFetch,
            &["fetch"],
            "Read up to eight pages in parallel; each returns at most 12 KB of main \
            content, and a longer page ends with the command that continues it. For \
            specific facts, --find PATTERN returns only the lines around those matching \
            PATTERN, a case-insensitive regular expression such as 'price|cost', or the \
            page itself when no line matches. --private reads through private tabs.",
            CommandKind::Observation,
            observing(AfterHandoff::NoTab),
        )
    },
    Command {
        arguments: &[positional(ArgumentName::Url, "URL", ValueType::Url)],
        plain_result: PlainResult::Navigation,
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageOpen,
            &["open"],
            "Open an HTTP or HTTPS URL in the current tab.",
            CommandKind::Action,
            Session {
                recovery_tags: &[RecoveryTag::OpenUrl],
                ..acting(AfterHandoff::ReplacesPage)
            },
        )
    },
    Command {
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageBack,
            &["back"],
            "Go back in the current tab.",
            CommandKind::Action,
            acting(AfterHandoff::NeedsRefOrView),
        )
    },
    Command {
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageForward,
            &["forward"],
            "Go forward in the current tab.",
            CommandKind::Action,
            Session {
                recovery_tags: &[RecoveryTag::GoForward],
                ..acting(AfterHandoff::NeedsRefOrView)
            },
        )
    },
    Command {
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageReload,
            &["reload"],
            "Reload the current tab.",
            CommandKind::Action,
            acting(AfterHandoff::NeedsRefOrView),
        )
    },
    Command {
        arguments: &[OPTIONAL_REF],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        ..model(
            Operation::PageRead,
            &["read"],
            "Read the page, a PDF, or a ref as text, with refs on its links, buttons, \
            form controls, and the named images and figures that save keeps.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::FreshRead],
                ..observing(AfterHandoff::ShowsPage)
            },
        )
    },
    Command {
        arguments: &[switch(ArgumentName::Interactive, "-i"), OPTIONAL_REF],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        ..model(
            Operation::PageSnapshot,
            &["snapshot"],
            "Show the accessibility tree of the page or a ref; -i keeps interactive \
            elements.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::FreshSnapshot, RecoveryTag::InteractiveSnapshot],
                ..observing(AfterHandoff::ShowsPage)
            },
        )
    },
    Command {
        details: Some(
            "A plain look, without --region, images the page or the ref and sets the \
            pixels that every later --region counts. A region box always counts pixels \
            of that plain look, even right after another region, so move from one region \
            to the next without looking again. The image line names the space: the plain \
            look, or the region's box in the plain look and how many times the region \
            image enlarges it. Points given after a look count pixels of that look's \
            image, region or plain, until the next look. Looking keeps a held drag held.",
        ),
        arguments: &[
            OPTIONAL_REF,
            option(ArgumentName::Region, "--region", "X,Y,W,H", ValueType::Box),
        ],
        plain_result: PlainResult::Image,
        ..model(
            Operation::PageLook,
            &["look"],
            "Save an image of the page or a ref, print its path, and list its visible \
            refs with boxes in its pixels. --region X,Y,W,H enlarges that box of the \
            latest plain look.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::FreshLook],
                ..observing(AfterHandoff::ShowsPage)
            },
        )
    },
    Command {
        details: Some(
            "Use it to pick which of several similar slots, gaps, tiles or icons fits a \
            part, or to find a repeated mark. Boxes count pixels of the latest look of \
            the page, region or plain. Matching compares edges, so a part and its \
            shadow, hole or outline match although their colours differ; places mostly \
            covering the box itself are skipped. Scores run up to 1: a clear leader is a \
            good answer, close scores need a look. The offset from the box is how far \
            the part must travel in the look's pixels, which is the drag needed only \
            when the part follows the pointer one to one; otherwise measure a known move \
            first. --loose suits symbols, glyphs or icons shown again turned, \
            recoloured, or at 0.8 to 1.8 times their size, as when a sample row asks for \
            its symbols to be clicked in a picture. Small symbols match far more \
            reliably enlarged, so first look --region over the sample row and the \
            picture together. Then box each sample on its own, snugly, never the whole \
            row, and pass the boxes in order with --in around the picture. It reports \
            each place's centre, turn and size against the box, best score first, and \
            how far it stands out from other places. With several boxes it also names \
            the best set of distinct places, one per box, in box order. Lines or clutter \
            crossing a symbol lower its score; look again when the leaders are close.",
        ),
        arguments: &[
            repeated(ArgumentName::Boxes, "X,Y,W,H", ValueType::Box, 6),
            option(ArgumentName::Within, "--in", "X,Y,W,H", ValueType::Box),
            switch(ArgumentName::Loose, "--loose"),
        ],
        plain_result: PlainResult::ImageMatches,
        ..model(
            Operation::PageMatch,
            &["match"],
            "Rank where each box X,Y,W,H of the latest look reappears, by outline not \
            colour, within --in X,Y,W,H or the whole look; --loose allows turned, \
            resized or recoloured copies.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        details: Some(
            "The box counts pixels of the latest look of the page, region or plain. The \
            shift fits content that slides; the turn fits roughly round content spinning \
            about the box's centre. Each has a score up to 1, and a low score means that \
            kind of change does not explain the difference. To learn how a control \
            drives what it changes, as with sliders that pan, zoom or rotate something, \
            look, move the control a known amount, look again and measure, then scale \
            the remaining move.",
        ),
        arguments: &[positional(ArgumentName::Box, "X,Y,W,H", ValueType::Box)],
        plain_result: PlainResult::ImageChange,
        ..model(
            Operation::PageMeasure,
            &["measure"],
            "Report how box X,Y,W,H's content shifted and turned since the previous look \
            showing it, in latest-look pixels and degrees clockwise.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        details: Some(
            "Box the round part snugly in a plain look; an enlarged region look makes it \
            less reliable. It finds the part's edge within a few pixels, then compares \
            the colours and grain just inside the edge with those just outside, across \
            any plain ring between them. A leader that stands out is a good answer; on a \
            close call, turn by it, look, and try the next if it does not fit. To turn \
            the part, learn how far its control turns it: drag --hold the control a \
            short way with --measure on the part's box, divide the remaining turn by the \
            degrees each pixel gave, drag on by that, look, and run orient again: a \
            leader near 0° means it fits. It needs picture around the part; a part alone \
            cannot be set upright this way.",
        ),
        arguments: &[positional(ArgumentName::Box, "X,Y,W,H", ValueType::Box)],
        plain_result: PlainResult::RoundTurns,
        ..model(
            Operation::PageOrient,
            &["orient"],
            "Rank clockwise turns that make the round part in box X,Y,W,H continue the \
            picture around it.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        details: Some(
            "It saves an image at its largest source, an SVG, a CSS background image, a \
            video poster, or a canvas as drawn. It reuses what the page already \
            received, and loads anything else as the page would. With no ref it keeps \
            the file the tab received, such as a PDF in the viewer, and requests \
            nothing.",
        ),
        arguments: &[OPTIONAL_REF],
        plain_result: PlainResult::Saved,
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageSave,
            &["save"],
            "Save the media a ref shows, or with no ref the file the tab shows, such as a \
            PDF, in its original form; print its path, type, and size.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        details: Some(
            "The page's meta tags are one source, m1, keyed by name, such as data m1 \
            --path citation_pdf_url; a name the page repeats holds a list.",
        ),
        arguments: &[
            optional(ArgumentName::Source, "SOURCE", ValueType::Identifier),
            option(ArgumentName::Find, "--find", "PATTERN", ValueType::Text),
            option(ArgumentName::Path, "--path", "PATH", ValueType::Text),
        ],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        exclusive: &[&[ArgumentName::Find, ArgumentName::Path]],
        ..model(
            Operation::PageData,
            &["data"],
            "List the JSON the page received and the data it embeds, with each source's \
            size and top-level keys; sends no request. --find PATTERN, as in fetch, \
            lists matching keys and values in context; SOURCE prints one source, or its \
            value at --path.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[
            positional(ArgumentName::Role, "ROLE", ValueType::Text),
            option(ArgumentName::Name, "--name", "NAME", ValueType::Text),
            FIND_LIMIT,
            switch(ArgumentName::WithUrl, "--with-url"),
        ],
        output_bound: OutputBound::List("matches"),
        plain_result: PlainResult::MatchList,
        exclusive: FIND_EXCLUSIVE,
        ..model(
            Operation::PageFindRole,
            &["find", "role"],
            "Find elements by accessibility role; --name matches whole names, and \
            --with-url adds link targets.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::SemanticLookup],
                ..observing(AfterHandoff::Unguarded)
            },
        )
    },
    Command {
        arguments: &[
            positional(ArgumentName::Label, "LABEL", ValueType::Text),
            FIND_LIMIT,
        ],
        output_bound: OutputBound::List("matches"),
        plain_result: PlainResult::MatchList,
        exclusive: FIND_EXCLUSIVE,
        ..model(
            Operation::PageFindLabel,
            &["find", "label"],
            "Find elements by label.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::SemanticLookup],
                ..observing(AfterHandoff::Unguarded)
            },
        )
    },
    Command {
        arguments: &[
            positional(ArgumentName::Text, "TEXT", ValueType::Text),
            FIND_LIMIT,
        ],
        output_bound: OutputBound::List("matches"),
        plain_result: PlainResult::MatchList,
        exclusive: FIND_EXCLUSIVE,
        ..model(
            Operation::PageFindText,
            &["find", "text"],
            "Find elements by literal text; lists the text around each match.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::SemanticLookup],
                ..observing(AfterHandoff::Unguarded)
            },
        )
    },
    Command {
        details: Some(
            "--at X,Y counts pixels of the latest look of the ref, or without a ref of \
            the page; after look --region it counts pixels of the region image. The \
            pointer lands on whole page pixels, so an enlarged image picks finer spots \
            than the plain look. When a click adds no control, the report says whether \
            the page's pixels around the point changed.",
        ),
        arguments: &[
            OPTIONAL_REF,
            option(ArgumentName::At, "--at", "X,Y", ValueType::Point),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageClick,
            &["click"],
            "Click a ref, or --at X,Y in pixels of the latest look of that ref or else \
            the page.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[REF],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageHover,
            &["hover"],
            "Hover over a ref.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[REF],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageCheck,
            &["check"],
            "Check a checkbox or radio button.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[REF],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageUncheck,
            &["uncheck"],
            "Uncheck a checkbox.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[REF, positional(ArgumentName::Text, "TEXT", ValueType::Text)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageFill,
            &["fill"],
            "Replace a field's value; give dates and times as 2026-11-02T14:30.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[REF, positional(ArgumentName::Text, "TEXT", ValueType::Text)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout {
            per_text_character: Some(Milliseconds::of(300)),
            ..Timeout::of(10000)
        }),
        ..model(
            Operation::PageType,
            &["type"],
            "Type after a field's current value, a key at a time; --timeout defaults to \
            10s plus 0.3s per character.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[
            OPTIONAL_REF,
            positional(ArgumentName::Key, "KEY", ValueType::Text),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PagePress,
            &["press"],
            "Press a key, such as Enter, on a ref or else the focused element.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        details: Some(
            "--from, --to and --by count pixels of the latest look, as click --at does; \
            after look --region they count the region image's pixels, so the same --by \
            moves a shorter way on the page. To place something where it must line up by \
            eye: drag --from X,Y --to X,Y --hold presses, moves and keeps the button \
            down; look, or look --region on the part that must line up; drag --by DX,DY \
            --hold or drag --to X,Y --hold corrects while holding; drag --release lets \
            go, which is when most pages act on the drop, and says whether the page's \
            pixels changed in the moment after. While the button is down, other input is \
            refused. Each move glides like a hand and lands on whole page pixels; a step \
            under one page pixel moves one. --measure X,Y,W,H, a box of the latest look, \
            compares that box before and after the drag, as measure does between looks, \
            so a held step shows what it changed even where no ref changes: move a \
            control a known amount, read the shift or turn it caused, and scale the \
            remaining move.",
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
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageDrag,
            &["drag"],
            "Drag a ref onto a ref or --by DX,DY, or from --from X,Y to --to X,Y or --by \
            DX,DY, in latest-look pixels. --hold keeps the button down for later drag \
            --to or --by steps until drag --release. --measure X,Y,W,H reports that \
            box's shift and turn.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[
            REF,
            positional(ArgumentName::Value, "VALUE", ValueType::Text),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageSelect,
            &["select"],
            "Choose an option in a select control.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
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
                    maximum: None,
                    default: None,
                },
            ),
        ],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageScroll,
            &["scroll"],
            "Scroll the page or a ref.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[REF, positional(ArgumentName::File, "FILE", ValueType::File)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::PageUpload,
            &["upload"],
            "Give a file input, or the control that opens its file chooser, the file at \
            FILE.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        arguments: &[optional(ArgumentName::Text, "TEXT", ValueType::Text)],
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::DialogAccept,
            &["dialog", "accept"],
            "Accept the dialog an action left open; TEXT answers a prompt in place of its \
            default.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
        plain_result: PlainResult::ActionChanges,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::DialogDismiss,
            &["dialog", "dismiss"],
            "Dismiss the dialog an action left open.",
            CommandKind::Action,
            typing(),
        )
    },
    Command {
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
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageWaitRef,
            &["wait"],
            "Wait until a ref is visible or hidden.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[required_option(
            ArgumentName::UrlGlob,
            "--url",
            "GLOB",
            ValueType::Text,
        )],
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageWaitUrl,
            &["wait"],
            "Wait until the URL matches a glob.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[required_option(
            ArgumentName::Text,
            "--text",
            "TEXT",
            ValueType::Text,
        )],
        timeout: Some(Timeout::of(30000)),
        ..model(
            Operation::PageWaitText,
            &["wait"],
            "Wait until literal text appears.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[required_switch(ArgumentName::Download, "--download")],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::LateDownloads,
        timeout: Some(Timeout {
            expiry_detail: Some("no late download was saved within the wait"),
            ..Timeout::of(30000)
        }),
        ..model(
            Operation::PageWaitDownload,
            &["wait"],
            "Wait for a download an earlier action started and print where it was saved.",
            CommandKind::Observation,
            Session {
                gates: &[],
                ..observing(AfterHandoff::NoTab)
            },
        )
    },
    Command {
        plain_result: PlainResult::Field("url"),
        ..model(
            Operation::PageGetUrl,
            &["get", "url"],
            "Get the current URL.",
            CommandKind::Observation,
            Session {
                recovery_tags: &[RecoveryTag::ConfirmUrl],
                ..observing(AfterHandoff::Unguarded)
            },
        )
    },
    Command {
        plain_result: PlainResult::Field("title"),
        ..model(
            Operation::PageGetTitle,
            &["get", "title"],
            "Get the current title.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[REF],
        output_bound: OutputBound::Content("content"),
        plain_result: PlainResult::Content("content"),
        ..model(
            Operation::PageGetText,
            &["get", "text"],
            "Get a ref's rendered text.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[REF],
        plain_result: PlainResult::Field("value"),
        ..model(
            Operation::PageGetValue,
            &["get", "value"],
            "Get a field's current value.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[REF, positional(ArgumentName::Name, "NAME", ValueType::Text)],
        plain_result: PlainResult::Field("value"),
        ..model(
            Operation::PageGetAttribute,
            &["get", "attribute"],
            "Get a ref's attribute.",
            CommandKind::Observation,
            observing(AfterHandoff::Unguarded),
        )
    },
    Command {
        common_options: NO_TAB_OPTIONS,
        output_bound: OutputBound::List("tabs"),
        plain_result: PlainResult::TabList,
        ..model(
            Operation::TabList,
            &["tab", "list"],
            "List your tabs and mark the current and private ones.",
            CommandKind::Observation,
            observing(AfterHandoff::NoTab),
        )
    },
    Command {
        arguments: &[
            optional(ArgumentName::Url, "URL", ValueType::Url),
            switch(ArgumentName::Private, "--private"),
        ],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::Field("tab_id"),
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::TabNew,
            &["tab", "new"],
            "Open a new current tab; you can hold eight. --private opens a private tab, \
            which stays private until closed.",
            CommandKind::Action,
            observing(AfterHandoff::NoTab),
        )
    },
    Command {
        arguments: &[positional(
            ArgumentName::TabId,
            "TAB_ID",
            ValueType::Identifier,
        )],
        common_options: NO_TAB_OPTIONS,
        plain_result: PlainResult::Field("tab_id"),
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::TabSelect,
            &["tab", "select"],
            "Make a tab current.",
            CommandKind::Action,
            acting(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[positional(
            ArgumentName::TabId,
            "TAB_ID",
            ValueType::Identifier,
        )],
        common_options: NO_TAB_OPTIONS,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::TabClose,
            &["tab", "close"],
            "Close a tab; closing the last leaves a blank one.",
            CommandKind::Action,
            acting(AfterHandoff::Unguarded),
        )
    },
    Command {
        arguments: &[positional(ArgumentName::Reason, "REASON", ValueType::Text)],
        plain_result: PlainResult::HandoffStarted,
        timeout: Some(Timeout::of(3600000)),
        ..model(
            Operation::TabHandoff,
            &["handoff"],
            "Give the tab to the person and print at once its link, or why the view \
            cannot open; REASON says what to do in at most 200 characters. It ends at \
            takeback, at --timeout (60 minutes by default) or if the tab closes.",
            CommandKind::Action,
            Session {
                recovery_tags: &[RecoveryTag::HandOff],
                ..acting(AfterHandoff::Unguarded)
            },
        )
    },
    Command {
        plain_result: PlainResult::Handoff,
        timeout: Some(Timeout::of(10000)),
        ..model(
            Operation::TabTakeBack,
            &["takeback"],
            "Take a handed-over tab back once the person has replied, and print how its \
            handoff ended.",
            CommandKind::Action,
            Session {
                gates: &[],
                ..observing(AfterHandoff::Unguarded)
            },
        )
    },
    Command {
        arguments: LOG_ARGUMENTS,
        common_options: LOG_LIST_OPTIONS,
        plain_result: PlainResult::LogList,
        ..model(
            Operation::LogsList,
            &["logs"],
            "List sanitized operational records newest first.",
            CommandKind::Observation,
            Session {
                gates: &[],
                ..observing(AfterHandoff::NoTab)
            },
        )
    },
    Command {
        arguments: LOG_ARGUMENTS,
        common_options: LOG_EXPORT_OPTIONS,
        plain_result: PlainResult::LogExport("content"),
        ..model(
            Operation::LogsExport,
            &["logs", "export"],
            "Export sanitized operational records as JSON Lines.",
            CommandKind::Observation,
            Session {
                gates: &[],
                ..observing(AfterHandoff::NoTab)
            },
        )
    },
    Command {
        arguments: &[positional(
            ArgumentName::RequestId,
            "REQUEST_ID",
            ValueType::Identifier,
        )],
        common_options: STATUS_OPTIONS,
        ..model(
            Operation::RequestStatus,
            &["request", "status"],
            "Get the final outcome of an earlier request.",
            CommandKind::Observation,
            Session {
                gates: &[],
                recovery_tags: &[RecoveryTag::RequestStatus],
                ..observing(AfterHandoff::NoTab)
            },
        )
    },
    Command {
        arguments: &[
            option(
                ArgumentName::SinceMs,
                "--since",
                "DURATION",
                ValueType::Duration {
                    maximum: milliseconds(316224000000),
                    default: milliseconds(604800000),
                },
            ),
            switch(ArgumentName::ByLaunch, "--by-launch"),
        ],
        common_options: REPORT_OPTIONS,
        output_bound: OutputBound::List("rows"),
        plain_result: PlainResult::DetectionReport,
        ..maintenance(
            Operation::DetectionReport,
            &["detection", "report"],
            "Report page load challenge and block rates per site.",
            CommandKind::Observation,
        )
    },
    Command {
        arguments: &[option(
            ArgumentName::SinceMs,
            "--since",
            "DURATION",
            ValueType::Duration {
                maximum: milliseconds(316224000000),
                default: milliseconds(604800000),
            },
        )],
        common_options: REPORT_OPTIONS,
        plain_result: PlainResult::UsageReport,
        ..maintenance(
            Operation::UsageReport,
            &["report", "usage"],
            "Report how agents move between commands: retry loops, what follows each \
            error, late downloads, the first action after a handoff, and which \
            observation minted the refs used. Local only.",
            CommandKind::Observation,
        )
    },
    Command {
        plain_result: PlainResult::Field("report"),
        timeout: Some(Timeout::of(10000)),
        ..maintenance(
            Operation::MachineSetup,
            &["machine", "identity"],
            "Show the machine identity the browser presents, measured from this machine, \
            and apply a change while the browser is stopped.",
            CommandKind::Action,
        )
    },
    Command {
        timeout: Some(Timeout::of(10000)),
        ..maintenance(
            Operation::ViewSetup,
            &["setup"],
            "Interactive only. Set up the live view's tailnet node when one is \
            configured: its name, the Tailscale sign-in, the MagicDNS and HTTPS \
            certificate checks, and its key expiry.",
            CommandKind::Action,
        )
    },
    Command {
        plain_result: PlainResult::Field("report"),
        ..maintenance(
            Operation::ViewStatus,
            &["view", "status"],
            "Show whether the live view can open: the mode, the tailnet node's state and \
            key expiry, and why the view is unavailable.",
            CommandKind::Observation,
        )
    },
    Command {
        plain_result: PlainResult::SecurityStatus,
        ..maintenance(
            Operation::SecurityStatus,
            &["security", "status"],
            "Show the patched Firefox version, the newest Firefox release on its line, \
            how long it has been behind, and whether browsing is paused for a security \
            update.",
            CommandKind::Observation,
        )
    },
    Command {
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
                    maximum: milliseconds(3600000),
                    default: None,
                },
            ),
            required_switch(ArgumentName::NextFailure, "--next-failure"),
        ],
        plain_result: PlainResult::Field("warning"),
        timeout: Some(Timeout::of(10000)),
        ..maintenance(
            Operation::DiagnosticsCaptureStart,
            &["diagnostics", "capture", "start"],
            "Start a one-failure capture for at most one hour. Artifacts may contain \
            authenticated page data.",
            CommandKind::Action,
        )
    },
    Command {
        plain_result: PlainResult::CaptureStatus,
        ..maintenance(
            Operation::DiagnosticsCaptureStatus,
            &["diagnostics", "capture", "status"],
            "Show whether a diagnostics capture is active.",
            CommandKind::Observation,
        )
    },
    Command {
        timeout: Some(Timeout::of(10000)),
        ..maintenance(
            Operation::DiagnosticsCaptureStop,
            &["diagnostics", "capture", "stop"],
            "Stop the active diagnostics capture.",
            CommandKind::Action,
        )
    },
    Command {
        timeout: Some(Timeout::of(10000)),
        ..maintenance(
            Operation::DiagnosticsCapturePurge,
            &["diagnostics", "capture", "purge"],
            "Purge stored diagnostics artifacts.",
            CommandKind::Action,
        )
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
        index += 1;
    }
}

const _: () = validate(&COMMANDS);
