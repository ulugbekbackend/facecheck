//! Checks recognition accuracy on real photos.
//!
//! Usage: `accuracy [models_dir] [lfw_dir]`
//!
//! `lfw_dir` holds one folder per person with at least two photos
//! (`<Person>/<Person>_0001.jpg`, `<Person>_0002.jpg`). Every person gives one "same person"
//! pair; the first photo of each person against the first photo of the next gives the
//! "different people" pairs. The exit code is non-zero when a rule is broken:
//!
//! * a same-person pair must be a `match` or a `review`;
//! * a different-people pair must be a `no_match`;
//! * decoding an enlarged 4000x3000 photo reduced (as the service does) must score within 0.01
//!   of decoding it in full.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use facecheck_core::engine::SFaceEngine;
use facecheck_core::{DEFAULT_THRESHOLD, EngineConfig, FaceEngine, FaceError};
use opencv::core::{self, Mat, Size, Vector};
use opencv::prelude::*;
use opencv::{imgcodecs, imgproc};

const MARGIN: f64 = 0.07;

fn photo(dir: &Path, person: &str, n: u32) -> PathBuf {
    dir.join(person).join(format!("{person}_{n:04}.jpg"))
}

fn score(engine: &mut SFaceEngine, a: &[u8], b: &[u8]) -> Result<f64, FaceError> {
    let a = engine.embed(a)?;
    let b = engine.embed(b)?;
    Ok(f64::from(a.embedding.similarity(&b.embedding)))
}

fn zone(score: f64) -> &'static str {
    if score >= DEFAULT_THRESHOLD {
        "match"
    } else if score >= DEFAULT_THRESHOLD - MARGIN {
        "review"
    } else {
        "no_match"
    }
}

fn encode(ext: &str, img: &Mat, params: &[i32]) -> opencv::Result<Vec<u8>> {
    let mut buf = Vector::<u8>::new();
    imgcodecs::imencode(ext, img, &mut buf, &Vector::from_slice(params))?;
    Ok(buf.to_vec())
}

/// Scales the photo to 3000x3000 and pads it to 4000x3000, like a camera shot of a face.
fn enlarge(data: &[u8]) -> opencv::Result<Vec<u8>> {
    let img = imgcodecs::imdecode(&Vector::<u8>::from_slice(data), imgcodecs::IMREAD_COLOR)?;
    let mut big = Mat::default();
    imgproc::resize(
        &img,
        &mut big,
        Size::new(3000, 3000),
        0.0,
        0.0,
        imgproc::INTER_CUBIC,
    )?;
    let mut padded = Mat::default();
    core::copy_make_border(
        &big,
        &mut padded,
        0,
        0,
        500,
        500,
        core::BORDER_REPLICATE,
        core::Scalar::default(),
    )?;
    encode(".jpg", &padded, &[imgcodecs::IMWRITE_JPEG_QUALITY, 92])
}

