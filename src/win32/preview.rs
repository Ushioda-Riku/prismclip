//! Ultra-Light Native Windows 11 Multi-Format Preview Engine (Zero External Dependencies).
//!
//! - PDF: Windows 11 native `Windows.Data.Pdf.PdfDocument` (Page 1 render) + Shell cache.
//! - Office (`.docx`, `.xlsx`, `.pptx`): Shell thumbnail -> Stored ZIP `docProps/thumbnail.jpeg`
//!   -> `IPropertyStore` metadata (`Title`, `Author`, `Pages`/`Slides`) + high-res icon.
//! - HTML / Code / Config / Any minor text extension: Sniffs first 4 KB safely for instant preview.
//! - Images / Video / Unknown extensions: `IShellItemImageFactory` (Cache -> Thumb -> Icon).
//! - Audio + MIDI (`.mp3`, `.wav`, `.m4a`, `.flac`, `.ogg`, `.aac`, `.mid`, `.midi`):
//!   Metadata + lazy WinRT `MediaPlayer` (or WinMM `mciSendStringW` sequencer for `.mid`/`.midi`).

use std::ffi::c_void;
use std::io::Read;
use std::mem::size_of;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Foundation::Uri;
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapPixelFormat, SoftwareBitmap,
};
use windows::Media::Core::MediaSource;
use windows::Media::Playback::MediaPlayer;
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
use windows::Win32::Foundation::{HWND, LPARAM, RPC_E_CHANGED_MODE, SIZE, S_FALSE, S_OK, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::Media::Multimedia::mciSendStringW;
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_Author, PKEY_Document_PageCount, PKEY_Document_SlideCount, PKEY_Media_Duration,
    PKEY_Music_Artist, PKEY_Title,
};
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantToStringAlloc, PropVariantToUInt32, PropVariantToUInt64,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::PropertiesSystem::{
    GPS_DEFAULT, IPropertyStore, PROPERTYKEY, SHGetPropertyStoreFromParsingName,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_ICONONLY,
    SIIGBF_INCACHEONLY, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_PREVIEW_READY: u32 = WM_APP + 140;
pub const WM_OCR_READY: u32 = WM_APP + 141;

const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
const MAX_SLOW_THUMB_BYTES: u64 = 100 * 1024 * 1024; // 100 MB guard

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePreviewKind {
    Image,
    Pdf,
    Office,
    Audio,
    Video,
    TextFile,
    Other,
}

impl FilePreviewKind {
    pub fn classify(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "ico" | "tif" | "tiff" | "heic" | "avif" => {
                Self::Image
            }
            "pdf" => Self::Pdf,
            "docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt" | "odt" | "ods" | "odp" | "rtf" => {
                Self::Office
            }
            "mp3" | "wav" | "m4a" | "flac" | "ogg" | "aac" | "wma" | "opus" | "aiff" | "aif"
            | "mid" | "midi" | "rmi" => Self::Audio,
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" => Self::Video,
            "txt" | "md" | "html" | "htm" | "xhtml" | "svg" | "json" | "csv" | "tsv" | "xml"
            | "yaml" | "yml" | "toml" | "ini" | "conf" | "cfg" | "log" | "rs" | "py" | "js"
            | "ts" | "tsx" | "jsx" | "vue" | "svelte" | "css" | "scss" | "ps1" | "bat" | "sh"
            | "c" | "cpp" | "h" | "hpp" | "java" | "go" | "rb" | "php" | "kt" | "swift"
            | "lua" | "r" | "sql" | "tex" | "srt" | "vtt" | "env" | "reg" => Self::TextFile,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Pdf => "PDF",
            Self::Office => "Office",
            Self::Audio => "Audio / MIDI",
            Self::Video => "Video",
            Self::TextFile => "Text / Code",
            Self::Other => "File",
        }
    }

    pub fn is_rich_previewable(self) -> bool {
        true
    }
}

