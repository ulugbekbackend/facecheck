//! A deterministic engine for tests of code that sits on top of [`FaceEngine`].
//!
//! Test "images" are a valid PNG header (so size checks pass) followed by a text payload with
//! `;`-separated commands, see [`fake_image`]:
//!
//! | command     | effect                                                       |
//! |-------------|--------------------------------------------------------------|
//! | `vec:<deg>` | one good face whose embedding is `[cos, sin, 0, ...]`         |
//! | `faces:<n>` | `n` faces (0: none, 2 or more: several)                       |
//! | `lowq`      | one face with poor quality                                    |
//! | `sleep:<ms>`| the call takes that long                                      |
//! | `panic`     | the call panics                                               |
//!
//! The similarity of two `vec` faces is the cosine of the angle between them.

use std::time::Duration;

use crate::engine::{BBox, DetectedFace, EMBEDDING_DIM, EmbedResult, Embedding, FaceEngine};
use crate::error::FaceError;
use crate::image::read_image_size;
use crate::quality::{QualityMetrics, QualityReport};

pub const FAKE_MODEL_NAME: &str = "fake";
pub const FAKE_MODEL_VERSION: &str = "1";

const HEADER_LEN: usize = 24;

/// Builds a fake image with the given payload (see the module docs).
pub fn fake_image(payload: &str) -> Vec<u8> {
    let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    data.extend_from_slice(&13u32.to_be_bytes());
    data.extend_from_slice(b"IHDR");
    data.extend_from_slice(&1u32.to_be_bytes());
    data.extend_from_slice(&1u32.to_be_bytes());
    data.extend_from_slice(payload.as_bytes());
    data
}

#[derive(Debug, Default)]
struct Script {
    faces: Option<usize>,
    angle: Option<f64>,
    low_quality: bool,
    sleep_ms: u64,
    panic: bool,
}

fn parse(data: &[u8]) -> Result<Script, FaceError> {
    if data.is_empty() {
        return Err(FaceError::InvalidImage("Empty image data".into()));
    }
    if read_image_size(data).is_none() {
        return Err(FaceError::InvalidImage(
            "Cannot read the image size, only JPEG and PNG are supported".into(),
        ));
    }
    let payload = String::from_utf8_lossy(data.get(HEADER_LEN..).unwrap_or_default());
    let mut script = Script::default();
    for part in payload.split(';').map(str::trim) {
        match part.split_once(':') {
            Some(("vec", v)) => script.angle = v.trim_matches(char::from(0)).parse().ok(),
            Some(("faces", v)) => script.faces = v.parse().ok(),
            Some(("sleep", v)) => script.sleep_ms = v.parse().unwrap_or(0),
            _ if part == "lowq" => script.low_quality = true,
            _ if part == "panic" => script.panic = true,
            _ => {}
        }
    }
    Ok(script)
}

fn quality(ok: bool) -> QualityReport {
    QualityReport {
        ok,
        score: if ok { 0.9 } else { 0.3 },
        reasons: if ok { vec![] } else { vec!["blurry"] },
        metrics: QualityMetrics {
            face_width: 200.0,
            detector_score: 0.99,
            ..QualityMetrics::default()
        },
    }
}

fn embedding(angle_degrees: f64) -> Embedding {
    let mut values = [0f32; EMBEDDING_DIM];
    let radians = angle_degrees.to_radians();
    values[0] = radians.cos() as f32;
    values[1] = radians.sin() as f32;
    Embedding(values)
}

/// The test double. Holds no state.
#[derive(Debug, Default)]
pub struct FakeEngine;

impl FakeEngine {
    fn run(script: &Script) {
        if script.panic {
            panic!("fake engine panic");
        }
        if script.sleep_ms > 0 {
            std::thread::sleep(Duration::from_millis(script.sleep_ms));
        }
    }

    fn face_count(script: &Script) -> usize {
        script
            .faces
            .unwrap_or_else(|| usize::from(script.angle.is_some() || script.low_quality))
    }
}

impl FaceEngine for FakeEngine {
    fn model_name(&self) -> &str {
        FAKE_MODEL_NAME
    }

    fn model_version(&self) -> &str {
        FAKE_MODEL_VERSION
    }

    fn detect(&mut self, data: &[u8]) -> Result<Vec<DetectedFace>, FaceError> {
        let script = parse(data)?;
        Self::run(&script);
        Ok((0..Self::face_count(&script))
            .map(|i| DetectedFace {
                bbox: BBox {
                    x: 10.0 + 50.0 * i as f64,
                    y: 10.0,
                    width: 100.0,
                    height: 120.0,
                },
                detection_score: 0.99,
                quality: quality(!script.low_quality),
            })
            .collect())
    }

    fn embed(&mut self, data: &[u8]) -> Result<EmbedResult, FaceError> {
        let script = parse(data)?;
        Self::run(&script);
        match Self::face_count(&script) {
            0 => Err(FaceError::NoFace),
            1 if script.low_quality => Err(FaceError::LowQuality(quality(false))),
            1 => Ok(EmbedResult {
                embedding: embedding(script.angle.unwrap_or(0.0)),
                quality_score: 0.9,
            }),
            faces => Err(FaceError::MultipleFaces { faces }),
        }
    }

    fn ping(&mut self) -> Result<(), FaceError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_is_the_cosine_of_the_angle() {
        let mut engine = FakeEngine;
        let a = engine.embed(&fake_image("vec:0")).unwrap().embedding;
        let b = engine.embed(&fake_image("vec:60")).unwrap().embedding;
        assert!((a.similarity(&b) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn scripts_drive_the_outcome() {
        let mut engine = FakeEngine;
        assert!(matches!(
            engine.embed(&fake_image("nothing")),
            Err(FaceError::NoFace)
        ));
        assert!(matches!(
            engine.embed(&fake_image("faces:2")),
            Err(FaceError::MultipleFaces { faces: 2 })
        ));
        assert!(matches!(
            engine.embed(&fake_image("lowq")),
            Err(FaceError::LowQuality(_))
        ));
        assert_eq!(engine.detect(&fake_image("faces:3")).unwrap().len(), 3);
        assert!(engine.embed(b"junk").is_err());
    }
}
