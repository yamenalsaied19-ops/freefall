//! Windows' built-in OCR (Windows.Media.Ocr), on this PC, for reading
//! another app's reply after `wait_answer` when UI Automation gives no text.
//! Nothing leaves the computer. Arabic needs the Arabic language pack
//! (Settings › Time & language › Language); without it the error says so
//! and the brain tries the next reader.

use windows::Globalization::Language;
use windows::Graphics::Imaging::BitmapDecoder;
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

/// OCR is installed with Windows 10 and later; true unless WinRT is missing.
pub fn available() -> bool {
    true
}

/// The text in `jpeg`. `lang`: "ar", "en", or "" for the user's languages.
/// Runs on its own thread in the multithreaded apartment, so a blocking
/// wait on WinRT never stalls or deadlocks the session's own thread.
pub fn read(jpeg: &[u8], lang: &str) -> Result<String, String> {
    let (jpeg, lang) = (jpeg.to_vec(), lang.to_string());
    std::thread::spawn(move || {
        // SAFETY: this thread's own COM init, undone before it ends.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let r = recognize(&jpeg, &lang);
        if init.is_ok() {
            // SAFETY: pairs the successful init above.
            unsafe { CoUninitialize() };
        }
        r
    })
    .join()
    .map_err(|_| "ocr thread failed".to_string())?
}

fn recognize(jpeg: &[u8], lang: &str) -> Result<String, String> {
    fn e(w: &'static str) -> impl Fn(windows::core::Error) -> String {
        move |err| format!("ocr {w}: {}", err.message())
    }
    let engine = if lang.is_empty() {
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(e("engine"))?
    } else {
        let language = Language::CreateLanguage(&HSTRING::from(lang)).map_err(e("language"))?;
        if !OcrEngine::IsLanguageSupported(&language).map_err(e("language"))? {
            let name = if lang == "ar" { "Arabic" } else { lang };
            return Err(format!(
                "ocr_language_missing: Windows has no {name} OCR; add the {name} language pack in Settings › Time & language"
            ));
        }
        OcrEngine::TryCreateFromLanguage(&language).map_err(e("engine"))?
    };
    let stream = InMemoryRandomAccessStream::new().map_err(e("stream"))?;
    let writer = DataWriter::CreateDataWriter(&stream).map_err(e("stream"))?;
    writer.WriteBytes(jpeg).map_err(e("stream"))?;
    writer.StoreAsync().map_err(e("stream"))?.join().map_err(e("stream"))?;
    writer.FlushAsync().map_err(e("stream"))?.join().map_err(e("stream"))?;
    writer.DetachStream().map_err(e("stream"))?;
    stream.Seek(0).map_err(e("stream"))?;
    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(e("decode"))?
        .join()
        .map_err(e("decode"))?;
    let bitmap = decoder
        .GetSoftwareBitmapAsync()
        .map_err(e("decode"))?
        .join()
        .map_err(e("decode"))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(e("read"))?
        .join()
        .map_err(e("read"))?;
    // One line per OCR line, in reading order.
    let lines = result.Lines().map_err(e("read"))?;
    let mut out = Vec::new();
    for line in lines {
        out.push(line.Text().map_err(e("read"))?.to_string());
    }
    Ok(out.join("\n"))
}
