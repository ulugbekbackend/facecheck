//! Response bodies. They are also the schemas of the OpenAPI document.

use axum::Json;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use facecheck_core::{BBox, DetectedFace, QualityMetrics, QualityReport};
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::repo::verifications::VerificationRow;

pub const REPLAYED_HEADER: &str = "idempotent-replayed";

/// Measured values behind a quality verdict. `null` means not measured.
#[derive(Debug, Serialize, ToSchema)]
pub struct MetricsOut {
    pub face_width: f64,
    pub detector_score: f64,
    pub sharpness: Option<f64>,
    pub brightness: Option<f64>,
    pub yaw_ratio: Option<f64>,
    pub roll_degrees: Option<f64>,
}

impl From<&QualityMetrics> for MetricsOut {
    fn from(m: &QualityMetrics) -> Self {
        Self {
            face_width: m.face_width,
            detector_score: m.detector_score,
            sharpness: m.sharpness,
            brightness: m.brightness,
            yaw_ratio: m.yaw_ratio,
            roll_degrees: m.roll_degrees,
        }
    }
}

pub fn metrics_json(metrics: &QualityMetrics) -> Value {
    serde_json::to_value(MetricsOut::from(metrics)).unwrap_or_default()
}

/// Quality verdict for one face.
#[derive(Debug, Serialize, ToSchema)]
pub struct QualityOut {
    /// True when no problem was found.
    pub ok: bool,
    /// 0 to 1. Capped at 0.49 when there is any problem.
    pub score: f64,
    /// Problems found, e.g. `face_too_small`, `blurry`, `too_dark`, `head_turned`.
    pub reasons: Vec<String>,
    pub metrics: MetricsOut,
}

impl From<&QualityReport> for QualityOut {
    fn from(q: &QualityReport) -> Self {
        Self {
            ok: q.ok,
            score: q.score,
            reasons: q.reasons.iter().map(|r| (*r).to_owned()).collect(),
            metrics: MetricsOut::from(&q.metrics),
        }
    }
}

/// Face box in pixels of the uploaded image.
#[derive(Debug, Serialize, ToSchema)]
pub struct BBoxOut {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<&BBox> for BBoxOut {
    fn from(b: &BBox) -> Self {
        Self {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FaceOut {
    pub bbox: BBoxOut,
    pub detection_score: f64,
    pub quality: QualityOut,
}

impl From<&DetectedFace> for FaceOut {
    fn from(f: &DetectedFace) -> Self {
        Self {
            bbox: BBoxOut::from(&f.bbox),
            detection_score: f.detection_score,
            quality: QualityOut::from(&f.quality),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DetectOut {
    pub faces: Vec<FaceOut>,
    pub model_name: String,
    pub model_version: String,
    pub duration_ms: i32,
}

/// Result of a verification.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(example = json!({
    "id": "0b6e1a3c-5f0e-4f7a-9d52-3c1f6f3f2a10",
    "is_match": true,
    "score": 0.71,
    "threshold": 0.363,
    "decision": "match",
    "model_name": "sface",
    "model_version": "yunet-2023mar+sface-2021dec",
    "duration_ms": 48
}))]
pub struct VerifyBody {
    pub id: Uuid,
    /// True only for the `match` decision.
    pub is_match: bool,
    /// Cosine similarity, higher means more alike.
    pub score: f64,
    pub threshold: f64,
    /// `match`, `review` (just below the threshold) or `no_match`.
    pub decision: String,
    pub model_name: String,
    pub model_version: String,
    pub duration_ms: i32,
}

/// Result of checking a photo against an enrolled subject.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SubjectVerifyBody {
    #[serde(flatten)]
    pub base: VerifyBody,
    pub subject_id: Uuid,
    /// How many enrolled photos were compared. `null` in an idempotent replay.
    pub templates_compared: Option<usize>,
}

/// A JSON reply that announces when it is a replay of an earlier request.
pub struct Idempotent<T> {
    pub body: T,
    pub replayed: bool,
}

impl<T: Serialize> IntoResponse for Idempotent<T> {
    fn into_response(self) -> Response {
        let mut response = (StatusCode::OK, Json(self.body)).into_response();
        if self.replayed {
            response
                .headers_mut()
                .insert(REPLAYED_HEADER, HeaderValue::from_static("true"));
        }
        response
    }
}

/// A stored verification.
#[derive(Debug, Serialize, ToSchema)]
pub struct VerificationOut {
    pub id: Uuid,
    pub subject_id: Option<Uuid>,
    /// `pair` or `subject`.
    #[serde(rename = "type")]
    pub kind: String,
    /// `success`, `no_face`, `multiple_faces`, `low_quality` or `error`.
    pub status: String,
    pub decision: Option<String>,
    pub is_match: Option<bool>,
    pub score: Option<f64>,
    pub threshold: Option<f64>,
    pub model_name: Option<String>,
    pub model_version: Option<String>,
    pub error_code: Option<String>,
    pub duration_ms: i32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl From<VerificationRow> for VerificationOut {
    fn from(r: VerificationRow) -> Self {
        Self {
            id: r.id,
            subject_id: r.subject_id,
            kind: r.kind,
            status: r.status,
            decision: r.decision,
            is_match: r.is_match,
            score: r.score,
            threshold: r.threshold,
            model_name: r.model_name,
            model_version: r.model_version,
            error_code: r.error_code,
            duration_ms: r.duration_ms,
            created_at: r.created_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VerificationList {
    pub items: Vec<VerificationOut>,
    /// Pass this as `cursor` to get the next page. `null` on the last page.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StatusOut {
    pub status: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ReadyOut {
    pub status: String,
    pub model_name: String,
    pub model_version: String,
}

/// The body of every error response.
#[derive(Debug, Serialize, ToSchema)]
#[schema(example = json!({
    "error": {
        "code": "no_face",
        "message": "No face found in the image",
        "details": { "image": 2 }
    }
}))]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorDetail {
    /// Stable machine-readable code, e.g. `no_face` or `rate_limited`.
    pub code: String,
    pub message: String,
    /// Extra data that depends on the code (e.g. `faces`, `reasons`, `limit_bytes`).
    #[schema(value_type = Object)]
    pub details: Value,
}