pub fn mime_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "txt" | "md" | "csv" => "text/plain",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "mid" | "midi" => "audio/midi",
        _ => "application/octet-stream",
    }
}

#[derive(Debug, Clone)]
pub struct PreviewData {
    pub item_id: u64,
    pub generation: u64,
    pub path: Option<PathBuf>,
    pub kind: FilePreviewKind,
    pub title: String,
    pub subtitle: String,
    pub notice: Option<String>,
    pub text_excerpt: Option<String>,
    pub duration_text: Option<String>,
    pub artist: Option<String>,
    pub width: u32,
    pub height: u32,
    pub bgra_premul: Vec<u8>,
}

struct WorkerReq {
    item_id: u64,
    generation: u64,
    path: PathBuf,
    max_px: i32,
}

pub struct PreviewWorker {
    generation: Arc<AtomicU64>,
    slot: Arc<(Mutex<Option<WorkerReq>>, Condvar)>,
    latest_result: Arc<Mutex<Option<PreviewData>>>,
}

impl PreviewWorker {
    pub fn start(notify_hwnd: HWND) -> Self {
        let generation = Arc::new(AtomicU64::new(1));
        let slot: Arc<(Mutex<Option<WorkerReq>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let latest_result: Arc<Mutex<Option<PreviewData>>> = Arc::new(Mutex::new(None));

        let gen_bg = Arc::clone(&generation);
        let slot_bg = Arc::clone(&slot);
        let res_bg = Arc::clone(&latest_result);
        let hwnd_raw = notify_hwnd.0 as usize;

        let _ = thread::Builder::new()
            .name("prismclip-preview".to_string())
            .spawn(move || {
                let _com = StaComGuard::init();
                let target_hwnd = HWND(hwnd_raw as *mut c_void);
                loop {
                    let req = {
                        let (lock, cvar) = &*slot_bg;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        while guard.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.take()
                    };
                    let Some(req) = req else { continue };
                    if gen_bg.load(Ordering::Acquire) != req.generation { continue; }
                    let data = build_file_preview(&req, &gen_bg);
                    if gen_bg.load(Ordering::Acquire) != req.generation { continue; }
                    if let Ok(mut out) = res_bg.lock() {
                        *out = Some(data);
                    }
                    unsafe {
                        let _ = PostMessageW(target_hwnd, WM_PREVIEW_READY, WPARAM(req.generation as usize), LPARAM(0));
                    }
                }
            });

        Self { generation, slot, latest_result }
    }

    pub fn cancel_pending(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn request_file(&self, item_id: u64, path: PathBuf, max_px: i32) -> u64 {
        let gen = self.cancel_pending();
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(WorkerReq { item_id, generation: gen, path, max_px });
            cvar.notify_one();
        }
        gen
    }

    pub fn take_ready(&self) -> Option<PreviewData> {
        self.latest_result.lock().ok().and_then(|mut g| g.take())
    }
}

pub fn is_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    (s.starts_with(r"\\") && !s.starts_with(r"\\?\")) || s.starts_with(r"\\?\UNC\")
}

pub fn is_cloud_unhydrated(meta: &std::fs::Metadata) -> bool {
    let attrs = meta.file_attributes();
    (attrs & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE)) != 0
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_duration_100ns(ticks_100ns: u64) -> String {
    let total_secs = ticks_100ns / 10_000_000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 { format!("{hours}:{mins:02}:{secs:02}") } else { format!("{mins:02}:{secs:02}") }
}

fn read_text_excerpt(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    if n == 0 { return None; }
    buf.truncate(n);
    if buf.iter().take(512).any(|&b| b == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    let excerpt: String = text.lines().take(18).collect::<Vec<_>>().join("\n");
    if excerpt.trim().is_empty() { None } else { Some(excerpt) }
}

fn is_midi_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("mid" | "midi" | "rmi")
    )
}

fn parse_midi_summary(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut hdr = [0u8; 14];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..4] != b"MThd" {
        return None;
    }
    let fmt = u16::from_be_bytes([hdr[8], hdr[9]]);
    let tracks = u16::from_be_bytes([hdr[10], hdr[11]]);
    let div = u16::from_be_bytes([hdr[12], hdr[13]]);
    Some(format!("MIDI Format {fmt} · {tracks} tracks · {div} PPQN"))
}

