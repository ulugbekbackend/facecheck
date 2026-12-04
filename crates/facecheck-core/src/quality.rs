//! Face quality assessment.

use opencv::core::{self, CV_64F, Mat, Rect, Size};
use opencv::imgproc;
use opencv::prelude::*;

use crate::error::FaceError;
use crate::image::ensure_bgr;

/// Thresholds used by [`assess_quality`].
#[derive(Debug, Clone)]
pub struct QualityConfig {
    pub min_face_width: f64,
    pub min_sharpness: f64,
    pub min_brightness: f64,
    pub max_brightness: f64,
    pub min_detector_score: f64,
    pub max_yaw_ratio: f64,
    pub max_roll_degrees: f64,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            min_face_width: 80.0,
            min_sharpness: 50.0,
            min_brightness: 50.0,
            max_brightness: 210.0,
            min_detector_score: 0.6,
            max_yaw_ratio: 0.45,
            max_roll_degrees: 30.0,
        }
    }
}

/// A face as returned by the detector: one 15-value row
/// `x, y, w, h, 5 x (landmark x, y), score` in decoded-image pixels.
#[derive(Debug, Clone, Copy)]
pub struct RawFace(pub [f32; 15]);

impl RawFace {
    pub fn x(&self) -> f64 {
        f64::from(self.0[0])
    }
    pub fn y(&self) -> f64 {
        f64::from(self.0[1])
    }
    pub fn width(&self) -> f64 {
        f64::from(self.0[2])
    }
    pub fn height(&self) -> f64 {
        f64::from(self.0[3])
    }
    pub fn score(&self) -> f64 {
        f64::from(self.0[14])
    }
    /// Landmark `i`: 0 right eye, 1 left eye, 2 nose, 3 right mouth corner, 4 left mouth corner.
    pub fn landmark(&self, i: usize) -> (f64, f64) {
        (f64::from(self.0[4 + 2 * i]), f64::from(self.0[5 + 2 * i]))
    }
}

/// Measured values behind a quality verdict. Fields that could not be measured are `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QualityMetrics {
    pub face_width: f64,
    pub detector_score: f64,
    pub sharpness: Option<f64>,
    pub brightness: Option<f64>,
    pub yaw_ratio: Option<f64>,
    pub roll_degrees: Option<f64>,
}

/// Quality verdict for one face.
#[derive(Debug, Clone, PartialEq)]
pub struct QualityReport {
    pub ok: bool,
    pub score: f64,
    pub reasons: Vec<&'static str>,
    pub metrics: QualityMetrics,
}

fn clip01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

