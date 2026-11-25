use betake_observation::ObservationError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("failed to decode image: {0}")]
    Decode(String),
    #[error("failed to encode PNG image: {0}")]
    Encode(String),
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
