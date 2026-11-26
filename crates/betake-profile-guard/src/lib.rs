mod authority;
mod clock;
mod error;
mod host;
mod native_lock;
mod private;
mod probe;
mod processes;
mod proof;
mod python;
mod record;
#[cfg(feature = "recorded")]
mod recorded;
mod table;
#[cfg(test)]
mod tests;

pub use authority::{Authority, ProfileLease, Unreleased};
pub use clock::{Clock, SystemClock};
pub use error::{ProfileGuardError, ReleaseError};
pub use probe::{ProcessProbe, SystemProbe};
pub use processes::{
    BrowserProcesses, CloseOutcome, ClosePhase, CloseRefused, GracefulWindow, Membership,
    PollIntervalNotPositive, ShutdownPolicy,
};
pub use proof::{ExitProof, LeftoversCleared};
#[cfg(feature = "recorded")]
pub use recorded::RecordedTable;
pub use table::{
    PROCESS_COLUMNS, ProcessKey, ProcessRecord, ProcessTable, ProcessTableError, PsProcessTable,
    STATE_COLUMNS, Signal, parse_process_states, parse_process_table,
};
