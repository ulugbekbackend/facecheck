//! Measures the time of each pipeline stage.
//!
//! Usage: `bench [models_dir] [image ...]`
//!
//! Without images, synthetic 250x250 and 4000x3000 JPEGs are generated. Synthetic images
//! contain no face, so the recognizer is timed on a synthetic aligned 112x112 crop.

use std::path::{Path, PathBuf};
use std::time::Instant;

use facecheck_core::engine::SFaceEngine;
use facecheck_core::image::decode_for_analysis;
use facecheck_core::{EngineConfig, QualityConfig, RawFace, assess_quality};
use opencv::core::{CV_8UC3, Mat, Scalar, Vector};
use opencv::imgcodecs;
use opencv::prelude::*;

const WARMUP: usize = 3;
const ITERATIONS: usize = 20;

fn median_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn time_ms<T>(mut f: impl FnMut() -> T) -> f64 {
    for _ in 0..WARMUP {
        f();
    }
    let samples = (0..ITERATIONS)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    median_ms(samples)
}

fn synthetic_jpeg(w: i32, h: i32) -> opencv::Result<Vec<u8>> {
    let mut img = Mat::new_rows_cols_with_default(h, w, CV_8UC3, Scalar::all(0.0))?;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for (i, byte) in img.data_bytes_mut()?.iter_mut().enumerate() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        // Smooth gradient plus mild noise: compresses like a photo, not like white noise.
        *byte = ((i / 3 % 256) as u8 / 2).wrapping_add((state >> 61) as u8);
    }
    let mut buf = Vector::<u8>::new();
    imgcodecs::imencode(
        ".jpg",
        &img,
        &mut buf,
        &Vector::from_slice(&[imgcodecs::IMWRITE_JPEG_QUALITY, 90]),
    )?;
    Ok(buf.to_vec())
}

fn bench_one(
    engine: &mut SFaceEngine,
    name: &str,
    data: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let (image, scale) = decode_for_analysis(data)?;
    println!(
        "\n{name}: {} KB, decoded {}x{} (scale {scale})",
        data.len() / 1024,
        image.cols(),
        image.rows()
    );

    let decode = time_ms(|| decode_for_analysis(data).map(|_| ()));
    let detect = time_ms(|| engine.detect_raw(&image).map(|_| ()));

    let face = RawFace([
        10.0, 10.0, 100.0, 100.0, 40.0, 50.0, 80.0, 50.0, 60.0, 70.0, 45.0, 90.0, 75.0, 90.0, 0.9,
    ]);
    let quality = if image.cols() >= 120 && image.rows() >= 120 {
        time_ms(|| assess_quality(&image, &face, &QualityConfig::default(), scale).map(|_| ()))
    } else {
        f64::NAN
    };

    let aligned = Mat::new_rows_cols_with_default(112, 112, CV_8UC3, Scalar::all(120.0))?;
    let sface = time_ms(|| engine.feature_from_aligned(&aligned).map(|_| ()));

    println!("  decode   {decode:8.2} ms");
    println!("  yunet    {detect:8.2} ms");
    println!("  quality  {quality:8.2} ms");
    println!("  sface    {sface:8.2} ms");
    println!(
        "  total    {:8.2} ms (one image, medians)",
        decode + detect + quality.max(0.0) + sface
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let models: PathBuf = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("models"));
    let mut engine = SFaceEngine::new(&models, EngineConfig::default())?;

    let paths: Vec<String> = args.collect();
    if paths.is_empty() {
        bench_one(&mut engine, "synthetic 250x250", &synthetic_jpeg(250, 250)?)?;
        bench_one(
            &mut engine,
            "synthetic 4000x3000 (12 MP)",
            &synthetic_jpeg(4000, 3000)?,
        )?;
    } else {
        for path in paths {
            let data = std::fs::read(Path::new(&path))?;
            bench_one(&mut engine, &path, &data)?;
        }
    }
    Ok(())
}
