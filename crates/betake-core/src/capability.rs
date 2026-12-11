use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    Core,
    Observe,
    PageScript,
    PageData,
    PageSignals,
    PageActivity,
    View,
    Input,
    Uploads,
    Dialogs,
    Downloads,
    FrameStream,
    EncodedStream,
    HandoffInput,
    Window,
    PrivateJars,
    SerialInput,
    Credentials,
    Passkeys,
    Cookies,
}

impl Capability {
    pub const ALL: [Self; 20] = [
        Self::Core,
        Self::Observe,
        Self::PageScript,
        Self::PageData,
        Self::PageSignals,
        Self::PageActivity,
        Self::View,
        Self::Input,
        Self::Uploads,
        Self::Dialogs,
        Self::Downloads,
        Self::FrameStream,
        Self::EncodedStream,
        Self::HandoffInput,
        Self::Window,
        Self::PrivateJars,
        Self::SerialInput,
        Self::Credentials,
        Self::Passkeys,
        Self::Cookies,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Observe => "observe",
            Self::PageScript => "page_script",
            Self::PageData => "page_data",
            Self::PageSignals => "page_signals",
            Self::PageActivity => "page_activity",
            Self::View => "view",
            Self::Input => "input",
            Self::Uploads => "uploads",
            Self::Dialogs => "dialogs",
            Self::Downloads => "downloads",
            Self::FrameStream => "frame_stream",
            Self::EncodedStream => "encoded_stream",
            Self::HandoffInput => "handoff_input",
            Self::Window => "window",
            Self::PrivateJars => "private_jars",
            Self::SerialInput => "serial_input",
            Self::Credentials => "credentials",
            Self::Passkeys => "passkeys",
            Self::Cookies => "cookies",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == text)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
