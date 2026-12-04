//! Image header parsing, safe decoding and basic conversions.

use std::borrow::Cow;

use opencv::core::{CV_8U, Mat, Size};
use opencv::imgcodecs;
use opencv::imgproc;
use opencv::prelude::*;

use crate::error::FaceError;

/// Largest accepted image, in pixels (50 MP).
pub const MAX_PIXELS: u64 = 50_000_000;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn be_u16(data: &[u8], pos: usize) -> u32 {
    u32::from(u16::from_be_bytes([data[pos], data[pos + 1]]))
}

fn be_u32(data: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
}

/// Returns `(width, height)` of a PNG or JPEG without decoding it.
pub fn read_image_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() >= 24 && data[..8] == PNG_SIGNATURE {
        return Some((be_u32(data, 16), be_u32(data, 20)));
    }
    if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xD8 {
        return jpeg_size(data);
    }
    None
}

fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut pos = 2usize;
    while pos + 1 < data.len() {
        if data[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = data[pos + 1];
        match marker {
            0xFF => pos += 1,
            0x01 | 0xD0..=0xD8 => pos += 2,
            // End of image or start of scan before any frame header.
            0xD9 | 0xDA => return None,
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                if pos + 9 > data.len() {
                    return None;
                }
                let height = be_u16(data, pos + 5);
                let width = be_u16(data, pos + 7);
                return Some((width, height));
            }
            _ => {
                if pos + 4 > data.len() {
                    return None;
                }
                pos += 2 + be_u16(data, pos + 2) as usize;
            }
        }
    }
    None
}

/// Decodes a JPEG/PNG with the given `imread` flag, validating the header first.
pub fn decode(data: &[u8], flag: i32) -> Result<Mat, FaceError> {
    decode_with_limit(data, flag, MAX_PIXELS)
}

pub(crate) fn decode_with_limit(data: &[u8], flag: i32, max_pixels: u64) -> Result<Mat, FaceError> {
    if data.is_empty() {
        return Err(FaceError::InvalidImage("Empty image data".into()));
    }
    let (w, h) = read_image_size(data).ok_or_else(|| {
        FaceError::InvalidImage(
            "Cannot read the image size, only JPEG and PNG are supported".into(),
        )
    })?;
    if u64::from(w) * u64::from(h) > max_pixels {
        return Err(FaceError::InvalidImage(format!(
            "Image is too large ({w}x{h}), the limit is {} MP",
            max_pixels / 1_000_000
        )));
    }
    let cannot_decode = || FaceError::InvalidImage("Cannot decode image".into());
    let buf = Mat::from_slice(data).map_err(|_| cannot_decode())?;
    let img = imgcodecs::imdecode(&buf, flag).map_err(|_| cannot_decode())?;
    if img.empty() {
        return Err(cannot_decode());
    }
    Ok(img)
}

/// Picks the JPEG reduction factor (8, 4 or 2) that keeps the width at 1280 px or more.
pub(crate) fn reduction_factor(width: u32) -> Option<u32> {
    [8u32, 4, 2].into_iter().find(|f| width / f >= 1280)
}

/// Decodes for analysis. Large JPEGs are decoded at reduced size.
///
/// Returns the image and the `decoded_width / original_width` scale.
pub fn decode_for_analysis(data: &[u8]) -> Result<(Mat, f64), FaceError> {
    let size = read_image_size(data);
    let is_jpeg = data.starts_with(&[0xFF, 0xD8]);
    if let (Some((w, _)), true) = (size, is_jpeg)
        && let Some(factor) = reduction_factor(w)
    {
        let flag = match factor {
            8 => imgcodecs::IMREAD_REDUCED_COLOR_8,
            4 => imgcodecs::IMREAD_REDUCED_COLOR_4,
            _ => imgcodecs::IMREAD_REDUCED_COLOR_2,
        };
        let img = decode(data, flag)?;
        let scale = f64::from(img.cols()) / f64::from(w);
        return Ok((img, scale));
    }
    Ok((decode(data, imgcodecs::IMREAD_COLOR)?, 1.0))
}

/// Converts to 3-channel 8-bit BGR. Borrows when the image is already in that form.
pub fn ensure_bgr(img: &Mat) -> Result<Cow<'_, Mat>, FaceError> {
    let mut current: Cow<'_, Mat> = Cow::Borrowed(img);
    if img.depth() != CV_8U {
        let mut out = Mat::default();
        img.convert_to_def(&mut out, CV_8U)?;
        current = Cow::Owned(out);
    }
    let code = match current.channels() {
        1 => imgproc::COLOR_GRAY2BGR,
        4 => imgproc::COLOR_BGRA2BGR,
        _ => return Ok(current),
    };
    let mut out = Mat::default();
    imgproc::cvt_color_def(&*current, &mut out, code)?;
    Ok(Cow::Owned(out))
}

