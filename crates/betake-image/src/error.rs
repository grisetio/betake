use betake_observation::ObservationError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    BrowserCrashed,
    InvalidTarget,
    Observation(betake_observation::ErrorCode),
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BrowserCrashed => "browser_crashed",
            Self::InvalidTarget => "invalid_target",
            Self::Observation(code) => code.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("cannot identify the image as PNG or WebP")]
    Unidentified,
    #[error(
        "image size ({pixels} pixels) exceeds limit of {} pixels, could be decompression bomb DOS attack",
        2 * crate::codec::MAX_IMAGE_PIXELS
    )]
    DecompressionBomb { pixels: u64 },
    #[error("failed to decode image: {0}")]
    Decode(String),
    #[error("failed to encode PNG image: {0}")]
    Encode(String),
    #[error("image buffer is too large to allocate")]
    TooLarge,
    #[error("image dimensions must be positive")]
    InvalidDimensions,
    #[error("crop area lies outside the image")]
    InvalidCrop,
    #[error("box lies outside the image or has non-positive size")]
    InvalidBox,
    #[error("planes must share a shape of at least the minimum side")]
    ShapeMismatch,
    #[error("view mark or media counts do not match the requested targets")]
    MismatchedViewCounts,
    #[error("numeric value is not finite or out of range")]
    NonFinite,
    #[error("fft operation failed: {0}")]
    Fft(String),
    #[error(transparent)]
    Observation(#[from] ObservationError),
}

impl ImageError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unidentified
            | Self::DecompressionBomb { .. }
            | Self::Decode(_)
            | Self::Encode(_)
            | Self::TooLarge
            | Self::InvalidDimensions
            | Self::ShapeMismatch
            | Self::MismatchedViewCounts
            | Self::NonFinite
            | Self::Fft(_) => ErrorCode::BrowserCrashed,
            Self::InvalidCrop | Self::InvalidBox => ErrorCode::InvalidTarget,
            Self::Observation(error) => ErrorCode::Observation(error.code()),
        }
    }
}
