use crate::argument::{Argument, ArgumentName, CommonOption, Milliseconds, ValueType};
use crate::engine::{Engine, Installed, TabKind};
use crate::named::named;
use crate::operation::Operation;
use crate::recovery::RecoveryTag;
use crate::runs_on::RunsOn;
use crate::table::COMMANDS;

named! {
    pub enum CommandKind {
        Observation = "observation",
        Action = "action",
    }
}

named! {
    pub enum InputLane {
        NotRequired = "not_required",
        Required = "required",
    }
}

named! {
    pub enum Gate {
        BrowserRunning = "browser_running",
    }
}

named! {
    pub enum AfterHandoff {
        NoTab = "no_tab",
        Unguarded = "unguarded",
        ReplacesPage = "replaces_page",
        ShowsPage = "shows_page",
        NeedsRefOrView = "needs_ref_or_view",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputBound {
    Unbounded,
    Content(&'static str),
    List(&'static str),
}

impl OutputBound {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unbounded => "none",
            Self::Content(_) => "content",
            Self::List(_) => "list",
        }
    }

    pub const fn field(self) -> Option<&'static str> {
        match self {
            Self::Unbounded => None,
            Self::Content(field) | Self::List(field) => Some(field),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlainResult {
    Nothing,
    Content(&'static str),
    Field(&'static str),
    Navigation,
    ActionChanges,
    MatchList,
    LogList,
    LogExport(&'static str),
    CaptureStatus,
    CaptureStopped,
    CapturePurged,
    SecurityStatus,
    TabList,
    TabClosed,
    DetectionReport,
    UsageReport,
    SearchResults,
    FetchPages,
    Image,
    ImageMatches,
    ImageChange,
    RoundTurns,
    Saved,
    Handoff,
    HandoffStarted,
    LateDownloads,
}

impl PlainResult {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nothing => "none",
            Self::Content(_) => "content",
            Self::Field(_) => "field",
            Self::Navigation => "navigation",
            Self::ActionChanges => "action_changes",
            Self::MatchList => "match_list",
            Self::LogList => "log_list",
            Self::LogExport(_) => "log_export",
            Self::CaptureStatus => "capture_status",
            Self::CaptureStopped => "capture_stopped",
            Self::CapturePurged => "capture_purged",
            Self::SecurityStatus => "security_status",
            Self::TabList => "tab_list",
            Self::TabClosed => "tab_closed",
            Self::DetectionReport => "detection_report",
            Self::UsageReport => "usage_report",
            Self::SearchResults => "search_results",
            Self::FetchPages => "fetch_pages",
            Self::Image => "image",
            Self::ImageMatches => "image_matches",
            Self::ImageChange => "image_change",
            Self::RoundTurns => "round_turns",
            Self::Saved => "saved",
            Self::Handoff => "handoff",
            Self::HandoffStarted => "handoff_started",
            Self::LateDownloads => "late_downloads",
        }
    }

    pub const fn field(self) -> Option<&'static str> {
        match self {
            Self::Content(field) | Self::Field(field) | Self::LogExport(field) => Some(field),
            Self::Nothing
            | Self::Navigation
            | Self::ActionChanges
            | Self::MatchList
            | Self::LogList
            | Self::CaptureStatus
            | Self::CaptureStopped
            | Self::CapturePurged
            | Self::SecurityStatus
            | Self::TabList
            | Self::TabClosed
            | Self::DetectionReport
            | Self::UsageReport
            | Self::SearchResults
            | Self::FetchPages
            | Self::Image
            | Self::ImageMatches
            | Self::ImageChange
            | Self::RoundTurns
            | Self::Saved
            | Self::Handoff
            | Self::HandoffStarted
            | Self::LateDownloads => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeout {
    pub default: Milliseconds,
    pub per_text_character: Option<Milliseconds>,
    pub expiry_detail: Option<&'static str>,
}

impl Timeout {
    pub(crate) const fn of(milliseconds: u64) -> Self {
        Self {
            default: Milliseconds::of(milliseconds),
            per_text_character: None,
            expiry_detail: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub after_handoff: AfterHandoff,
    pub input_lane: InputLane,
    pub gates: &'static [Gate],
    pub targets_existing_tab: bool,
    pub recovery_tags: &'static [RecoveryTag],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Model(Session),
    Maintenance,
}

impl Audience {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Model(_) => "model",
            Self::Maintenance => "maintenance",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub operation: Operation,
    pub path: &'static [&'static str],
    pub summary: &'static str,
    pub details: Option<&'static str>,
    pub audience: Audience,
    pub kind: CommandKind,
    pub arguments: &'static [Argument],
    pub common_options: &'static [CommonOption],
    pub output_bound: OutputBound,
    pub plain_result: PlainResult,
    pub timeout: Option<Timeout>,
    pub exclusive: &'static [&'static [ArgumentName]],
}

impl Command {
    pub const fn session(&self) -> Option<&Session> {
        match &self.audience {
            Audience::Model(session) => Some(session),
            Audience::Maintenance => None,
        }
    }

    pub fn accepts(&self, option: CommonOption) -> bool {
        self.common_options.contains(&option)
            || (option == CommonOption::Full && self.output_bound != OutputBound::Unbounded)
    }

    pub fn accepted_common_options(&self) -> impl Iterator<Item = CommonOption> {
        CommonOption::ALL
            .iter()
            .copied()
            .filter(|option| self.accepts(*option))
    }

    pub fn request_arguments(&self) -> impl Iterator<Item = &'static Argument> {
        self.arguments.iter().chain(
            self.accepted_common_options()
                .filter(|option| !matches!(option, CommonOption::Json | CommonOption::Debug))
                .map(CommonOption::argument),
        )
    }

    pub const fn runs_on(&self) -> RunsOn {
        self.operation.runs_on()
    }

    pub fn offered_engines(&self, installed: Installed) -> impl Iterator<Item = Engine> {
        self.runs_on()
            .engines(installed)
            .filter(|engine| engine.kind() == TabKind::Lab)
    }

    fn words(&self, engines: Option<&str>) -> String {
        let full = self
            .accepts(CommonOption::Full)
            .then(|| CommonOption::Full.argument());
        let mut words: Vec<String> = vec!["betake".to_owned()];
        words.extend(self.path.iter().map(|word| (*word).to_owned()));
        words.extend(self.arguments.iter().chain(full).map(|argument| {
            argument.usage_naming(engines.filter(|_| argument.value() == Some(ValueType::Engine)))
        }));
        words.join(" ")
    }

    pub fn syntax(&self) -> String {
        self.words(None)
    }

    pub fn syntax_on(&self, installed: Installed) -> String {
        let engines = self
            .offered_engines(installed)
            .map(Engine::name)
            .collect::<Vec<_>>()
            .join("|");
        self.words(Some(engines.as_str()).filter(|names| !names.is_empty()))
    }
}

pub fn commands() -> impl Iterator<Item = &'static Command> {
    COMMANDS.iter()
}

#[cfg(test)]
mod tests {
    use crate::operation::Operation;

    #[test]
    fn request_arguments_follow_the_declared_order() {
        let names: Vec<&str> = Operation::PageFindRole
            .command()
            .request_arguments()
            .map(|argument| argument.name.name())
            .collect();
        assert_eq!(
            vec![
                "role",
                "name",
                "limit",
                "with_url",
                "full",
                "tab_id",
                "timeout_ms",
                "queue_timeout_ms"
            ],
            names
        );
    }
}
