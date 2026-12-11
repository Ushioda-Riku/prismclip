use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};

use crate::core::model::SourceContext;

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Text {
        text: String,
        source_url: Option<String>,
    },
    Files(Vec<String>),
    ImageBgra {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open_clipboard_retry(hwnd: Option<HWND>) -> bool {
    let delays_ms = [0u64, 5, 10, 15, 25, 35, 50, 75];
    for delay in delays_ms {
        if delay > 0 {
            thread::sleep(Duration::from_millis(delay));
        }
        unsafe {
            if OpenClipboard(hwnd.unwrap_or_default()).is_ok() {
                return true;
            }
        }
    }
    false
}

fn is_excluded_clipboard() -> bool {
    unsafe {
        let fmt_exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        if fmt_exclude != 0 && IsClipboardFormatAvailable(fmt_exclude).is_ok() {
            return true;
        }
        let fmt_ignore = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
        if fmt_ignore != 0 && IsClipboardFormatAvailable(fmt_ignore).is_ok() {
            return true;
        }
        let fmt_history = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        if fmt_history != 0 && IsClipboardFormatAvailable(fmt_history).is_ok() {
            if let Ok(h) = GetClipboardData(fmt_history) {
                let ptr = GlobalLock(HGLOBAL(h.0));
                if !ptr.is_null() {
                    let val = *(ptr as *const u32);
                    let _ = GlobalUnlock(HGLOBAL(h.0));
                    if val == 0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Extracts `SourceURL:` header from Windows `HTML Format` clipboard payload when copying from browsers.
unsafe fn read_html_source_url() -> Option<String> {
    let fmt_html = RegisterClipboardFormatW(w!("HTML Format"));
    if fmt_html == 0 || IsClipboardFormatAvailable(fmt_html).is_err() {
        return None;
    }
    let h = GetClipboardData(fmt_html).ok()?;
    let hglobal = HGLOBAL(h.0);
    let size = GlobalSize(hglobal).min(4096);
    if size < 16 {
        return None;
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr as *const u8, size);
    let header_str = String::from_utf8_lossy(slice);
    let mut url = None;
    for line in header_str.lines().take(12) {
        if let Some(rest) = line.strip_prefix("SourceURL:") {
            let trimmed = rest.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                url = Some(trimmed.to_string());
                break;
            }
        }
    }
    let _ = GlobalUnlock(hglobal);
    url
}

pub fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn read_clipboard(hwnd: Option<HWND>) -> Option<ClipboardPayload> {
    if !open_clipboard_retry(hwnd) {
        return None;
    }
    let _guard = ClipboardGuard;

    if is_excluded_clipboard() {
        return None;
    }

    unsafe {
        // 1. Files (CF_HDROP)
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
            if let Ok(h) = GetClipboardData(CF_HDROP.0 as u32) {
                let hdrop = HDROP(h.0);
                let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                if count > 0 && count <= 500 {
                    let mut paths = Vec::with_capacity(count as usize);
                    for i in 0..count {
                        let len = DragQueryFileW(hdrop, i, None);
                        if len > 0 {
                            let mut buf = vec![0u16; (len + 1) as usize];
                            DragQueryFileW(hdrop, i, Some(&mut buf));
                            if let Some(pos) = buf.iter().position(|&c| c == 0) {
                                buf.truncate(pos);
                            }
                            paths.push(OsString::from_wide(&buf).to_string_lossy().into_owned());
                        }
                    }
                    if !paths.is_empty() {
                        return Some(ClipboardPayload::Files(paths));
                    }
                }
            }
        }

        // 2. Unicode text (CF_UNICODETEXT) + optional HTML Format SourceURL provenance
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                let ptr = GlobalLock(HGLOBAL(h.0));
                if !ptr.is_null() {
                    let mut len = 0usize;
                    let wptr = ptr as *const u16;
                    while len < 4 * 1024 * 1024 && *wptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(wptr, len);
                    let text = String::from_utf16_lossy(slice);
                    let _ = GlobalUnlock(HGLOBAL(h.0));
                    if !text.is_empty() {
                        let source_url = read_html_source_url();
                        return Some(ClipboardPayload::Text { text, source_url });
                    }
                }
            }
        }

        // 3. DIB bitmap (CF_DIB) -> normalized top-down BGRA32
        if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
            if let Ok(h) = GetClipboardData(CF_DIB.0 as u32) {
                let ptr = GlobalLock(HGLOBAL(h.0));
                if !ptr.is_null() {
                    let parsed = parse_dib_to_bgra(ptr as *const u8);
                    let _ = GlobalUnlock(HGLOBAL(h.0));
                    if let Some((width, height, bgra)) = parsed {
                        return Some(ClipboardPayload::ImageBgra { width, height, bgra });
                    }
                }
            }
        }
    }

    None
}

unsafe fn parse_dib_to_bgra(ptr: *const u8) -> Option<(u32, u32, Vec<u8>)> {
    let hdr = *(ptr as *const BITMAPINFOHEADER);
    let width = hdr.biWidth;
    let height = hdr.biHeight;
    if width <= 0 || width > 8192 || height == 0 || height.abs() > 8192 {
        return None;
    }
    let w = width as usize;
    let h = height.unsigned_abs() as usize;
    let top_down = height < 0;
    let bpp = hdr.biBitCount;
    if bpp != 24 && bpp != 32 {
        return None;
    }
    let mut pixel_offset = hdr.biSize as usize;
    if hdr.biCompression == 3 && hdr.biSize == 40 {
        pixel_offset += 12;
    } else if hdr.biCompression != BI_RGB.0 && hdr.biCompression != 3 {
        return None;
    }

    let bytes_per_pixel = (bpp / 8) as usize;
    let src_stride = ((w * bytes_per_pixel) + 3) & !3;
    let pixels = ptr.add(pixel_offset);

    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_y = if top_down { y } else { h - 1 - y };
        let src_row = std::slice::from_raw_parts(pixels.add(src_y * src_stride), w * bytes_per_pixel);
        let dst_row = &mut out[y * w * 4..(y + 1) * w * 4];
        if bytes_per_pixel == 4 {
            dst_row.copy_from_slice(src_row);
            if dst_row.chunks_exact(4).all(|p| p[3] == 0) {
                for p in dst_row.chunks_exact_mut(4) {
                    p[3] = 255;
                }
            }
        } else {
            for x in 0..w {
                dst_row[x * 4] = src_row[x * 3];
                dst_row[x * 4 + 1] = src_row[x * 3 + 1];
                dst_row[x * 4 + 2] = src_row[x * 3 + 2];
                dst_row[x * 4 + 3] = 255;
            }
        }
    }
    Some((w as u32, h as u32, out))
}

