//! Standalone face detection, quality assessment and embedding library.

use opencv::core;

/// Returns the OpenCV build information string (used to verify the build flags).
pub fn opencv_build_info() -> opencv::Result<String> {
    core::get_build_information()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_info_reports_expected_features() {
        let info = opencv_build_info().expect("build information");
        println!("{info}");
        assert!(info.contains("5.1.0"), "unexpected OpenCV version");
    }
}
