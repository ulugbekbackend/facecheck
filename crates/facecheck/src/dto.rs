//! Response bodies shared by several endpoints.

use axum::Json;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use facecheck_core::{BBox, DetectedFace, QualityMetrics, QualityReport};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub const REPLAYED_HEADER: &str = "idempotent-replayed";

pub fn metrics_json(metrics: &QualityMetrics) -> Value {
    json!({
        "face_width": metrics.face_width,
        "detector_score": metrics.detector_score,
        "sharpness": metrics.sharpness,
        "brightness": metrics.brightness,
        "yaw_ratio": metrics.yaw_ratio,
        "roll_degrees": metrics.roll_degrees,
    })
}

pub fn quality_json(quality: &QualityReport) -> Value {
    json!({
        "ok": quality.ok,
        "score": quality.score,
        "reasons": quality.reasons,
        "metrics": metrics_json(&quality.metrics),
    })
}

pub fn bbox_json(bbox: &BBox) -> Value {
    json!({ "x": bbox.x, "y": bbox.y, "width": bbox.width, "height": bbox.height })
}

pub fn face_json(face: &DetectedFace) -> Value {
    json!({
        "bbox": bbox_json(&face.bbox),
        "detection_score": face.detection_score,
        "quality": quality_json(&face.quality),
    })
}

/// Result of a verification.
#[derive(Debug, Clone, Serialize)]
pub struct VerifyBody {
    pub id: Uuid,
    pub is_match: bool,
    pub score: f64,
    pub threshold: f64,
    pub decision: String,
    pub model_name: String,
    pub model_version: String,
    pub duration_ms: i32,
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

/// Result of checking a photo against an enrolled subject.
#[derive(Debug, Clone, Serialize)]
pub struct SubjectVerifyBody {
    #[serde(flatten)]
    pub base: VerifyBody,
    pub subject_id: Uuid,
    /// How many enrolled photos were compared. Unknown (`null`) in a replay.
    pub templates_compared: Option<usize>,
}