pub fn write_clipboard_text(hwnd: Option<HWND>, text: &str, exclude_from_history: bool) -> Option<u32> {
    if !open_clipboard_retry(hwnd) {
        return None;
    }
    let _guard = ClipboardGuard;

    unsafe {
        if EmptyClipboard().is_err() {
            return None;
        }
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        utf16.push(0);
        let byte_len = utf16.len() * 2;

        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len).ok()?;
        let dst = GlobalLock(hmem);
        if dst.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, dst as *mut u8, byte_len);
        let _ = GlobalUnlock(hmem);

        SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hmem.0)).ok()?;

        if exclude_from_history {
            set_dword_format(w!("ExcludeClipboardContentFromMonitorProcessing"), 1);
            set_dword_format(w!("CanIncludeInClipboardHistory"), 0);
            set_dword_format(w!("CanUploadToCloudClipboard"), 0);
        }

        Some(GetClipboardSequenceNumber())
    }
}

/// Writes real file paths to the Windows clipboard as `CF_HDROP` (`DROPFILES` + double-NUL UTF-16)
/// so the user can paste clipboard text/JSON/Shelf files directly into Explorer, Slack, or Discord!
pub fn write_clipboard_hdrop_files(
    hwnd: Option<HWND>,
    paths: &[PathBuf],
    exclude_from_history: bool,
) -> Option<u32> {
    if paths.is_empty() || !open_clipboard_retry(hwnd) {
        return None;
    }
    let _guard = ClipboardGuard;

    unsafe {
        if EmptyClipboard().is_err() {
            return None;
        }
        let mut wide: Vec<u16> = Vec::new();
        for p in paths {
            wide.extend(p.as_os_str().to_string_lossy().encode_utf16());
            wide.push(0);
        }
        wide.push(0); // double-NUL terminator

        let hdr_size = std::mem::size_of::<DROPFILES>();
        let total = hdr_size + wide.len() * 2;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total).ok()?;
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            return None;
        }
        let df = DROPFILES {
            pFiles: hdr_size as u32,
            pt: POINT::default(),
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::copy_nonoverlapping(&df as *const _ as *const u8, dst, hdr_size);
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dst.add(hdr_size), wide.len() * 2);
        let _ = GlobalUnlock(hmem);

        SetClipboardData(CF_HDROP.0 as u32, HANDLE(hmem.0)).ok()?;
        set_dword_format(w!("Preferred DropEffect"), 1); // DROPEFFECT_COPY
        if exclude_from_history {
            set_dword_format(w!("ExcludeClipboardContentFromMonitorProcessing"), 1);
            set_dword_format(w!("CanIncludeInClipboardHistory"), 0);
        }
        Some(GetClipboardSequenceNumber())
    }
}

