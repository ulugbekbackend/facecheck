//! Face engine: YuNet detector + SFace recognizer.

use std::path::Path;

use opencv::core::{self, Mat, Ptr, Size};
use opencv::imgcodecs;
use opencv::imgproc;
use opencv::objdetect::{FaceDetectorYN, FaceRecognizerSF};
use opencv::prelude::*;

use crate::error::FaceError;
use crate::image::{decode_for_analysis, ensure_bgr, limit_width};
use crate::quality::{QualityConfig, QualityReport, RawFace, assess_quality};

pub const MODEL_NAME: &str = "sface";
pub const MODEL_VERSION: &str = "yunet-2023mar+sface-2021dec";
pub const YUNET_FILE: &str = "face_detection_yunet_2023mar.onnx";
pub const SFACE_FILE: &str = "face_recognition_sface_2021dec.onnx";
pub const EMBEDDING_DIM: usize = 128;
/// Default decision threshold of SFace (cosine similarity).
pub const DEFAULT_THRESHOLD: f64 = 0.363;
/// Widest image fed to the detector.
const DETECTOR_MAX_WIDTH: i32 = 640;

/// L2-normalized face embedding.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedding(pub [f32; EMBEDDING_DIM]);

impl Embedding {
    /// Cosine similarity (a dot product, both vectors are unit length).
    pub fn similarity(&self, other: &Embedding) -> f32 {
        self.0.iter().zip(other.0.iter()).map(|(a, b)| a * b).sum()
    }

    /// 128 x f32 little-endian (512 bytes).
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != EMBEDDING_DIM * 4 {
            return None;
        }
        let mut out = [0f32; EMBEDDING_DIM];
        for (slot, chunk) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *slot = f32::from_le_bytes(*chunk);
        }
        Some(Self(out))
    }
}

/// Face box in original image pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One detected face with its quality verdict.
#[derive(Debug, Clone)]
pub struct DetectedFace {
    pub bbox: BBox,
    pub detection_score: f64,
    pub quality: QualityReport,
}

/// Result of embedding a single-face image.
#[derive(Debug, Clone)]
pub struct EmbedResult {
    pub embedding: Embedding,
    pub quality_score: f64,
}

/// Engine behavior shared by the real engine and test doubles.
pub trait FaceEngine {
    fn model_name(&self) -> &str;
    fn model_version(&self) -> &str;
    /// Finds all faces and rates their quality. No faces is not an error.
    fn detect(&mut self, data: &[u8]) -> Result<Vec<DetectedFace>, FaceError>;
    /// Embeds the single face of an image.
    fn embed(&mut self, data: &[u8]) -> Result<EmbedResult, FaceError>;
    /// Cheap liveness check of the engine.
    fn ping(&mut self) -> Result<(), FaceError>;
}

/// Engine settings.
#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    /// When several faces are found, use the largest one instead of failing.
    pub largest_face_only: bool,
    pub quality: QualityConfig,
}

/// YuNet + SFace engine. Create one per worker thread: it is not shared.
pub struct SFaceEngine {
    detector: Ptr<FaceDetectorYN>,
    recognizer: Ptr<FaceRecognizerSF>,
    cfg: EngineConfig,
    input_size: Size,
}

impl SFaceEngine {
    /// Loads both models from `models_dir`.
    ///
    /// Also limits OpenCV to one thread: parallelism comes from running several engines.
    pub fn new(models_dir: &Path, cfg: EngineConfig) -> Result<Self, FaceError> {
        let yunet = models_dir.join(YUNET_FILE);
        let sface = models_dir.join(SFACE_FILE);
        for path in [&yunet, &sface] {
            if !path.is_file() {
                return Err(FaceError::Model(format!(
                    "Model file not found: {}",
                    path.display()
                )));
            }
        }
        core::set_num_threads(1)?;
        // OpenCV 5 warns on every model load about unsupported targets; keep only errors.
        core::set_log_level(core::LogLevel::LOG_LEVEL_ERROR)?;
        let initial = Size::new(320, 320);
        let detector =
            FaceDetectorYN::create(&yunet.to_string_lossy(), "", initial, 0.7, 0.3, 50, 0, 0)
                .map_err(|e| FaceError::Model(format!("Cannot load the detector model: {e}")))?;
        let recognizer = FaceRecognizerSF::create(&sface.to_string_lossy(), "", 0, 0)
            .map_err(|e| FaceError::Model(format!("Cannot load the recognizer model: {e}")))?;
        Ok(Self {
            detector,
            recognizer,
            cfg,
            input_size: initial,
        })
    }