/// Assesses a detected face. `scale` is `decoded_width / original_width`.
pub fn assess_quality(
    image: &Mat,
    face: &RawFace,
    cfg: &QualityConfig,
    scale: f64,
) -> Result<QualityReport, FaceError> {
    let image = ensure_bgr(image)?;
    let mut reasons: Vec<&'static str> = Vec::new();
    let face_width = face.width() / scale;
    let score = face.score();
    let mut metrics = QualityMetrics {
        face_width,
        detector_score: score,
        ..QualityMetrics::default()
    };
    let mut sub = vec![clip01(face_width / 120.0), clip01(score)];

    if face_width < cfg.min_face_width {
        reasons.push("face_too_small");
    }
    if score < cfg.min_detector_score {
        reasons.push("low_detector_confidence");
    }

    let (iw, ih) = (image.cols(), image.rows());
    let x0 = (face.x() as i32).max(0);
    let y0 = (face.y() as i32).max(0);
    let x1 = ((face.x() + face.width()) as i32).min(iw);
    let y1 = ((face.y() + face.height()) as i32).min(ih);
    if x1 <= x0 || y1 <= y0 {
        reasons.push("face_out_of_frame");
    } else {
        let crop = Mat::roi(&*image, Rect::new(x0, y0, x1 - x0, y1 - y0))?;
        let mut gray = Mat::default();
        imgproc::cvt_color_def(&crop, &mut gray, imgproc::COLOR_BGR2GRAY)?;
        let mut small = Mat::default();
        imgproc::resize(
            &gray,
            &mut small,
            Size::new(112, 112),
            0.0,
            0.0,
            imgproc::INTER_AREA,
        )?;
        let mut lap = Mat::default();
        imgproc::laplacian_def(&small, &mut lap, CV_64F)?;
        let (mut mean, mut std) = (Mat::default(), Mat::default());
        core::mean_std_dev_def(&lap, &mut mean, &mut std)?;
        let sd = *std.at_2d::<f64>(0, 0)?;
        let sharpness = sd * sd;
        let brightness = core::mean_def(&small)?[0];
        metrics.sharpness = Some(sharpness);
        metrics.brightness = Some(brightness);
        sub.push(clip01(sharpness / 100.0));
        if sharpness < cfg.min_sharpness {
            reasons.push("blurry");
        }
        if brightness < cfg.min_brightness {
            reasons.push("too_dark");
        }
        if brightness > cfg.max_brightness {
            reasons.push("too_bright");
        }
    }

    let (rx, ry) = face.landmark(0);
    let (lx, ly) = face.landmark(1);
    let (nx, _) = face.landmark(2);
    let (dx, dy) = (lx - rx, ly - ry);
    let eye_dist = dx.hypot(dy);
    if eye_dist > 0.0 {
        let yaw = (nx - (rx + lx) / 2.0).abs() / eye_dist;
        let roll = dy.atan2(dx).to_degrees().abs();
        metrics.yaw_ratio = Some(yaw);
        metrics.roll_degrees = Some(roll);
        if yaw > cfg.max_yaw_ratio {
            reasons.push("head_turned");
        }
        if roll > cfg.max_roll_degrees {
            reasons.push("head_tilted");
        }
    }

    let min_sub = sub.iter().copied().fold(f64::INFINITY, f64::min);
    let score = if reasons.is_empty() {
        min_sub
    } else {
        min_sub.min(0.49)
    };
    Ok(QualityReport {
        ok: reasons.is_empty(),
        score,
        reasons,
        metrics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{flat, noise};

    /// A well-framed face on a 400x400 canvas, 200 px wide.
    fn good_face() -> RawFace {
        let (x, y, w, h) = (100.0, 100.0, 200.0, 200.0);
        RawFace([
            x, y, w, h, 160.0, 160.0, // right eye
            240.0, 160.0, // left eye
            200.0, 200.0, // nose
            170.0, 250.0, // right mouth corner
            230.0, 250.0, // left mouth corner
            0.9,
        ])
    }

    fn reasons(image: &Mat, face: &RawFace) -> Vec<&'static str> {
        assess_quality(image, face, &QualityConfig::default(), 1.0)
            .unwrap()
            .reasons
    }

    #[test]
    fn good_face_is_ok() {
        let report = assess_quality(
            &noise(400, 400),
            &good_face(),
            &QualityConfig::default(),
            1.0,
        )
        .unwrap();
        assert!(report.ok, "{:?}", report.reasons);
        assert!(report.reasons.is_empty());
        assert!(report.score > 0.5);
        assert_eq!(report.metrics.yaw_ratio, Some(0.0));
        assert_eq!(report.metrics.roll_degrees, Some(0.0));
        assert!(report.metrics.sharpness.unwrap() > 50.0);
    }

    #[test]
    fn small_face() {
        let mut face = good_face();
        face.0[2] = 50.0;
        assert!(reasons(&noise(400, 400), &face).contains(&"face_too_small"));
    }

    #[test]
    fn scale_changes_the_original_width() {
        // 200 px in a half-size decode means a 400 px face in the original.
        let report = assess_quality(
            &noise(400, 400),
            &good_face(),
            &QualityConfig::default(),
            0.5,
        )
        .unwrap();
        assert_eq!(report.metrics.face_width, 400.0);
    }

    #[test]
    fn low_detector_confidence() {
        let mut face = good_face();
        face.0[14] = 0.5;
        assert!(reasons(&noise(400, 400), &face).contains(&"low_detector_confidence"));
    }

    #[test]
    fn face_outside_the_frame() {
        let mut face = good_face();
        face.0[0] = 1000.0;
        assert!(reasons(&noise(400, 400), &face).contains(&"face_out_of_frame"));
    }

    #[test]
    fn blurry_dark_and_bright() {
        let face = good_face();
        assert!(reasons(&flat(400, 400, 128.0), &face).contains(&"blurry"));
        let dark = reasons(&flat(400, 400, 5.0), &face);
        assert!(dark.contains(&"too_dark") && dark.contains(&"blurry"));
        assert!(reasons(&flat(400, 400, 250.0), &face).contains(&"too_bright"));
    }

    #[test]
    fn turned_head() {
        let mut face = good_face();
        face.0[8] = 250.0; // nose far from the eye midpoint
        assert!(reasons(&noise(400, 400), &face).contains(&"head_turned"));
    }

    #[test]
    fn tilted_head() {
        let mut face = good_face();
        face.0[7] = 260.0; // left eye much lower than the right one
        assert!(reasons(&noise(400, 400), &face).contains(&"head_tilted"));
    }

    #[test]
    fn any_reason_caps_the_score() {
        let mut face = good_face();
        face.0[14] = 0.5;
        let report =
            assess_quality(&noise(400, 400), &face, &QualityConfig::default(), 1.0).unwrap();
        assert!(!report.ok);
        assert!(report.score <= 0.49);
    }
}