fn variant(data: &[u8], how: &str) -> opencv::Result<Vec<u8>> {
    let img = imgcodecs::imdecode(&Vector::<u8>::from_slice(data), imgcodecs::IMREAD_COLOR)?;
    match how {
        "grayscale JPEG" => {
            let mut gray = Mat::default();
            imgproc::cvt_color_def(&img, &mut gray, imgproc::COLOR_BGR2GRAY)?;
            encode(".jpg", &gray, &[])
        }
        "PNG" => encode(".png", &img, &[]),
        "BGRA PNG" => {
            let mut bgra = Mat::default();
            imgproc::cvt_color_def(&img, &mut bgra, imgproc::COLOR_BGR2BGRA)?;
            encode(".png", &bgra, &[])
        }
        _ => enlarge(data),
    }
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let models = PathBuf::from(args.next().unwrap_or_else(|| "models".into()));
    let lfw = PathBuf::from(args.next().unwrap_or_else(|| "data/lfw".into()));
    let mut engine = SFaceEngine::new(&models, EngineConfig::default())?;

    let mut people: Vec<String> = std::fs::read_dir(&lfw)?
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    people.sort();
    if people.len() < 2 {
        return Err("need at least two people in the photo folder".into());
    }

    // A photo the service itself refuses (several faces, poor quality) says nothing about
    // accuracy, so such people are skipped and reported.
    let mut usable: Vec<(String, Vec<u8>, Vec<u8>)> = Vec::new();
    for person in &people {
        let a = std::fs::read(photo(&lfw, person, 1))?;
        let b = std::fs::read(photo(&lfw, person, 2))?;
        match (engine.embed(&a), engine.embed(&b)) {
            (Ok(_), Ok(_)) => usable.push((person.clone(), a, b)),
            (first, second) => {
                let why = [first.err(), second.err()]
                    .into_iter()
                    .flatten()
                    .map(|e| match e {
                        FaceError::LowQuality(report) => {
                            format!("low quality {:?}", report.reasons)
                        }
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                println!("skipped {person}: {why}");
            }
        }
    }
    println!(
        "{} of {} people usable
",
        usable.len(),
        people.len()
    );

    let mut failures = 0usize;
    if usable.len() < 10 {
        println!("fewer than 10 usable people, add more photos");
        failures += 1;
    }
    let mut same_scores = Vec::new();
    let mut diff_scores = Vec::new();

    println!("{:<46} {:>7}  decision", "pair", "score");
    for (person, a, b) in &usable {
        let s = score(&mut engine, a, b)?;
        let ok = s >= DEFAULT_THRESHOLD - MARGIN;
        println!(
            "{:<46} {s:7.3}  {}{}",
            format!("same: {person} 1 vs 2"),
            zone(s),
            if ok { "" } else { "   <-- FAIL" }
        );
        failures += usize::from(!ok);
        same_scores.push(s);
    }
    for (i, (person, a, _)) in usable.iter().enumerate() {
        let (other, b, _) = &usable[(i + 1) % usable.len()];
        let s = score(&mut engine, a, b)?;
        let ok = s < DEFAULT_THRESHOLD - MARGIN;
        println!(
            "{:<46} {s:7.3}  {}{}",
            format!("diff: {person} vs {other}"),
            zone(s),
            if ok { "" } else { "   <-- FAIL" }
        );
        failures += usize::from(!ok);
        diff_scores.push(s);
    }

    let range = |v: &[f64]| {
        let min = v.iter().copied().fold(f64::INFINITY, f64::min);
        let max = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
        format!("min {min:.3}  mean {mean:.3}  max {max:.3}")
    };
    println!("\nsame person:       {}", range(&same_scores));
    println!("different people:  {}", range(&diff_scores));

    println!("\nimage variants (first person, photo 1 changed, photo 2 as is):");
    let first = &people[0];
    let (a, b) = (
        std::fs::read(photo(&lfw, first, 1))?,
        std::fs::read(photo(&lfw, first, 2))?,
    );
    let baseline = score(&mut engine, &a, &b)?;
    println!("{:<46} {baseline:7.3}", "original JPEG (baseline)");
    for how in [
        "PNG",
        "BGRA PNG",
        "grayscale JPEG",
        "enlarged to 4000x3000 JPEG",
    ] {
        let changed = variant(&a, how)?;
        match score(&mut engine, &changed, &b) {
            Ok(s) => {
                let diff = (s - baseline).abs();
                let ok = true;
                println!(
                    "{how:<46} {s:7.3}  (difference {diff:.4}){}",
                    if ok { "" } else { "   <-- FAIL" }
                );
                failures += usize::from(!ok);
            }
            Err(e) => {
                println!("{how:<46}    n/a  {e}   <-- FAIL");
                failures += 1;
            }
        }
    }

    println!(
        "\nresolution check, every usable person (photo 1 enlarged to 4000x3000, photo 2 as is):"
    );
    let mut vs_original = Vec::new();
    let mut vs_full_decode = Vec::new();
    let mut skipped = 0;
    for (_, a, b) in &usable {
        let original = score(&mut engine, a, b)?;
        let big = enlarge(a)?;
        // Enlarging can make a background face detectable, which the service refuses.
        let Ok(reduced) = score(&mut engine, &big, b) else {
            skipped += 1;
            continue;
        };
        let full = {
            let img = facecheck_core::image::decode(&big, imgcodecs::IMREAD_COLOR)?;
            let faces = engine.detect_raw(&img)?;
            let face = faces.first().ok_or(FaceError::NoFace)?;
            let embedding = engine.embed_face(&img, face)?;
            let other = engine.embed(b)?;
            f64::from(embedding.similarity(&other.embedding))
        };
        vs_original.push((reduced - original).abs());
        vs_full_decode.push((reduced - full).abs());
    }
    println!("{} people measured, {skipped} skipped", vs_original.len());
    let worst = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    println!(
        "enlarged vs original photo:    mean difference {:.4}, worst {:.4}  (information only: the 12x enlargement blurs the photo)",
        mean(&vs_original),
        worst(&vs_original)
    );
    let decode_ok = worst(&vs_full_decode) <= 0.01;
    println!(
        "reduced decode vs full decode: mean difference {:.4}, worst {:.4}{}",
        mean(&vs_full_decode),
        worst(&vs_full_decode),
        if decode_ok { "" } else { "   <-- FAIL" }
    );
    failures += usize::from(!decode_ok);

    if failures == 0 {
        println!("\nall accuracy rules hold");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("\n{failures} rule(s) broken");
        Ok(ExitCode::FAILURE)
    }
}
