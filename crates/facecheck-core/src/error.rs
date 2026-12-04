use crate::quality::QualityReport;

/// Errors produced by the face pipeline.
#[derive(Debug, thiserror::Error)]
pub enum FaceError {
    /// The input is not a usable JPEG/PNG image.
    #[error("{0}")]
    InvalidImage(String),
    /// No face was found in the image.
    #[error("No face found in the image")]
    NoFace,
    /// More than one face was found and a single one was required.
    #[error("Multiple faces found in the image")]
    MultipleFaces { faces: usize },
    /// The face was found but its quality is too low.
    #[error("Face quality is too low")]
    LowQuality(QualityReport),
    /// Model files are missing or could not be loaded.
    #[error("{0}")]
    Model(String),
    /// Any other OpenCV failure.
    #[error("OpenCV error: {0}")]
    OpenCv(#[from] opencv::Error),
}

impl FaceError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidImage(_) => "invalid_image",
            Self::NoFace => "no_face",
            Self::MultipleFaces { .. } => "multiple_faces",
            Self::LowQuality(_) => "low_quality",
            Self::Model(_) | Self::OpenCv(_) => "internal_error",
        }
    }
}