/// Extracts Stored (`method == 0`) `docProps/thumbnail.jpeg` from OOXML (`.docx`/`.xlsx`/`.pptx`)
/// with zero external ZIP/Deflate crates, then decodes via WinRT WIC.
fn extract_stored_ooxml_thumbnail(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(2 * 1024 * 1024).read_to_end(&mut buf).ok()?;
    let mut pos = 0usize;
    while pos + 30 <= buf.len() {
        if &buf[pos..pos + 4] != b"PK\x03\x04" {
            break;
        }
        let method = u16::from_le_bytes([buf[pos + 8], buf[pos + 9]]);
        let comp_sz = u32::from_le_bytes([buf[pos + 18], buf[pos + 19], buf[pos + 20], buf[pos + 21]]) as usize;
        let name_len = u16::from_le_bytes([buf[pos + 26], buf[pos + 27]]) as usize;
        let extra_len = u16::from_le_bytes([buf[pos + 28], buf[pos + 29]]) as usize;
        let data_start = pos + 30 + name_len + extra_len;
        if data_start > buf.len() || data_start + comp_sz > buf.len() {
            break;
        }
        let name = String::from_utf8_lossy(&buf[pos + 30..pos + 30 + name_len]);
        if method == 0 && (name.eq_ignore_ascii_case("docProps/thumbnail.jpeg") || name.eq_ignore_ascii_case("docProps/thumbnail.png")) {
            return decode_encoded_image_bytes(&buf[data_start..data_start + comp_sz]);
        }
        if comp_sz == 0 {
            break;
        }
        pos = data_start + comp_sz;
    }
    None
}

fn decode_encoded_image_bytes(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&stream).ok()?;
    writer.WriteBytes(bytes).ok()?;
    writer.StoreAsync().ok()?.get().ok()?;
    let _ = writer.DetachStream();
    let _ = stream.Seek(0);
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.get().ok()?;
    let pixel_data = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &windows::Graphics::Imaging::BitmapTransform::new().ok()?,
            windows::Graphics::Imaging::ExifOrientationMode::RespectExifOrientation,
            windows::Graphics::Imaging::ColorManagementMode::DoNotColorManage,
        )
        .ok()?
        .get()
        .ok()?;
    let px = pixel_data.DetachPixelData().ok()?;
    let w = decoder.PixelWidth().ok()?;
    let h = decoder.PixelHeight().ok()?;
    if px.len() == (w as usize * h as usize * 4) {
        Some((w, h, px.to_vec()))
    } else {
        None
    }
}

/// Encodes 32-bit BGRA pixels into PNG bytes using Windows 11 built-in WIC `BitmapEncoder`.
pub fn encode_bgra_to_png_bytes(width: u32, height: u32, bgra: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || bgra.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::PngEncoderId().ok()?, &stream).ok()?.get().ok()?;
    encoder
        .SetPixelData(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            width,
            height,
            96.0,
            96.0,
            &bgra[..(width as usize * height as usize * 4)],
        )
        .ok()?;
    encoder.FlushAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()? as usize;
    if size == 0 || size > 16 * 1024 * 1024 {
        return None;
    }
    let _ = stream.Seek(0);
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut out = vec![0u8; size];
    reader.ReadBytes(&mut out).ok()?;
    Some(out)
}

