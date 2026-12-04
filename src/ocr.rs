//! Vision-framework OCR for cached images.
//!
//! NOTE(AI): Vision calls are synchronous and can take hundreds of milliseconds
//! on a large screenshot, so callers must dispatch `extract_text` to a worker
//! thread.  Only the pure ordering helper is unit-tested; the framework calls
//! are exercised manually on macOS.

use std::path::Path;

use objc2_foundation::{NSData, NSDictionary};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};

use crate::storage::Language;

#[derive(Clone, Debug, PartialEq)]
pub struct OcrLine {
    pub x: f64,
    pub y: f64,
    pub text: String,
}

#[derive(Debug)]
pub enum OcrError {
    Read(std::io::Error),
    Vision(String),
    Empty,
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(error) => write!(f, "could not read image: {error}"),
            Self::Vision(reason) => write!(f, "text recognition failed: {reason}"),
            Self::Empty => f.write_str("no text found"),
        }
    }
}

impl std::error::Error for OcrError {}

/// Vision space is bottom-left origin, so "top to bottom" means descending `y`
/// and "left to right" means ascending `x`.  Lines are trimmed and blank lines
/// are dropped; every visible line becomes one output line.
#[allow(dead_code)] // NOTE(AI): menu wiring consumes this in a later task.
pub fn assemble_lines(lines: &[OcrLine]) -> String {
    let mut ordered: Vec<&OcrLine> = lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    ordered.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    ordered
        .iter()
        .map(|line| line.text.trim())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Vision needs at least one Latin language alongside Russian; the preferred
/// language stays first so recognition/correction favours the UI language.
fn ocr_languages(language: Language) -> [&'static str; 2] {
    match language {
        Language::Ru => ["ru-RU", "en-US"],
        Language::En => ["en-US", "ru-RU"],
    }
}

/// Re-decode the cached PNG and emit a clean 8-bit PNG.  Some clipboard images
/// carry display profiles or bit depths that `VNImageRequestHandler` reads as
/// an unsupported image; passing NSBitmapImageRep output avoids that path.
fn normalized_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let data = NSData::with_bytes(bytes);
    let rep = NSBitmapImageRep::imageRepWithData(&data)?;
    let properties = NSDictionary::new();
    // SAFETY: NSBitmapImageRepPropertyKey / AnyObject are the documented
    // dictionary types for this call, and an empty dictionary is valid.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    Some(png.to_vec())
}

#[allow(dead_code)] // NOTE(AI): menu wiring consumes this in a later task.
pub fn extract_text(path: &Path, language: Language) -> Result<String, OcrError> {
    use objc2::rc::Retained;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSAutoreleasePool, NSString};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
    };

    let bytes = std::fs::read(path).map_err(OcrError::Read)?;

    // SAFETY: NSAutoreleasePool::new has the standard alloc/init signature; the
    // retained pool drains when this function returns.
    let _pool = unsafe { NSAutoreleasePool::new() };

    // Prefer the normalized representation; if AppKit cannot decode the file,
    // let Vision produce the authoritative error from the original bytes.
    let normalized = normalized_png(&bytes);
    let image_bytes = normalized.as_deref().unwrap_or(&bytes);
    let data = NSData::with_bytes(image_bytes);
    let options = NSDictionary::new();
    let handler = VNImageRequestHandler::initWithData_options(
        VNImageRequestHandler::alloc(),
        &data,
        &options,
    );

    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setUsesLanguageCorrection(true);
    request.setAutomaticallyDetectsLanguage(true);
    let language_codes = ocr_languages(language);
    let languages: Vec<Retained<NSString>> = language_codes
        .iter()
        .map(|code| NSString::from_str(code))
        .collect();
    let language_array = NSArray::from_retained_slice(&languages);
    request.setRecognitionLanguages(&language_array);

    let super_request: Retained<VNRequest> = request.clone().into_super().into_super();
    let requests = NSArray::from_retained_slice(&[super_request]);
    if let Err(error) = handler.performRequests_error(&requests) {
        let reason = error.localizedDescription().to_string();
        eprintln!("Pastlify: OCR Vision request failed: {reason}");
        return Err(OcrError::Vision(reason));
    }

    let mut lines = Vec::new();
    match request.results() {
        Some(results) => {
            for observation in results.iter() {
                let candidates = observation.topCandidates(1);
                let Some(candidate) = candidates.firstObject() else {
                    continue;
                };
                // SAFETY: boundingBox is documented for VNObservation and has no
                // additional pointer requirements.
                let bounds = unsafe { observation.boundingBox() };
                lines.push(OcrLine {
                    x: bounds.origin.x,
                    y: bounds.origin.y,
                    text: candidate.string().to_string(),
                });
            }
        }
        None => {
            eprintln!("Pastlify: OCR Vision returned no results array");
            return Err(OcrError::Vision(
                "Vision returned no results array".to_string(),
            ));
        }
    }

    let text = assemble_lines(&lines);
    if text.trim().is_empty() {
        eprintln!("Pastlify: OCR found no text in {}", path.display());
        return Err(OcrError::Empty);
    }
    eprintln!(
        "Pastlify: OCR recognized {} line(s) in {}",
        lines.len(),
        path.display()
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_top_to_bottom_then_left_to_right() {
        let lines = vec![
            OcrLine {
                x: 0.5,
                y: 0.4,
                text: "lower".into(),
            },
            OcrLine {
                x: 0.8,
                y: 0.9,
                text: "top-right".into(),
            },
            OcrLine {
                x: 0.1,
                y: 0.9,
                text: "top-left".into(),
            },
        ];
        assert_eq!(assemble_lines(&lines), "top-left\ntop-right\nlower");
    }

    #[test]
    fn empty_lines_are_not_emitted() {
        let lines = vec![
            OcrLine {
                x: 0.0,
                y: 1.0,
                text: "  a  ".into(),
            },
            OcrLine {
                x: 0.0,
                y: 0.5,
                text: "   ".into(),
            },
        ];
        assert_eq!(assemble_lines(&lines), "a");
    }

    #[test]
    fn ocr_languages_include_russian_and_english() {
        assert_eq!(ocr_languages(Language::Ru), ["ru-RU", "en-US"]);
        assert_eq!(ocr_languages(Language::En), ["en-US", "ru-RU"]);
    }

    #[test]
    fn normalizes_png_bytes_for_vision() {
        let png = include_bytes!("../Resources/AppIcon_1024.png");
        let normalized = normalized_png(png).expect("AppKit should decode the app icon");
        assert!(normalized.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    #[ignore]
    fn live_ocr_on_screenshot() {
        let path = Path::new("screenshot-en.png");
        let text = extract_text(path, Language::En).expect("OCR should find text");
        eprintln!("OCR RESULT:\n{text}");
        assert!(text.to_lowercase().contains("pastlify"));
    }

    #[test]
    #[ignore]
    fn live_ocr_russian_with_english_settings() {
        let path = Path::new("screenshot-ru.png");
        let text = extract_text(path, Language::En).expect("OCR should find text");
        eprintln!("OCR RU RESULT:\n{text}");
        assert!(text.to_lowercase().contains("pastlify"));
    }
}
