//! Apple Vision text recognition, through the objc2 bindings the workspace
//! already uses for AppKit and Accessibility. The image goes from a copied
//! CFData to a CGImage to a `VNImageRequestHandler`; nothing is written
//! anywhere, and Vision runs on this machine.

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyClass;
use objc2::AnyThread;
use objc2_core_foundation::{CFData, CGRect};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSArray, NSDictionary, NSRange, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRecognizedText, VNRequest,
    VNRequestTextRecognitionLevel,
};

use crate::{Image, Level, OcrError, PixelFormat, PixelRect, RecognizeOptions, TextLine, TextWord};

pub(crate) fn is_available() -> bool {
    if AnyClass::get(c"VNRecognizeTextRequest").is_none() {
        return false;
    }
    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        match unsafe { request.supportedRecognitionLanguagesAndReturnError() } {
            Ok(langs) => langs.iter().any(|l| l.to_string().starts_with("en")),
            Err(_) => false,
        }
    })
}

fn cg_image(image: &Image) -> Result<objc2_core_foundation::CFRetained<CGImage>, OcrError> {
    // CFData copies the bytes, so the CGImage owns its pixels for as long
    // as Vision keeps it.
    let data = CFData::from_bytes(image.pixels());
    let provider = CGDataProvider::with_cf_data(Some(&data))
        .ok_or_else(|| OcrError::InvalidImage("no data provider".into()))?;
    let space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| OcrError::InvalidImage("no RGB colour space".into()))?;
    let info = match image.format() {
        PixelFormat::Rgba => CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
        PixelFormat::Bgra => {
            CGImageAlphaInfo::NoneSkipFirst.0 | CGImageByteOrderInfo::Order32Little.0
        }
    };
    unsafe {
        CGImage::new(
            image.width(),
            image.height(),
            8,
            32,
            image.bytes_per_row(),
            Some(&space),
            CGBitmapInfo(info),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .ok_or_else(|| OcrError::InvalidImage("CGImageCreate failed".into()))
}

/// Vision's normalised box (bottom-left origin) in image pixels, top-left
/// origin.
fn to_pixels(r: CGRect, w: f64, h: f64) -> PixelRect {
    PixelRect::new(
        r.origin.x * w,
        (1.0 - r.origin.y - r.size.height) * h,
        r.size.width * w,
        r.size.height * h,
    )
}

/// Each whitespace-separated word of `text` with its box.
fn word_boxes(candidate: &VNRecognizedText, text: &str, w: f64, h: f64) -> Vec<TextWord> {
    let mut out = Vec::new();
    // NSRange counts UTF-16 units.
    let mut utf16 = 0usize;
    let mut start: Option<(usize, usize)> = None; // (utf16 start, byte start)
    let mut flush = |start: &mut Option<(usize, usize)>, end16: usize, end_byte: usize| {
        if let Some((s16, sb)) = start.take() {
            let range = NSRange::new(s16, end16 - s16);
            if let Ok(obs) = unsafe { candidate.boundingBoxForRange_error(range) } {
                out.push(TextWord {
                    text: text[sb..end_byte].to_string(),
                    bbox: to_pixels(unsafe { obs.boundingBox() }, w, h),
                });
            }
        }
    };
    for (byte, c) in text.char_indices() {
        if c.is_whitespace() {
            flush(&mut start, utf16, byte);
        } else if start.is_none() {
            start = Some((utf16, byte));
        }
        utf16 += c.len_utf16();
    }
    flush(&mut start, utf16, text.len());
    out
}

pub(crate) fn recognize(image: &Image, opts: &RecognizeOptions) -> Result<Vec<TextLine>, OcrError> {
    if AnyClass::get(c"VNRecognizeTextRequest").is_none() {
        return Err(OcrError::Unavailable(
            "VNRecognizeTextRequest is missing".into(),
        ));
    }
    let cg = cg_image(image)?;
    let (w, h) = (image.width() as f64, image.height() as f64);
    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(match opts.level {
            Level::Accurate => VNRequestTextRecognitionLevel::Accurate,
            Level::Fast => VNRequestTextRecognitionLevel::Fast,
        });
        let langs: Vec<Retained<NSString>> = opts
            .languages
            .iter()
            .map(|l| NSString::from_str(l))
            .collect();
        request.setRecognitionLanguages(&NSArray::from_retained_slice(&langs));
        request.setUsesLanguageCorrection(opts.language_correction);

        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg,
                &NSDictionary::new(),
            )
        };
        let as_request: &VNRequest = &request;
        handler
            .performRequests_error(&NSArray::from_slice(&[as_request]))
            .map_err(|e| OcrError::Vision(e.localizedDescription().to_string()))?;

        let mut lines = Vec::new();
        let Some(results) = request.results() else {
            return Ok(lines);
        };
        for obs in results.iter() {
            let Some(top) = obs.topCandidates(1).firstObject() else {
                continue;
            };
            let confidence = top.confidence();
            if confidence < opts.min_confidence {
                continue;
            }
            let text = top.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            let bbox = to_pixels(unsafe { obs.boundingBox() }, w, h);
            let words = if opts.word_boxes {
                word_boxes(&top, &text, w, h)
            } else {
                Vec::new()
            };
            lines.push(TextLine {
                text,
                bbox,
                confidence,
                words,
            });
        }
        Ok(lines)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CGPoint, CGSize};

    #[test]
    fn vision_box_flips_to_top_left_pixels() {
        let r = CGRect::new(CGPoint::new(0.1, 0.7), CGSize::new(0.5, 0.2));
        let p = to_pixels(r, 200.0, 100.0);
        assert!((p.x - 20.0).abs() < 1e-9);
        assert!((p.y - 10.0).abs() < 1e-9);
        assert!((p.width - 100.0).abs() < 1e-9);
        assert!((p.height - 20.0).abs() < 1e-9);
    }
}