    /// Runs the detector on a decoded image. Coordinates are in `image` pixels.
    pub fn detect_raw(&mut self, image: &Mat) -> Result<Vec<RawFace>, FaceError> {
        let bgr = ensure_bgr(image)?;
        let (small, ratio) = limit_width(&bgr, DETECTOR_MAX_WIDTH)?;
        let size = Size::new(small.cols(), small.rows());
        if size != self.input_size {
            self.detector.set_input_size(size)?;
            self.input_size = size;
        }
        let mut faces = Mat::default();
        self.detector.detect(&*small, &mut faces)?;
        if faces.empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(faces.rows() as usize);
        for i in 0..faces.rows() {
            let row = faces.at_row::<f32>(i)?;
            let mut values = [0f32; 15];
            values.copy_from_slice(&row[..15]);
            for v in values.iter_mut().take(14) {
                *v /= ratio as f32;
            }
            out.push(RawFace(values));
        }
        Ok(out)
    }

    /// Aligns a face and computes its normalized embedding.
    ///
    /// A face much larger than the 112x112 aligned crop is first shrunk with area averaging.
    /// Cutting it straight out of a huge photo samples single pixels and aliases, which would
    /// make the same face score differently depending on the photo's resolution.
    pub fn embed_face(&mut self, image: &Mat, face: &RawFace) -> Result<Embedding, FaceError> {
        let bgr = ensure_bgr(image)?;
        let (region, row) = shrink_around_face(&bgr, face)?;
        let face_row = Mat::from_slice(&row)?;
        let mut aligned = Mat::default();
        self.recognizer
            .align_crop(&*region, &face_row, &mut aligned)?;
        self.feature_from_aligned(&aligned)
    }

    /// Embedding of an already aligned 112x112 face.
    pub fn feature_from_aligned(&mut self, aligned: &Mat) -> Result<Embedding, FaceError> {
        let mut feature = Mat::default();
        self.recognizer.feature(aligned, &mut feature)?;
        let data = feature.data_typed::<f32>()?;
        if data.len() != EMBEDDING_DIM {
            return Err(FaceError::Model(format!(
                "Unexpected embedding size: {}",
                data.len()
            )));
        }
        let norm = data.iter().map(|v| v * v).sum::<f32>().sqrt();
        let mut out = [0f32; EMBEDDING_DIM];
        for (slot, v) in out.iter_mut().zip(data) {
            *slot = if norm > 0.0 { v / norm } else { 0.0 };
        }
        Ok(Embedding(out))
    }

    /// Picks the single face to embed and checks its quality.
    fn single_face(
        &self,
        image: &Mat,
        faces: &[RawFace],
        scale: f64,
    ) -> Result<(RawFace, QualityReport), FaceError> {
        let face = match faces {
            [] => return Err(FaceError::NoFace),
            [one] => *one,
            many if self.cfg.largest_face_only => *many
                .iter()
                .max_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height())))
                .expect("non-empty slice"),
            many => return Err(FaceError::MultipleFaces { faces: many.len() }),
        };
        let quality = assess_quality(image, &face, &self.cfg.quality, scale)?;
        if !quality.ok {
            return Err(FaceError::LowQuality(quality));
        }
        Ok((face, quality))
    }
}

impl FaceEngine for SFaceEngine {
    fn model_name(&self) -> &str {
        MODEL_NAME
    }

    fn model_version(&self) -> &str {
        MODEL_VERSION
    }

    fn detect(&mut self, data: &[u8]) -> Result<Vec<DetectedFace>, FaceError> {
        let (image, scale) = decode_for_analysis(data)?;
        let faces = self.detect_raw(&image)?;
        faces
            .iter()
            .map(|face| {
                let quality = assess_quality(&image, face, &self.cfg.quality, scale)?;
                Ok(DetectedFace {
                    bbox: BBox {
                        x: face.x() / scale,
                        y: face.y() / scale,
                        width: face.width() / scale,
                        height: face.height() / scale,
                    },
                    detection_score: face.score(),
                    quality,
                })
            })
            .collect()
    }