fn render_pdf_first_page_winrt(path: &Path, max_px: u32) -> Option<(u32, u32, Vec<u8>)> {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw_str = abs.to_string_lossy();
    let clean = raw_str.strip_prefix(r"\\?\").unwrap_or(&raw_str);

    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(clean)).ok()?.get().ok()?;
    let doc = PdfDocument::LoadFromFileAsync(&file).ok()?.get().ok()?;
    if doc.PageCount().ok()? == 0 { return None; }
    let page = doc.GetPage(0).ok()?;
    let page_sz = page.Size().ok()?;
    if page_sz.Width <= 0.0 || page_sz.Height <= 0.0 { return None; }

    let scale = (max_px as f32 / page_sz.Width).min(max_px as f32 / page_sz.Height);
    let dst_w = (page_sz.Width * scale).round().max(1.0) as u32;
    let dst_h = (page_sz.Height * scale).round().max(1.0) as u32;

    let opts = PdfPageRenderOptions::new().ok()?;
    let _ = opts.SetDestinationWidth(dst_w);
    let _ = opts.SetDestinationHeight(dst_h);

    let stream = InMemoryRandomAccessStream::new().ok()?;
    page.RenderWithOptionsToStreamAsync(&stream, &opts).ok()?.get().ok()?;
    let _ = stream.Seek(0);

    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.get().ok()?;
    let pixel_data = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &windows::Graphics::Imaging::BitmapTransform::new().ok()?,
            windows::Graphics::Imaging::ExifOrientationMode::RespectExifOrientation,
            windows::Graphics::Imaging::ColorManagementMode::DoNotColorManage,
        )
        .ok()?
        .get()
        .ok()?;
    let bytes = pixel_data.DetachPixelData().ok()?;
    let w = decoder.PixelWidth().ok()?;
    let h = decoder.PixelHeight().ok()?;
    if bytes.len() == (w as usize * h as usize * 4) { Some((w, h, bytes.to_vec())) } else { None }
}

fn read_office_summary(path: &Path) -> Option<String> {
    let hpath = HSTRING::from(path);
    let store: IPropertyStore =
        unsafe { SHGetPropertyStoreFromParsingName(&hpath, None, GPS_DEFAULT).ok()? };
    let mut parts = Vec::new();
    if let Some(t) = read_prop_string(&store, &PKEY_Title) {
        parts.push(format!("Title: {t}"));
    }
    if let Some(a) = read_prop_string(&store, &PKEY_Author) {
        parts.push(format!("Author: {a}"));
    }
    if let Some(pages) = unsafe { store.GetValue(&PKEY_Document_PageCount).ok() }
        .and_then(|pv| unsafe { PropVariantToUInt32(&pv).ok() })
        .filter(|&n| n > 0)
    {
        parts.push(format!("{pages} pages"));
    }
    if let Some(slides) = unsafe { store.GetValue(&PKEY_Document_SlideCount).ok() }
        .and_then(|pv| unsafe { PropVariantToUInt32(&pv).ok() })
        .filter(|&n| n > 0)
    {
        parts.push(format!("{slides} slides"));
    }
    if parts.is_empty() { None } else { Some(parts.join("\n")) }
}

