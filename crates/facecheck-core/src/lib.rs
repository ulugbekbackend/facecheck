//! Standalone face detection, quality assessment and embedding library.

pub mod engine;
pub mod error;
pub mod fake;
pub mod image;
pub mod quality;

pub use engine::{
    BBox, DEFAULT_THRESHOLD, DetectedFace, EMBEDDING_DIM, EmbedResult, Embedding, EngineConfig,
    FaceEngine, MODEL_NAME, MODEL_VERSION, SFaceEngine,
};
pub use error::FaceError;
pub use quality::{QualityConfig, QualityMetrics, QualityReport, RawFace, assess_quality};

use opencv::core;

/// Returns the OpenCV build information string (used to verify the build flags).
pub fn opencv_build_info() -> opencv::Result<String> {
    core::get_build_information()
}

#[cfg(test)]
pub(crate) mod testutil {
    use opencv::core::{CV_8UC3, Mat, Scalar, Vector};
    use opencv::imgcodecs;
    use opencv::prelude::*;

    /// Deterministic high-contrast noise image (sharp, mid brightness).
    pub fn noise(w: i32, h: i32) -> Mat {
        let mut img =
            Mat::new_rows_cols_with_default(h, w, CV_8UC3, Scalar::all(0.0)).expect("mat");
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for byte in img.data_bytes_mut().expect("bytes") {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *byte = (state >> 56) as u8;
        }
        img
    }

    pub fn flat(w: i32, h: i32, value: f64) -> Mat {
        Mat::new_rows_cols_with_default(h, w, CV_8UC3, Scalar::all(value)).expect("mat")
    }

    pub fn encode(ext: &str, img: &Mat) -> Vec<u8> {
        let mut buf = Vector::<u8>::new();
        assert!(imgcodecs::imencode_def(ext, img, &mut buf).expect("encode"));
        buf.to_vec()
    }
}