    fn embed(&mut self, data: &[u8]) -> Result<EmbedResult, FaceError> {
        let (image, scale) = decode_for_analysis(data)?;
        let faces = self.detect_raw(&image)?;
        let (face, quality) = self.single_face(&image, &faces, scale)?;
        let embedding = self.embed_face(&image, &face)?;
        Ok(EmbedResult {
            embedding,
            quality_score: quality.score,
        })
    }

    fn ping(&mut self) -> Result<(), FaceError> {
        let blank =
            Mat::new_rows_cols_with_default(64, 64, core::CV_8UC3, core::Scalar::all(127.0))?;
        self.detect_raw(&blank).map(|_| ())
    }
}

/// Faces wider than this (pixels) are shrunk before alignment.
const ALIGN_MAX_FACE_WIDTH: f64 = 224.0;
/// Width the face is shrunk to.
const ALIGN_TARGET_FACE_WIDTH: f64 = 160.0;

/// Returns the part of the image around a large face, shrunk so the face is about
/// [`ALIGN_TARGET_FACE_WIDTH`] wide, together with the face row in that part's coordinates.
/// Small faces are returned as they are.
fn shrink_around_face<'a>(
    image: &'a Mat,
    face: &RawFace,
) -> Result<(std::borrow::Cow<'a, Mat>, [f32; 15]), FaceError> {
    if face.width() <= ALIGN_MAX_FACE_WIDTH {
        return Ok((std::borrow::Cow::Borrowed(image), face.0));
    }
    let factor = ALIGN_TARGET_FACE_WIDTH / face.width();
    let margin = face.width() * 0.75;
    let x0 = ((face.x() - margin).floor() as i32).clamp(0, image.cols() - 1);
    let y0 = ((face.y() - margin).floor() as i32).clamp(0, image.rows() - 1);
    let x1 = ((face.x() + face.width() + margin).ceil() as i32).clamp(x0 + 1, image.cols());
    let y1 = ((face.y() + face.height() + margin).ceil() as i32).clamp(y0 + 1, image.rows());
    let part = Mat::roi(image, core::Rect::new(x0, y0, x1 - x0, y1 - y0))?;
    let mut small = Mat::default();
    imgproc::resize(
        &part,
        &mut small,
        Size::default(),
        factor,
        factor,
        imgproc::INTER_AREA,
    )?;

    let (f, dx, dy) = (factor as f32, x0 as f32, y0 as f32);
    let mut row = face.0;
    row[2] *= f;
    row[3] *= f;
    for pair in [0usize, 4, 6, 8, 10, 12] {
        row[pair] = (row[pair] - dx) * f;
        row[pair + 1] = (row[pair + 1] - dy) * f;
    }
    Ok((std::borrow::Cow::Owned(small), row))
}