fn build_file_preview(req: &WorkerReq, current_gen: &Arc<AtomicU64>) -> PreviewData {
    let kind = FilePreviewKind::classify(&req.path);
    let file_name = req
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("File")
        .to_string();

    let mut data = PreviewData {
        item_id: req.item_id,
        generation: req.generation,
        path: Some(req.path.clone()),
        kind,
        title: file_name,
        subtitle: kind.label().to_string(),
        notice: None,
        text_excerpt: None,
        duration_text: None,
        artist: None,
        width: 0,
        height: 0,
        bgra_premul: Vec::new(),
    };

    if is_network_path(&req.path) {
        data.notice = Some("Network path preview skipped".to_string());
        return data;
    }

    let Ok(meta) = std::fs::metadata(&req.path) else {
        data.notice = Some("File not found".to_string());
        return data;
    };
    let size_bytes = meta.len();
    data.subtitle = format!("{} · {}", kind.label(), format_bytes(size_bytes));

    if is_cloud_unhydrated(&meta) {
        data.notice = Some("Cloud placeholder not downloaded".to_string());
        return data;
    }

    if kind == FilePreviewKind::TextFile {
        data.text_excerpt = read_text_excerpt(&req.path);
        return data;
    }

    if kind == FilePreviewKind::Audio {
        if is_midi_path(&req.path) {
            if let Some(midi_info) = parse_midi_summary(&req.path) {
                data.subtitle = format!("{midi_info} · {}", format_bytes(size_bytes));
            }
        } else if let Ok((dur, title, artist)) = read_audio_properties(&req.path) {
            if let Some(t) = title { data.title = t; }
            data.duration_text = dur.clone();
            data.artist = artist.clone();
            let mut parts = Vec::new();
            if let Some(d) = dur { parts.push(d); }
            if let Some(a) = artist { parts.push(a); }
            parts.push(format_bytes(size_bytes));
            data.subtitle = parts.join(" · ");
        }
    }

    // Stage 1: Fast Shell Thumbnail Cache hit
    let cache_hit = fetch_shell_bitmap(
        &req.path,
        req.max_px,
        SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT,
        req.generation,
        current_gen,
    )
    .ok()
    .flatten();

    let thumb = if let Some(img) = cache_hit {
        Some(img)
    } else if kind == FilePreviewKind::Pdf && size_bytes <= MAX_SLOW_THUMB_BYTES {
        render_pdf_first_page_winrt(&req.path, req.max_px as u32).or_else(|| {
            fetch_shell_bitmap(&req.path, req.max_px, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT, req.generation, current_gen).ok().flatten()
        })
    } else if kind == FilePreviewKind::Office && size_bytes <= MAX_SLOW_THUMB_BYTES {
        fetch_shell_bitmap(&req.path, req.max_px, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT, req.generation, current_gen)
            .ok()
            .flatten()
            .or_else(|| extract_stored_ooxml_thumbnail(&req.path))
            .or_else(|| fetch_shell_bitmap(&req.path, 128, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT, req.generation, current_gen).ok().flatten())
    } else if size_bytes <= MAX_SLOW_THUMB_BYTES && kind != FilePreviewKind::Video {
        fetch_shell_bitmap(&req.path, req.max_px, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT, req.generation, current_gen)
            .ok()
            .flatten()
            .or_else(|| {
                // For minor/unknown extensions: sniff if it's plain UTF-8 text before falling back to icon!
                if kind == FilePreviewKind::Other && size_bytes <= 256 * 1024 {
                    if let Some(txt) = read_text_excerpt(&req.path) {
                        data.text_excerpt = Some(txt);
                        return None;
                    }
                }
                fetch_shell_bitmap(&req.path, 128, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT, req.generation, current_gen).ok().flatten()
            })
    } else {
        if size_bytes > MAX_SLOW_THUMB_BYTES {
            data.notice = Some("Large file · icon preview only".to_string());
        }
        fetch_shell_bitmap(&req.path, 128, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT, req.generation, current_gen).ok().flatten()
    };

    if kind == FilePreviewKind::Office {
        if let Some(summary) = read_office_summary(&req.path) {
            data.notice = Some(summary);
        }
    }

    if let Some((w, h, px)) = thumb {
        data.width = w;
        data.height = h;
        data.bgra_premul = px;
    }

    data
}

struct StaComGuard(bool);
impl StaComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self(hr == S_OK || hr == S_FALSE)
    }
}
impl Drop for StaComGuard {
    fn drop(&mut self) { if self.0 { unsafe { CoUninitialize() }; } }
}

