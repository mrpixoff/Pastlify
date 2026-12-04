//! Vision-framework OCR for cached images.
//!
//! NOTE(AI): Vision calls are synchronous and can take hundreds of milliseconds
//! on a large screenshot, so callers must dispatch `extract_text` to a worker
//! thread.  Only the pure ordering helper is unit-tested; the framework calls
//! are exercised manually on macOS.

use std::path::Path;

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

#[allow(dead_code)] // NOTE(AI): menu wiring consumes this in a later task.
pub fn extract_text(path: &Path, language: Language) -> Result<String, OcrError> {
    use objc2::rc::Retained;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSAutoreleasePool, NSData, NSDictionary, NSString};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
    };

    let bytes = std::fs::read(path).map_err(OcrError::Read)?;

    // SAFETY: NSAutoreleasePool::new has the standard alloc/init signature; the
    // retained pool drains when this function returns.
    let _pool = unsafe { NSAutoreleasePool::new() };

    let data = NSData::with_bytes(&bytes);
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
    let languages: Vec<Retained<NSString>> = match language {
        Language::En => vec![NSString::from_str("en-US")],
        Language::Ru => vec![NSString::from_str("ru-RU"), NSString::from_str("en-US")],
    };
    let language_array = NSArray::from_retained_slice(&languages);
    request.setRecognitionLanguages(&language_array);

    let super_request: Retained<VNRequest> = request.clone().into_super().into_super();
    let requests = NSArray::from_retained_slice(&[super_request]);
    handler
        .performRequests_error(&requests)
        .map_err(|error| OcrError::Vision(error.localizedDescription().to_string()))?;

    let mut lines = Vec::new();
    if let Some(results) = request.results() {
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

    let text = assemble_lines(&lines);
    if text.trim().is_empty() {
        return Err(OcrError::Empty);
    }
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
}