/// Reads an image file as a decoded BGR matrix (for tools and tests).
pub fn read_file(path: &Path) -> Result<Mat, FaceError> {
    let img = imgcodecs::imread(path, imgcodecs::IMREAD_COLOR)?;
    if img.empty() {
        return Err(FaceError::InvalidImage("Cannot decode image".into()));
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{encode, flat, noise};
    use std::path::PathBuf;

    fn models_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models")
    }

    /// Builds an engine, or returns `None` (skip) when the model files are absent.
    fn engine(cfg: EngineConfig) -> Option<SFaceEngine> {
        let dir = models_dir();
        if !dir.join(YUNET_FILE).is_file() || !dir.join(SFACE_FILE).is_file() {
            eprintln!("models not found, skipping");
            return None;
        }
        Some(SFaceEngine::new(&dir, cfg).expect("engine"))
    }

    fn face(x: f32, y: f32, w: f32, h: f32) -> RawFace {
        RawFace([
            x,
            y,
            w,
            h,
            x + 0.3 * w,
            y + 0.4 * h,
            x + 0.7 * w,
            y + 0.4 * h,
            x + 0.5 * w,
            y + 0.55 * h,
            x + 0.35 * w,
            y + 0.75 * h,
            x + 0.65 * w,
            y + 0.75 * h,
            0.9,
        ])
    }

    #[test]
    fn missing_models_give_a_clear_error() {
        let Err(err) =
            SFaceEngine::new(Path::new("definitely-missing-dir"), EngineConfig::default())
        else {
            panic!("must fail");
        };
        assert!(
            matches!(&err, FaceError::Model(m) if m.contains(YUNET_FILE)),
            "{err}"
        );
        assert_eq!(err.code(), "internal_error");
    }

    #[test]
    fn embedding_bytes_round_trip() {
        let mut values = [0f32; EMBEDDING_DIM];
        values[0] = 0.6;
        values[127] = -0.8;
        let emb = Embedding(values);
        let bytes = emb.to_bytes();
        assert_eq!(bytes.len(), 512);
        assert_eq!(Embedding::from_bytes(&bytes), Some(emb));
        assert_eq!(Embedding::from_bytes(&bytes[..511]), None);
    }

    #[test]
    fn similarity_is_a_dot_product() {
        let mut a = [0f32; EMBEDDING_DIM];
        a[0] = 1.0;
        let mut b = [0f32; EMBEDDING_DIM];
        b[0] = 0.5;
        b[1] = 0.5;
        assert_eq!(Embedding(a).similarity(&Embedding(b)), 0.5);
        assert_eq!(Embedding(a).similarity(&Embedding(a)), 1.0);
    }

    #[test]
    fn detect_on_synthetic_image_does_not_fail() {
        let Some(mut engine) = engine(EngineConfig::default()) else {
            return;
        };
        let data = encode(".png", &noise(300, 200));
        assert!(engine.detect(&data).unwrap().is_empty());
        assert!(matches!(engine.embed(&data), Err(FaceError::NoFace)));
        engine.ping().unwrap();
    }

    #[test]
    fn grayscale_png_is_accepted() {
        let Some(mut engine) = engine(EngineConfig::default()) else {
            return;
        };
        let mut gray = Mat::default();
        opencv::imgproc::cvt_color_def(
            &flat(120, 90, 100.0),
            &mut gray,
            opencv::imgproc::COLOR_BGR2GRAY,
        )
        .unwrap();
        let data = encode(".png", &gray);
        assert!(engine.detect(&data).unwrap().is_empty());
    }

    #[test]
    fn invalid_image_is_reported() {
        let Some(mut engine) = engine(EngineConfig::default()) else {
            return;
        };
        let Err(err) = engine.detect(b"not an image") else {
            panic!("must fail");
        };
        assert_eq!(err.code(), "invalid_image");
    }

    #[test]
    fn several_faces_fail_unless_largest_only() {
        let image = noise(400, 400);
        let faces = [
            face(20.0, 20.0, 100.0, 100.0),
            face(200.0, 100.0, 180.0, 180.0),
        ];

        let Some(strict) = engine(EngineConfig::default()) else {
            return;
        };
        let Err(err) = strict.single_face(&image, &faces, 1.0) else {
            panic!("must fail");
        };
        assert!(matches!(err, FaceError::MultipleFaces { faces: 2 }));

        let lenient = engine(EngineConfig {
            largest_face_only: true,
            ..EngineConfig::default()
        })
        .unwrap();
        let (picked, _) = lenient.single_face(&image, &faces, 1.0).unwrap();
        assert_eq!(picked.width(), 180.0);
    }

    #[test]
    fn low_quality_face_is_rejected() {
        let Some(engine) = engine(EngineConfig::default()) else {
            return;
        };
        let image = flat(400, 400, 128.0);
        let Err(err) = engine.single_face(&image, &[face(100.0, 100.0, 200.0, 200.0)], 1.0) else {
            panic!("must fail");
        };
        match err {
            FaceError::LowQuality(report) => assert!(report.reasons.contains(&"blurry")),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn embeddings_are_unit_length() {
        let Some(mut engine) = engine(EngineConfig::default()) else {
            return;
        };
        let image = noise(400, 400);
        let emb = engine
            .embed_face(&image, &face(100.0, 100.0, 200.0, 200.0))
            .unwrap();
        let norm: f32 = emb.0.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "norm {norm}");
    }
}