struct OwnedHBitmap(HBITMAP);
impl Drop for OwnedHBitmap {
    fn drop(&mut self) { if !self.0.is_invalid() { unsafe { let _ = DeleteObject(HGDIOBJ(self.0 .0)); } } }
}

struct OwnedMemDC(HDC);
impl OwnedMemDC {
    fn new() -> Result<Self> {
        let dc = unsafe { CreateCompatibleDC(HDC::default()) };
        if dc.is_invalid() { return Err(Error::from_win32()); }
        Ok(Self(dc))
    }
    fn as_hdc(&self) -> HDC { self.0 }
}
impl Drop for OwnedMemDC {
    fn drop(&mut self) { if !self.0.is_invalid() { unsafe { let _ = DeleteDC(self.0); } } }
}

struct CoTaskMemStr(PWSTR);
impl Drop for CoTaskMemStr {
    fn drop(&mut self) { if !self.0.is_null() { unsafe { CoTaskMemFree(Some(self.0 .0 as _)); } } }
}

fn fetch_shell_bitmap(
    abs_path: &Path,
    max_px: i32,
    flags: SIIGBF,
    req_gen: u64,
    current_gen: &Arc<AtomicU64>,
) -> Result<Option<(u32, u32, Vec<u8>)>> {
    if current_gen.load(Ordering::Acquire) != req_gen { return Ok(None); }
    let hpath = HSTRING::from(abs_path.as_os_str());
    let factory: IShellItemImageFactory = unsafe { SHCreateItemFromParsingName(&hpath, None::<&IBindCtx>)? };
    let raw_hbm = unsafe { factory.GetImage(SIZE { cx: max_px, cy: max_px }, flags)? };
    let hbm = OwnedHBitmap(raw_hbm);
    if current_gen.load(Ordering::Acquire) != req_gen { return Ok(None); }
    hbitmap_to_pbgra(&hbm).map(Some)
}

fn hbitmap_to_pbgra(hbm: &OwnedHBitmap) -> Result<(u32, u32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    let got = unsafe { GetObjectW(HGDIOBJ(hbm.0 .0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut c_void)) };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 { return Err(Error::from_win32()); }
    let width = bm.bmWidth as u32;
    let height = bm.bmHeight as u32;
    let byte_len = (width as usize).checked_mul(height as usize).and_then(|p| p.checked_mul(4))
        .ok_or_else(|| Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))?;

    let dc = OwnedMemDC::new()?;
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bm.bmWidth,
            biHeight: -bm.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; byte_len];
    let lines = unsafe { GetDIBits(dc.as_hdc(), hbm.0, 0, height, Some(pixels.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS) };
    if lines == 0 { return Err(Error::from_win32()); }
    normalize_premultiplied_alpha(&mut pixels);
    Ok((width, height, pixels))
}

fn normalize_premultiplied_alpha(bgra: &mut [u8]) {
    let mut any_alpha = false;
    let mut any_rgb = false;
    for px in bgra.chunks_exact(4) {
        if px[3] != 0 { any_alpha = true; break; }
        if (px[0] | px[1] | px[2]) != 0 { any_rgb = true; }
    }
    if !any_alpha && any_rgb {
        for px in bgra.chunks_exact_mut(4) { px[3] = 0xFF; }
    } else if any_alpha {
        for px in bgra.chunks_exact_mut(4) {
            let a = px[3];
            if px[0] > a { px[0] = a; }
            if px[1] > a { px[1] = a; }
            if px[2] > a { px[2] = a; }
        }
    }
}

fn read_prop_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    let pv = unsafe { store.GetValue(key).ok()? };
    let pwstr = unsafe { PropVariantToStringAlloc(&pv).ok()? };
    let guard = CoTaskMemStr(pwstr);
    let s = unsafe { guard.0.to_string().ok()? };
    let trimmed = s.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
}

