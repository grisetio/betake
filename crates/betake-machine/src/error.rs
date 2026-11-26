use std::path::PathBuf;

use betake_private_fs::PrivateFsError;

use crate::setup::MACHINE_IDENTITY_COMMAND;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MachineIdentityError {
    #[error("the {0} is not a whole number a display presents")]
    NotWhole(&'static str),
    #[error("the {0} are not a list of names")]
    NotNames(&'static str),
    #[error("the graphics renderer is not plain text")]
    GraphicsNotPlainText,
    #[error("the available screen lies outside the screen")]
    AvailableOutsideScreen,
    #[error(
        "the pixel ratio is not one betake presents; the capture may have been taken with the page zoomed"
    )]
    PixelRatio,
    #[error("the colour depth is not one a display presents")]
    ColourDepth,
    #[error("HDR needs a colour depth above 24, and both come from one display")]
    Hdr,
    #[error("the time zone is not a known zone")]
    TimeZone,
    #[error("the languages are not distinct language tags")]
    Languages,
    #[error("the fonts are not distinct font names")]
    Fonts,
    #[error("the file is not a capture record")]
    NotACapture,
    #[error("the capture was not taken by a person in their own browser")]
    NotTakenByAPerson,
    #[error("the capture has no {0} values")]
    CaptureLacks(&'static str),
    #[error("the colour depth and pixel depth disagree")]
    DepthsDisagree,
    #[error("the capture does not say whether HDR is on")]
    HdrNotStated,
    #[error("the capture has no frame intervals")]
    NoFrameIntervals,
    #[error(
        "the frames were too uneven to name a refresh rate; capture again with the display awake and the computer idle"
    )]
    UnevenFrames,
    #[error("the stored identity has another version")]
    AnotherVersion,
    #[error("the stored identity has other fields")]
    OtherFields,
    #[error("the stored identity is malformed")]
    Malformed,
    #[error("the stored identity cannot be read safely")]
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MachineMeasureError {
    #[error(
        "{0} is not installed, so betake cannot measure this machine; install it, then run {command}",
        command = MACHINE_IDENTITY_COMMAND
    )]
    NotInstalled(&'static str),
    #[error(
        "{0} did not answer, so betake cannot measure this machine; run {command} again",
        command = MACHINE_IDENTITY_COMMAND
    )]
    DidNotAnswer(&'static str),
    #[error(
        "macOS did not describe the main display; run {} again",
        MACHINE_IDENTITY_COMMAND
    )]
    MainDisplayUndescribed,
    #[error(
        "the main display's refresh rate or usable area is unknown; wake the display, then run {}",
        MACHINE_IDENTITY_COMMAND
    )]
    MainDisplayIncomplete,
    #[error("macOS did not list its fonts; run {} again", MACHINE_IDENTITY_COMMAND)]
    FontsUnlisted,
    #[error(
        "the X display reports no refresh rate; run {} again",
        MACHINE_IDENTITY_COMMAND
    )]
    NoRefreshRate,
    #[error(
        "this machine has a display betake can only measure through an X display; start betake where DISPLAY reaches it, then run {}",
        MACHINE_IDENTITY_COMMAND
    )]
    DisplayNeedsX,
    #[error(
        "the system names no language; set LANG to a locale such as en_US.UTF-8, then run {}",
        MACHINE_IDENTITY_COMMAND
    )]
    NoLanguage,
    #[error(
        "the system time zone at /etc/localtime cannot be read; fix it, then run {}",
        MACHINE_IDENTITY_COMMAND
    )]
    TimeZoneUnreadable,
    #[error(
        "/etc/localtime names no time zone; set the system time zone, then run {}",
        MACHINE_IDENTITY_COMMAND
    )]
    NoTimeZone,
    #[error(transparent)]
    Identity(#[from] MachineIdentityError),
}

#[derive(Debug, thiserror::Error)]
pub enum MachineSetupError {
    #[error(
        "the identity stored at {} cannot be used: {reason}; remove that file, then run {} to measure this machine again",
        .path.display(),
        MACHINE_IDENTITY_COMMAND
    )]
    StoredUnusable {
        path: PathBuf,
        reason: MachineIdentityError,
    },
    #[error(
        "the data directory lies inside the betake repository, so the identity could enter version control; set BETAKE_DATA_DIR elsewhere, then run {}",
        MACHINE_IDENTITY_COMMAND
    )]
    InsideRepository,
    #[error(
        "the identity cannot be stored safely at {}: {reason}; make its directory owner-only, then run {}",
        .path.display(),
        MACHINE_IDENTITY_COMMAND
    )]
    CannotStore {
        path: PathBuf,
        reason: PrivateFsError,
    },
    #[error(transparent)]
    Identity(#[from] MachineIdentityError),
    #[error(transparent)]
    Measure(#[from] MachineMeasureError),
}
