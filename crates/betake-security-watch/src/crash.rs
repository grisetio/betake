#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Crash {
    #[error("AdvisoryError")]
    AdvisoryError,
    #[error("AttributeError")]
    AttributeError,
    #[error("IndexError")]
    IndexError,
    #[error("InvalidURL")]
    InvalidURL,
    #[error("KeyError")]
    KeyError,
    #[error("OverflowError")]
    OverflowError,
    #[error("RecursionError")]
    RecursionError,
    #[error("TypeError")]
    TypeError,
    #[error("ValueError")]
    ValueError,
}
