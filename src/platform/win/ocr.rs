
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

use crate::image::Image;
use crate::platform::{OcrLine, OcrText, OcrWord, PResult, Rect};

fn werr(what: &str, e: windows::core::Error) -> String {
    format!("{what}: {}", e.message())
}

fn rect(r: windows::Foundation::Rect) -> Rect {
    Rect { x: r.X.round() as i32, y: r.Y.round() as i32, width: r.Width.round() as i32, height: r.Height.round() as i32 }
}

pub fn recognize(img: &Image, language: Option<&str>) -> PResult<OcrText> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let max = OcrEngine::MaxImageDimension().map_err(|e| werr("OcrEngine", e))?;
    if img.width > max || img.height > max {
        return Err(format!("image is {}x{}; Windows OCR accepts at most {max} px per side, use a smaller region", img.width, img.height));
    }
    let engine = match language {
        Some(tag) => {
            let lang = Language::CreateLanguage(&HSTRING::from(tag)).map_err(|e| werr("language", e))?;
            OcrEngine::TryCreateFromLanguage(&lang).map_err(|_| format!("no OCR language pack installed for {tag:?}"))?
        }
        None => OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|_| "no OCR language pack is installed for the user's languages".to_string())?,
    };
    let mut bgra = img.rgba.clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let writer = DataWriter::new().map_err(|e| werr("DataWriter", e))?;
    writer.WriteBytes(&bgra).map_err(|e| werr("WriteBytes", e))?;
    let buffer = writer.DetachBuffer().map_err(|e| werr("DetachBuffer", e))?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, img.width as i32, img.height as i32)
        .map_err(|e| werr("SoftwareBitmap", e))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| werr("RecognizeAsync", e))?
        .join()
        .map_err(|e| werr("OCR", e))?;
    let language = engine
        .RecognizerLanguage()
        .and_then(|l| l.LanguageTag())
        .map(|t| t.to_string_lossy())
        .unwrap_or_default();
    let mut lines = Vec::new();
    let ocr_lines = result.Lines().map_err(|e| werr("Lines", e))?;
    for i in 0..ocr_lines.Size().unwrap_or(0) {
        let Ok(line) = ocr_lines.GetAt(i) else { continue };
        let mut words = Vec::new();
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        if let Ok(ws) = line.Words() {
            for j in 0..ws.Size().unwrap_or(0) {
                let Ok(w) = ws.GetAt(j) else { continue };
                let b = rect(w.BoundingRect().unwrap_or_default());
                x0 = x0.min(b.x);
                y0 = y0.min(b.y);
                x1 = x1.max(b.x + b.width);
                y1 = y1.max(b.y + b.height);
                words.push(OcrWord { text: w.Text().map(|t| t.to_string_lossy()).unwrap_or_default(), bounds: b });
            }
        }
        let bounds = if words.is_empty() { Rect { x: 0, y: 0, width: 0, height: 0 } } else { Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 } };
        lines.push(OcrLine { text: line.Text().map(|t| t.to_string_lossy()).unwrap_or_default(), bounds, words });
    }
    Ok(OcrText { language, lines })
}