pub fn write_clipboard_image_bgra(
    hwnd: Option<HWND>,
    width: u32,
    height: u32,
    bgra: &[u8],
    exclude_from_history: bool,
) -> Option<u32> {
    if bgra.len() < (width as usize * height as usize * 4) {
        return None;
    }
    if !open_clipboard_retry(hwnd) {
        return None;
    }
    let _guard = ClipboardGuard;

    unsafe {
        if EmptyClipboard().is_err() {
            return None;
        }
        let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let data_size = width as usize * height as usize * 4;
        let total = hdr_size + data_size;

        let hmem = GlobalAlloc(GMEM_MOVEABLE, total).ok()?;
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            return None;
        }

        let hdr = BITMAPINFOHEADER {
            biSize: hdr_size as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: data_size as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, dst, hdr_size);
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), dst.add(hdr_size), data_size);
        let _ = GlobalUnlock(hmem);

        SetClipboardData(CF_DIB.0 as u32, HANDLE(hmem.0)).ok()?;
        if exclude_from_history {
            set_dword_format(w!("ExcludeClipboardContentFromMonitorProcessing"), 1);
            set_dword_format(w!("CanIncludeInClipboardHistory"), 0);
            set_dword_format(w!("CanUploadToCloudClipboard"), 0);
        }
        Some(GetClipboardSequenceNumber())
    }
}

unsafe fn set_dword_format(name: windows::core::PCWSTR, value: u32) {
    let fmt = RegisterClipboardFormatW(name);
    if fmt == 0 {
        return;
    }
    if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, 4) {
        let ptr = GlobalLock(hmem);
        if !ptr.is_null() {
            *(ptr as *mut u32) = value;
            let _ = GlobalUnlock(hmem);
            let _ = SetClipboardData(fmt, HANDLE(hmem.0));
        }
    }
}

pub fn foreground_source_context() -> (HWND, SourceContext) {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return (fg, SourceContext::default());
        }
        let title_len = GetWindowTextLengthW(fg);
        let window_title = if title_len > 0 && title_len < 1024 {
            let mut buf = vec![0u16; (title_len + 1) as usize];
            let copied = GetWindowTextW(fg, &mut buf);
            String::from_utf16_lossy(&buf[..copied as usize])
        } else {
            String::new()
        };

        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        let app_name = if pid != 0 {
            query_process_name(pid).unwrap_or_default()
        } else {
            String::new()
        };

        (
            fg,
            SourceContext {
                app_name,
                window_title,
                source_url: None,
            },
        )
    }
}

fn query_process_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }
}
