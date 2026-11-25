#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Crash {
    #[error("AdvisoryError")]
    AdvisoryError,
    #[error("AttributeError")]
    AttributeError,
    #[error("HTTPException")]
    HTTPException,
    #[error("IndexError")]
    IndexError,
    #[error("IncompleteRead")]
    IncompleteRead,
    #[error("InvalidURL")]
    InvalidURL,
    #[error("KeyError")]
    KeyError,
    #[error("LineTooLong")]
    LineTooLong,
    #[error("OverflowError")]
    OverflowError,
    #[error("RecursionError")]
    RecursionError,
    #[error("TypeError")]
    TypeError,
    #[error("ValueError")]
    ValueError,
}