/// Shrinks the image to at most `max_width` pixels wide (area interpolation).
///
/// Returns the image and the applied ratio (`new_width / old_width`).
pub fn limit_width(img: &Mat, max_width: i32) -> Result<(Cow<'_, Mat>, f64), FaceError> {
    let (w, h) = (img.cols(), img.rows());
    if w <= max_width {
        return Ok((Cow::Borrowed(img), 1.0));
    }
    let new_h = (f64::from(h) * f64::from(max_width) / f64::from(w)).round() as i32;
    let mut out = Mat::default();
    imgproc::resize(
        img,
        &mut out,
        Size::new(max_width, new_h.max(1)),
        0.0,
        0.0,
        imgproc::INTER_AREA,
    )?;
    Ok((Cow::Owned(out), f64::from(max_width) / f64::from(w)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{encode, flat, noise};
    use opencv::core::{CV_8UC1, CV_8UC4, Scalar};

    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut v = PNG_SIGNATURE.to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v
    }

    fn jpeg_header(w: u16, h: u16) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&[0x03, 0x01, 0x22, 0x00]);
        v
    }

    fn message(err: FaceError) -> String {
        match err {
            FaceError::InvalidImage(m) => m,
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn size_of_png_and_jpeg() {
        assert_eq!(read_image_size(&png_header(640, 480)), Some((640, 480)));
        assert_eq!(read_image_size(&jpeg_header(640, 480)), Some((640, 480)));
        let real = encode(".jpg", &noise(37, 21));
        assert_eq!(read_image_size(&real), Some((37, 21)));
        let real = encode(".png", &noise(37, 21));
        assert_eq!(read_image_size(&real), Some((37, 21)));
    }

    #[test]
    fn size_of_invalid_data_is_none() {
        assert_eq!(read_image_size(&[]), None);
        assert_eq!(read_image_size(b"GIF89a\x01\x00\x01\x00"), None);
        assert_eq!(read_image_size(&PNG_SIGNATURE), None);
        assert_eq!(read_image_size(&[0xFF, 0xD8]), None);
        assert_eq!(read_image_size(&[0xFF, 0xD8, 0xFF, 0xC0, 0x00]), None);
        assert_eq!(read_image_size(b"BM\x00\x00\x00\x00"), None);
    }

    #[test]
    fn huge_headers_are_rejected_without_decoding() {
        for data in [png_header(30000, 30000), jpeg_header(30000, 30000)] {
            let msg = message(decode(&data, imgcodecs::IMREAD_COLOR).unwrap_err());
            assert_eq!(msg, "Image is too large (30000x30000), the limit is 50 MP");
        }
    }

    #[test]
    fn unreadable_headers_are_rejected() {
        let no_sof = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xD9];
        for data in [&no_sof[..], b"BM\x00\x00\x00\x00\x00\x00"] {
            let msg = message(decode(data, imgcodecs::IMREAD_COLOR).unwrap_err());
            assert_eq!(
                msg,
                "Cannot read the image size, only JPEG and PNG are supported"
            );
        }
        let msg = message(decode(&[], imgcodecs::IMREAD_COLOR).unwrap_err());
        assert_eq!(msg, "Empty image data");
    }

    #[test]
    fn truncated_body_cannot_be_decoded() {
        let msg = message(decode(&png_header(10, 10), imgcodecs::IMREAD_COLOR).unwrap_err());
        assert_eq!(msg, "Cannot decode image");
    }

    #[test]
    fn pixel_limit_boundary() {
        let data = encode(".png", &noise(30, 20));
        assert!(decode_with_limit(&data, imgcodecs::IMREAD_COLOR, 600).is_ok());
        assert!(decode_with_limit(&data, imgcodecs::IMREAD_COLOR, 599).is_err());
    }

    #[test]
    fn reduction_factor_rules() {
        assert_eq!(reduction_factor(800), None);
        assert_eq!(reduction_factor(2559), None);
        assert_eq!(reduction_factor(2560), Some(2));
        assert_eq!(reduction_factor(3000), Some(2));
        assert_eq!(reduction_factor(6000), Some(4));
        assert_eq!(reduction_factor(12000), Some(8));
    }

    #[test]
    fn jpeg_is_decoded_reduced() {
        for (width, expected) in [(3000, 0.5), (6000, 0.25), (12000, 0.125)] {
            let data = encode(".jpg", &flat(width, 16, 120.0));
            let (img, scale) = decode_for_analysis(&data).unwrap();
            assert_eq!(scale, expected, "width {width}");
            assert_eq!(f64::from(img.cols()), f64::from(width) * expected);
        }
    }

    #[test]
    fn small_jpeg_and_any_png_are_decoded_in_full() {
        for width in [800, 2559] {
            let data = encode(".jpg", &flat(width, 16, 120.0));
            let (img, scale) = decode_for_analysis(&data).unwrap();
            assert_eq!((scale, img.cols()), (1.0, width));
        }
        let data = encode(".png", &flat(3000, 16, 120.0));
        let (img, scale) = decode_for_analysis(&data).unwrap();
        assert_eq!((scale, img.cols()), (1.0, 3000));
    }

    #[test]
    fn limit_width_shrinks_only_wide_images() {
        let wide = flat(1000, 500, 10.0);
        let (out, ratio) = limit_width(&wide, 640).unwrap();
        assert_eq!((out.cols(), out.rows()), (640, 320));
        assert!((ratio - 0.64).abs() < 1e-9);

        let narrow = flat(600, 500, 10.0);
        let (out, ratio) = limit_width(&narrow, 640).unwrap();
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(ratio, 1.0);
    }

    #[test]
    fn gray_and_bgra_become_bgr() {
        let gray = Mat::new_rows_cols_with_default(8, 8, CV_8UC1, Scalar::all(5.0)).unwrap();
        assert_eq!(ensure_bgr(&gray).unwrap().channels(), 3);
        let bgra = Mat::new_rows_cols_with_default(8, 8, CV_8UC4, Scalar::all(5.0)).unwrap();
        assert_eq!(ensure_bgr(&bgra).unwrap().channels(), 3);
        let bgr = flat(8, 8, 5.0);
        assert!(matches!(ensure_bgr(&bgr).unwrap(), Cow::Borrowed(_)));
    }
}
