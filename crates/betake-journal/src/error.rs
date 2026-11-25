use crate::vocabulary::{UsageTable, ValueKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("journal timestamps must lie between years 1 and 9999")]
    Timestamp,
    #[error("{0} must be between 0 and 9223372036854775807")]
    Negative(&'static str),
    #[error("workspace scope must use a broker workspace ID")]
    Workspace,
    #[error("{0} must be a UUID")]
    Uuid(&'static str),
    #[error("{0} must be a declared value")]
    Undeclared(&'static str),
    #[error("operation must be declared or use the sanitized unknown value")]
    Operation,
    #[error("error code must be a stable operation code")]
    ErrorCode,
    #[error("successful events cannot carry an error code")]
    SucceededWithError,
    #[error("request events require a trace ID")]
    Trace,
    #[error("request durations are not available in this phase")]
    Duration,
    #[error("only terminal request events carry an outcome, error code, or usage")]
    NotTerminal,
    #[error("terminal request events require an outcome")]
    Outcome,
    #[error("failed browser events require a failure, and only they carry one")]
    BrowserFailure,
    #[error("browser transition has an invalid previous state")]
    BrowserPrevious,
    #[error("handoff events belong to a workspace")]
    Handoff,
    #[error("only completed capture events carry an artifact ID")]
    Artifact,
    #[error("page load site must be a bounded name")]
    Site,
    #[error("a page load is recorded with its site")]
    MissingSite,
    #[error("only matched page classes carry a vendor and rule, and they require both")]
    Match,
    #[error("HTTP status must be between 100 and 599")]
    HttpStatus,
    #[error("page flags must be declared note or suspect rules")]
    PageFlags,
    #[error("launch configuration ID is malformed")]
    LaunchId,
    #[error("only challenge page loads carry a challenge outcome")]
    Challenge,
    #[error("launch configuration must be typed")]
    Launch,
    #[error("tab must be a session tab pseudonym")]
    Tab,
    #[error("ref origin and age are recorded together")]
    RefPair,
    #[error("result flags must be declared values")]
    ResultFlags,
    #[error("late downloads must name declared operations or no action")]
    LateDownload,
    #[error("hint must name declared recovery tags")]
    Hint,
    #[error("skill hash must be a short hex digest")]
    SkillHash,
    #[error("usage rollup keys do not match the table")]
    RollupKeys,
    #[error("usage rollup {column} is not a {kind} value")]
    RollupValue {
        column: &'static str,
        kind: ValueKind,
    },
    #[error("journal event exceeds the 4096-byte limit")]
    TooLarge,
    #[error("query limit must be between 1 and 1000")]
    Limit,
    #[error("before sequence must be positive")]
    Sequence,
    #[error("report period must be between 1 and 3660 days")]
    ReportDays,
    #[error("retention age and bytes must be positive")]
    Retention,
    #[error("days are written as YYYY-MM-DD")]
    Day,
    #[error("page class must be a declared value")]
    PageClass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JournalError {
    #[error("journal directory could not be created safely")]
    DirectoryNotCreated,
    #[error("journal directory is unavailable")]
    DirectoryUnavailable,
    #[error("journal directory has unsafe type, ownership, or permissions")]
    DirectoryUnsafe,
    #[error("journal file is unavailable")]
    FileUnavailable,
    #[error("journal file has unsafe type, ownership, or permissions")]
    FileUnsafe,
    #[error("journal storage is corrupt or incompatible")]
    Storage,
    #[error("journal integrity check failed")]
    Integrity,
    #[error("journal schema is missing or malformed")]
    Schema,
    #[error("journal schema columns are missing or malformed")]
    Columns,
    #[error("journal schema migration failed")]
    Migration,
    #[error("journal schema version is unsupported")]
    Version,
    #[error("journal schema is missing the detection tables")]
    Tables,
    #[error("journal schema is missing the immutability guard")]
    Guard,
    #[error("journal records are malformed")]
    Records,
    #[error("journal retention failed")]
    Retention,
    #[error("journal append failed")]
    Append,
    #[error("journal query failed")]
    Query,
    #[error("journal health query failed")]
    Health,
    #[error("journal rollup query failed")]
    Rollups,
    #[error("rollup {table} holds a value that is not a {kind}")]
    RollupValue { table: UsageTable, kind: ValueKind },
    #[error("journal report failed")]
    Report,
    #[error("journal breaker query failed")]
    BreakerQuery,
    #[error("journal breaker write failed")]
    BreakerWrite,
    #[error("journal pacing write failed")]
    PacingWrite,
    #[error("journal date arithmetic left the years 1 to 9999")]
    OutOfRange,
    #[error(transparent)]
    Invalid(#[from] Invalid),
}