fn read_audio_properties(path: &Path) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let hpath = HSTRING::from(path);
    let store: IPropertyStore = unsafe { SHGetPropertyStoreFromParsingName(&hpath, None, GPS_DEFAULT)? };
    let duration_text = unsafe { store.GetValue(&PKEY_Media_Duration).ok() }
        .and_then(|pv| unsafe { PropVariantToUInt64(&pv).ok() })
        .filter(|&ticks| ticks > 0)
        .map(format_duration_100ns);
    Ok((duration_text, read_prop_string(&store, &PKEY_Title), read_prop_string(&store, &PKEY_Music_Artist)))
}

fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let (is_unc, body) = if let Some(s) = raw.strip_prefix(r"\\?\UNC\") { (true, s) }
    else if let Some(s) = raw.strip_prefix(r"\\?\") { (false, s) }
    else if let Some(s) = raw.strip_prefix(r"\\") { (true, s) }
    else { (false, raw.as_ref()) };
    let mut out = String::from(if is_unc { "file://" } else { "file:///" });
    for b in body.bytes() {
        match b {
            b'\\' => out.push('/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => out.push(b as char),
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn mci_cmd(cmd: &str) -> bool {
    let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { mciSendStringW(PCWSTR(wide.as_ptr()), None, HWND::default()) == 0 }
}

/// Strictly LAZY Audio + MIDI player:
/// - 0 MB RAM & 0 Media Foundation DLLs loaded at startup!
/// - Uses WinRT `MediaPlayer` for `.mp3`/`.wav`/`.m4a`/`.flac`/`.ogg`/`.aac`.
/// - Uses WinMM `mciSendStringW` sequencer for `.mid`/`.midi`/`.rmi`.
pub struct AudioPreviewPlayer {
    player: Option<MediaPlayer>,
    mci_active: bool,
    playing_path: Option<PathBuf>,
}

impl AudioPreviewPlayer {
    pub fn new() -> Self {
        Self { player: None, mci_active: false, playing_path: None }
    }

    pub fn is_playing(&self, path: &Path) -> bool {
        self.playing_path.as_deref() == Some(path)
    }

    pub fn toggle(&mut self, path: &Path) -> bool {
        if self.is_playing(path) {
            self.stop();
            return false;
        }
        self.stop();
        if is_midi_path(path) {
            let p = path.to_string_lossy();
            if mci_cmd(&format!("open \"{p}\" type sequencer alias prism_midi")) && mci_cmd("play prism_midi") {
                self.mci_active = true;
                self.playing_path = Some(path.to_path_buf());
                return true;
            }
            let _ = mci_cmd("close prism_midi");
            return false;
        }
        let Ok(player) = MediaPlayer::new() else { return false; };
        let _ = player.CommandManager().and_then(|cm| cm.SetIsEnabled(false));
        let uri_str = path_to_file_uri(path);
        if let Ok(uri) = Uri::CreateUri(&HSTRING::from(uri_str)) {
            if let Ok(source) = MediaSource::CreateFromUri(&uri) {
                if player.SetSource(&source).is_ok() && player.Play().is_ok() {
                    self.player = Some(player);
                    self.playing_path = Some(path.to_path_buf());
                    return true;
                }
            }
        }
        let _ = player.Close();
        false
    }

    pub fn stop(&mut self) {
        self.playing_path = None;
        if self.mci_active {
            let _ = mci_cmd("stop prism_midi");
            let _ = mci_cmd("close prism_midi");
            self.mci_active = false;
        }
        if let Some(player) = self.player.take() {
            let _ = player.Pause();
            let _ = player.SetSource(None);
            let _ = player.Close();
        }
    }
}

impl Drop for AudioPreviewPlayer {
    fn drop(&mut self) { self.stop(); }
}

pub fn extract_file_thumbnail_sync_for_test(path: &Path, max_px: i32) -> Option<(u32, u32, Vec<u8>)> {
    let _com = StaComGuard::init();
    let gen = Arc::new(AtomicU64::new(1));
    fetch_shell_bitmap(path, max_px, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT, 1, &gen)
        .ok()
        .flatten()
        .or_else(|| fetch_shell_bitmap(path, 128, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT, 1, &gen).ok().flatten())
}

/// Recognizes Japanese + English text from 32-bit BGRA pixels using Windows 11 built-in `Windows.Media.Ocr.OcrEngine`.
pub fn recognize_bgra_ocr(width: u32, height: u32, bgra: &[u8]) -> Option<String> {
    if width == 0 || height == 0 || bgra.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let expected = width as usize * height as usize * 4;
    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(&bgra[..expected]).ok()?;
    let ibuf = writer.DetachBuffer().ok()?;

    let sb = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )
    .ok()?;

    let engine = windows::Media::Ocr::OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let lang = windows::Globalization::Language::CreateLanguage(&HSTRING::from("ja"))?;
            windows::Media::Ocr::OcrEngine::TryCreateFromLanguage(&lang)
        })
        .or_else(|_| {
            let lang = windows::Globalization::Language::CreateLanguage(&HSTRING::from("en-US"))?;
            windows::Media::Ocr::OcrEngine::TryCreateFromLanguage(&lang)
        })
        .ok()?;

    let result = engine.RecognizeAsync(&sb).ok()?.get().ok()?;
    let lines = result.Lines().ok()?;
    let count = lines.Size().ok()?;
    let mut out = String::new();
    for i in 0..count {
        if let Ok(line) = lines.GetAt(i) {
            if let Ok(t) = line.Text() {
                let s = t.to_string();
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    if !out.is_empty() { out.push('\n'); }
                    out.push_str(trimmed);
                }
            }
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

pub struct OcrResultMsg {
    pub item_id: u64,
    pub text: String,
}

pub struct OcrWorker {
    queue: Arc<(Mutex<Vec<(u64, u32, u32, Vec<u8>)>>, Condvar)>,
    results: Arc<Mutex<Vec<OcrResultMsg>>>,
}

impl OcrWorker {
    pub fn start(notify_hwnd: HWND) -> Self {
        let queue: Arc<(Mutex<Vec<(u64, u32, u32, Vec<u8>)>>, Condvar)> =
            Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let results: Arc<Mutex<Vec<OcrResultMsg>>> = Arc::new(Mutex::new(Vec::new()));

        let q_bg = Arc::clone(&queue);
        let r_bg = Arc::clone(&results);
        let hwnd_raw = notify_hwnd.0 as usize;

        let _ = thread::Builder::new()
            .name("prismclip-ocr".to_string())
            .spawn(move || {
                let _com = StaComGuard::init();
                let target_hwnd = HWND(hwnd_raw as *mut c_void);
                loop {
                    let job = {
                        let (lock, cvar) = &*q_bg;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        while guard.is_empty() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.remove(0)
                    };
                    let (item_id, w, h, bgra) = job;
                    if let Some(text) = recognize_bgra_ocr(w, h, &bgra) {
                        if let Ok(mut out) = r_bg.lock() {
                            out.push(OcrResultMsg { item_id, text });
                        }
                        unsafe {
                            let _ = PostMessageW(target_hwnd, WM_OCR_READY, WPARAM(item_id as usize), LPARAM(0));
                        }
                    }
                }
            });

        Self { queue, results }
    }

    pub fn enqueue(&self, item_id: u64, width: u32, height: u32, bgra: Vec<u8>) {
        let (lock, cvar) = &*self.queue;
        if let Ok(mut guard) = lock.lock() {
            if guard.len() < 8 {
                guard.push((item_id, width, height, bgra));
                cvar.notify_one();
            }
        }
    }

    pub fn drain_ready(&self) -> Vec<OcrResultMsg> {
        self.results.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default()
    }
}

#[allow(dead_code)]
fn _assert_rpc_const() {
    let _ = RPC_E_CHANGED_MODE;
}
