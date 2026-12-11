#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, GetMonitorInfoW, InvalidateRect,
    MonitorFromPoint, MonitorFromWindow, SetBkColor, SetTextColor, ValidateRect, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC,
    HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, UnregisterHotKey,
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME,
    VK_NEXT, VK_OEM_COMMA, VK_PRIOR, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    KillTimer, MoveWindow, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, GWLP_WNDPROC, HMENU, HWND_TOPMOST, MSG,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WINDOW_STYLE, WM_ACTIVATE,
    WM_CAPTURECHANGED, WM_CLIPBOARDUPDATE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED,
    WM_DWMCOLORIZATIONCOLORCHANGED, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WM_SETTINGCHANGE, WM_SIZE,
    WM_SYSCOLORCHANGE, WM_THEMECHANGED, WM_TIMER, WNDCLASSW, WNDPROC, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use prismclip::core::config::{default_excluded_apps, AppConfig, HotkeyPreset};
use prismclip::core::model::{ClipItem, ClipKind};
use prismclip::core::search::{parse_query, SearchEngine, TimeScope};
use prismclip::core::storage::ClipStore;
use prismclip::core::transform::{available_transforms, base64_encode, eval_inline_query, InlineResult, TransformAction};
use prismclip::ui::popup::{
    apply_win11_backdrop, hit_test_boxes, HitTarget, PopupRenderState, PopupRenderer, UiMode,
    CARD_STRIDE, LIST_BOTTOM, LIST_TOP, POPUP_LOGICAL_H, POPUP_LOGICAL_W, POPUP_PREVIEW_W,
    SEARCH_EDIT_DIP,
};
use prismclip::win32::clipboard::{
    foreground_source_context, read_clipboard, write_clipboard_hdrop_files,
    write_clipboard_image_bgra, write_clipboard_text, ClipboardPayload,
};
use prismclip::win32::paste::restore_focus_and_paste;
use prismclip::win32::preview::{
    AudioPreviewPlayer, encode_bgra_to_png_bytes, FilePreviewKind, OcrWorker, PreviewData, PreviewWorker, WM_OCR_READY, WM_PREVIEW_READY,
};
use prismclip::win32::tray::{
    add_tray_icon, is_autostart_enabled, register_taskbar_created_msg, remove_tray_icon,
    show_tray_menu, toggle_autostart, update_tray_tip, CMD_EXIT, CMD_OPEN_GUIDE, CMD_OPEN_POPUP,
    CMD_OPEN_SETTINGS, CMD_TOGGLE_AUTOSTART, WM_TRAY_ICON,
};

const HOTKEY_OPEN: i32 = 1;
const ID_SEARCH_EDIT: usize = 201;
const TIMER_EXPIRE_SECRETS: usize = 9001;
const TIMER_PREVIEW_DEBOUNCE: usize = 9002;
const TIMER_PREVIEW_PURGE: usize = 9003;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 0x7;
const NOTIFY_FOR_THIS_SESSION: u32 = 0;
const WDA_NONE: u32 = 0x0000_0000;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

#[link(name = "user32")]
extern "system" {
    fn SetWindowDisplayAffinity(hwnd: HWND, dw_affinity: u32) -> i32;
}

#[link(name = "wtsapi32")]
extern "system" {
    fn WTSRegisterSessionNotification(hwnd: HWND, dw_flags: u32) -> i32;
    fn WTSUnRegisterSessionNotification(hwnd: HWND) -> i32;
}

fn apply_capture_protection(hwnd: HWND, protect: bool) {
    unsafe {
        let _ = SetWindowDisplayAffinity(
            hwnd,
            if protect { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE },
        );
    }
}

static mut ORIG_EDIT_PROC: WNDPROC = None;

struct AppState {
    hwnd: HWND,
    edit_hwnd: HWND,
    edit_brush: HBRUSH,
    edit_font: HFONT,
    renderer: PopupRenderer,
    data_dir: PathBuf,
    config: AppConfig,
    store: ClipStore,
    search: SearchEngine,
    preview_worker: PreviewWorker,
    ocr_worker: OcrWorker,
    audio_player: AudioPreviewPlayer,
    visible: bool,
    ui_mode: UiMode,
    target_hwnd: HWND,
    active_app: String,
    ignore_next_seq: Option<u32>,
    query: String,
    highlight_terms: Vec<String>,
    kind_filter: Option<ClipKind>,
    time_scope: TimeScope,
    inline_result: Option<InlineResult>,
    visible_ids: Vec<u64>,
    selected_idx: usize,
    scroll_offset: usize,
    scrollbar_dragging: bool,
    transforms: Vec<TransformAction>,
    preview_open: bool,
    preview_manual_lock: bool,
    preview_loading: bool,
    preview_data: Option<PreviewData>,
    hovered_target: Option<HitTarget>,
    pressed_target: Option<HitTarget>,
    status_toast: String,
    clear_confirm_step: u8,
    taskbar_created_msg: u32,
}

impl AppState {
    fn sync_edit_layout_and_theme(&mut self) {
        let dpi = unsafe { GetDpiForWindow(self.hwnd).max(96) };
        let rc = SEARCH_EDIT_DIP.to_physical_rect(dpi);
        unsafe {
            let _ = MoveWindow(
                self.edit_hwnd,
                rc.left,
                rc.top,
                (rc.right - rc.left).max(40),
                (rc.bottom - rc.top).max(16),
                true,
            );
            if !self.edit_brush.0.is_null() { let _ = DeleteObject(self.edit_brush); }
            self.edit_brush = CreateSolidBrush(self.renderer.palette.edit_bg_colorref);

            if !self.edit_font.0.is_null() { let _ = DeleteObject(self.edit_font); }
            let h_px = -((14.0 * dpi as f32 / 96.0).round() as i32);
            self.edit_font = CreateFontW(
                h_px, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
                DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI Variable Text"),
            );
            let _ = SendMessageW(self.edit_hwnd, WM_SETFONT, WPARAM(self.edit_font.0 as usize), LPARAM(1));
            let _ = InvalidateRect(self.edit_hwnd, None, true);
        }
    }

    fn set_preview_width(&mut self, open: bool) {
        if self.preview_open == open {
            return;
        }
        self.preview_open = open;
        if !self.visible {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd).max(96) };
        let scale = dpi as f32 / 96.0;
        let logical_w = if open { POPUP_PREVIEW_W } else { POPUP_LOGICAL_W };
        let pw = (logical_w as f32 * scale).round() as i32;
        let ph = (POPUP_LOGICAL_H as f32 * scale).round() as i32;

        unsafe {
            let mut cur = RECT::default();
            let _ = GetWindowRect(self.hwnd, &mut cur);
            let hmon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let (x, y) = if GetMonitorInfoW(hmon, &mut info).as_bool() {
                let wa = info.rcWork;
                (
                    cur.left.clamp(wa.left + 8, (wa.right - pw - 8).max(wa.left)),
                    cur.top.clamp(wa.top + 8, (wa.bottom - ph - 8).max(wa.top)),
                )
            } else {
                (cur.left, cur.top)
            };
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, pw, ph, SWP_NOACTIVATE);
            self.renderer.resize(pw.max(1) as u32, ph.max(1) as u32);
        }
    }

    fn schedule_preview_debounce(&mut self, immediate: bool) {
        self.audio_player.stop();
        self.preview_worker.cancel_pending();
        unsafe { let _ = KillTimer(self.hwnd, TIMER_PREVIEW_DEBOUNCE); }

        let selected = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)).cloned();
        let Some(item) = selected else {
            self.preview_data = None;
            self.preview_loading = false;
            self.set_preview_width(false);
            return;
        };

        let is_rich = match item.kind {
            ClipKind::Image => true,
            ClipKind::Files => item.files.first().map(|f| FilePreviewKind::classify(std::path::Path::new(f)).is_rich_previewable()).unwrap_or(false),
            _ => false,
        };

        if !is_rich && !self.preview_manual_lock {
            self.preview_data = None;
            self.preview_loading = false;
            self.set_preview_width(false);
            return;
        }

        if immediate {
            self.trigger_preview_now();
        } else {
            // 120ms dwell debounce so rapid arrow-key scrolling incurs ZERO preview I/O or flicker!
            unsafe { let _ = SetTimer(self.hwnd, TIMER_PREVIEW_DEBOUNCE, 120, None); }
        }
    }

    fn trigger_preview_now(&mut self) {
        let Some(item) = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)).cloned() else {
            self.preview_data = None;
            self.preview_loading = false;
            self.set_preview_width(false);
            return;
        };

        match item.kind {
            ClipKind::Image => {
                self.set_preview_width(true);
                self.preview_loading = false;
                if let Some(ref im) = item.image {
                    if im.ocr_text.is_none() {
                        if let Ok(full) = self.store.load_image_bgra(&im.blob_hash) {
                            self.ocr_worker.enqueue(item.id, im.width, im.height, full);
                        }
                    }
                    if let Some((w, h, bgra)) = self.store.load_preview_bgra(&im.blob_hash, im.width, im.height) {
                        let gen = self.preview_worker.cancel_pending();
                        self.preview_data = Some(PreviewData {
                            item_id: item.id,
                            generation: gen,
                            path: None,
                            kind: FilePreviewKind::Image,
                            title: format!("Image {}×{}", im.width, im.height),
                            subtitle: "Enter or click again to paste".to_string(),
                            notice: None,
                            text_excerpt: None,
                            duration_text: None,
                            artist: None,
                            width: w,
                            height: h,
                            bgra_premul: bgra,
                        });
                    }
                }
            }
            ClipKind::Files => {
                if let Some(first) = item.files.first() {
                    let path = PathBuf::from(first);
                    let kind = FilePreviewKind::classify(&path);
                    if kind.is_rich_previewable() || self.preview_manual_lock {
                        self.set_preview_width(true);
                        self.preview_loading = true;
                        let gen = self.preview_worker.request_file(item.id, path.clone(), 320);
                        let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("File").to_string();
                        self.preview_data = Some(PreviewData {
                            item_id: item.id,
                            generation: gen,
                            path: Some(path),
                            kind,
                            title: fname,
                            subtitle: kind.label().to_string(),
                            notice: None,
                            text_excerpt: None,
                            duration_text: None,
                            artist: None,
                            width: 0,
                            height: 0,
                            bgra_premul: Vec::new(),
                        });
                    } else {
                        self.preview_data = None;
                        self.set_preview_width(false);
                    }
                }
            }
            _ => {
                if self.preview_manual_lock {
                    self.set_preview_width(true);
                    self.preview_data = None; // renders full text preview in Quick-Look pane
                    self.preview_loading = false;
                } else {
                    self.preview_data = None;
                    self.set_preview_width(false);
                }
            }
        }
        unsafe { let _ = InvalidateRect(self.hwnd, None, false); }
    }

    fn read_edit_text(&mut self) {
        unsafe {
            let len = GetWindowTextLengthW(self.edit_hwnd);
            if len <= 0 {
                self.query.clear();
                return;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            let n = GetWindowTextW(self.edit_hwnd, &mut buf) as usize;
            self.query = String::from_utf16_lossy(&buf[..n]);
        }
    }

    fn set_ui_mode(&mut self, mode: UiMode) {
        self.ui_mode = mode;
        self.clear_confirm_step = 0;
        self.hovered_target = None;
        self.pressed_target = None;
        if mode != UiMode::Main {
            self.set_preview_width(false);
            unsafe {
                let _ = ShowWindow(self.edit_hwnd, SW_HIDE);
                let _ = SetFocus(self.hwnd);
            }
        } else {
            unsafe {
                let _ = ShowWindow(self.edit_hwnd, SW_SHOW);
                let _ = SetFocus(self.edit_hwnd);
            }
            self.schedule_preview_debounce(false);
        }
    }

    fn clear_search(&mut self) {
        self.query.clear();
        self.highlight_terms.clear();
        unsafe {
            let _ = SetWindowTextW(self.edit_hwnd, w!(""));
            let _ = SetFocus(self.edit_hwnd);
        }
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.refresh_search();
    }

    fn cycle_kind_filter(&mut self, reverse: bool) {
        let tabs: [Option<ClipKind>; 4] = [
            None,
            Some(ClipKind::Text),
            Some(ClipKind::Image),
            Some(ClipKind::Files),
        ];
        let cur = tabs.iter().position(|&k| k == self.kind_filter).unwrap_or(0);
        let next = if reverse {
            (cur + tabs.len() - 1) % tabs.len()
        } else {
            (cur + 1) % tabs.len()
        };
        self.kind_filter = tabs[next];
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.refresh_search();
    }

    fn apply_hotkey(&mut self, preset: HotkeyPreset) -> bool {
        let (mods, vk) = preset.win32_mods_vk();
        unsafe {
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_OPEN);
            if RegisterHotKey(self.hwnd, HOTKEY_OPEN, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk).is_ok() {
                update_tray_tip(self.hwnd, preset.label());
                return true;
            }
            // Revert to previous hotkey if OS rejected the new one
            let (old_mods, old_vk) = self.config.hotkey.win32_mods_vk();
            let _ = RegisterHotKey(self.hwnd, HOTKEY_OPEN, HOT_KEY_MODIFIERS(old_mods) | MOD_NOREPEAT, old_vk);
            false
        }
    }

    fn visible_row_capacity(&self) -> usize {
        if let Some(sb) = self.renderer.last_scrollbar {
            return sb.max_vis.max(1);
        }
        let top = if self.inline_result.is_some() {
            LIST_TOP + CARD_STRIDE + 20.0
        } else {
            LIST_TOP + 20.0
        };
        ((LIST_BOTTOM - top) / CARD_STRIDE).floor().max(1.0) as usize
    }

    fn scroll_to_y_dip(&mut self, y_dip: f32) {
        let Some(sb) = self.renderer.last_scrollbar else { return; };
        if sb.max_scroll == 0 { return; }
        let track_h = (sb.track_bottom - sb.track_top).max(1.0);
        let ratio = ((y_dip - sb.track_top) / track_h).clamp(0.0, 1.0);
        let new_scroll = (ratio * sb.max_scroll as f32).round() as usize;
        let new_scroll = new_scroll.min(sb.max_scroll);
        if new_scroll == self.scroll_offset {
            return;
        }
        self.scroll_offset = new_scroll;
        if self.selected_idx < self.scroll_offset {
            self.selected_idx = self.scroll_offset;
        } else if self.selected_idx >= self.scroll_offset + sb.max_vis {
            self.selected_idx = (self.scroll_offset + sb.max_vis).saturating_sub(1);
        }
        self.refresh_transforms();
        self.schedule_preview_debounce(false);
    }

    fn toggle_pin_selected(&mut self) {
        if let Some(&id) = self.visible_ids.get(self.selected_idx) {
            if let Ok(pinned) = self.store.toggle_pin(id) {
                self.search.rebuild(self.store.items());
                self.status_toast = if pinned { "Pinned".to_string() } else { "Unpinned".to_string() };
                self.refresh_search();
            }
        }
    }

    fn delete_selected(&mut self) {
        if let Some(&id) = self.visible_ids.get(self.selected_idx) {
            if self.store.delete_item(id).unwrap_or(false) {
                self.search.remove_item(id);
                self.status_toast = "Deleted".to_string();
                self.refresh_search();
            }
        }
    }

    fn refresh_search(&mut self) {
        let now = ClipItem::now_secs();
        self.inline_result = eval_inline_query(self.query.trim(), now);
        self.highlight_terms = parse_query(self.query.trim()).positive_terms;
        let hits = self.search.search_scoped(
            self.query.trim(),
            self.kind_filter,
            self.time_scope,
            &self.active_app,
            now,
            100,
        );
        self.visible_ids = hits.into_iter().map(|h| h.item_id).collect();
        if self.selected_idx >= self.visible_ids.len() {
            self.selected_idx = self.visible_ids.len().saturating_sub(1);
        }
        if self.scroll_offset > self.selected_idx {
            self.scroll_offset = self.selected_idx;
        }
        self.refresh_transforms();
        if self.visible && self.ui_mode == UiMode::Main {
            self.schedule_preview_debounce(false);
        }
    }

    fn refresh_transforms(&mut self) {
        self.transforms = self
            .visible_ids
            .get(self.selected_idx)
            .and_then(|&id| self.store.get_by_id(id))
            .filter(|item| !matches!(item.kind, ClipKind::Image | ClipKind::Files | ClipKind::Secret))
            .map(available_transforms)
            .unwrap_or_default();
    }

    fn show_popup(&mut self) {
        self.show_popup_in_mode(if self.config.onboarding_seen { UiMode::Main } else { UiMode::Guide });
    }

    fn show_popup_in_mode(&mut self, mode: UiMode) {
        let (fg, src) = foreground_source_context();
        if fg != self.hwnd && fg != self.edit_hwnd && !fg.0.is_null() {
            self.target_hwnd = fg;
            self.active_app = src.app_name;
        }
        self.query.clear();
        self.highlight_terms.clear();
        unsafe { let _ = SetWindowTextW(self.edit_hwnd, w!("")); }
        self.kind_filter = None;
        self.time_scope = self.config.default_scope;
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.scrollbar_dragging = false;
        self.preview_open = false;
        self.preview_manual_lock = false;
        self.preview_loading = false;
        self.preview_data = None;
        self.hovered_target = None;
        self.pressed_target = None;
        self.status_toast.clear();
        self.clear_confirm_step = 0;
        self.visible = true;
        self.ui_mode = mode;
        self.refresh_search();

        let (x, y, pw, ph) = resolve_cursor_placement(POPUP_LOGICAL_W, POPUP_LOGICAL_H);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, pw, ph, SWP_SHOWWINDOW);
            let _ = KillTimer(self.hwnd, TIMER_PREVIEW_PURGE);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.sync_edit_layout_and_theme();
        self.set_ui_mode(mode);
        unsafe { let _ = InvalidateRect(self.hwnd, None, false); }
    }

    fn hide_popup(&mut self) {
        self.audio_player.stop();
        self.preview_worker.cancel_pending();
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_PREVIEW_DEBOUNCE);
            if self.scrollbar_dragging {
                let _ = ReleaseCapture();
            }
        }
        self.scrollbar_dragging = false;
        if self.visible {
            self.visible = false;
            self.pressed_target = None;
            self.preview_open = false;
            self.preview_manual_lock = false;
            self.clear_confirm_step = 0;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = SetTimer(self.hwnd, TIMER_PREVIEW_PURGE, 60_000, None);
            }
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.visible_ids.is_empty() { return; }
        let max_idx = (self.visible_ids.len() - 1) as isize;
        let next = (self.selected_idx as isize + delta).clamp(0, max_idx) as usize;
        self.jump_selection(next);
    }

    fn jump_selection(&mut self, next: usize) {
        if self.visible_ids.is_empty() { return; }
        let next = next.min(self.visible_ids.len() - 1);
        if next == self.selected_idx { return; }
        self.selected_idx = next;
        let max_vis = self.visible_row_capacity();
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + max_vis {
            self.scroll_offset = self.selected_idx + 1 - max_vis;
        }
        self.refresh_transforms();
        self.schedule_preview_debounce(false);
    }

    fn paste_text_now(&mut self, text: &str, exclude_history: bool) {
        self.ignore_next_seq = write_clipboard_text(Some(self.hwnd), text, exclude_history);
        let target = self.target_hwnd;
        self.hide_popup();
        restore_focus_and_paste(self.hwnd, target);
    }

    fn paste_item_by_id(&mut self, item_id: u64) {
        let Some(item) = self.store.get_by_id(item_id).cloned() else { return; };
        let _ = self.store.mark_used(item_id);
        match item.kind {
            ClipKind::Files => {
                self.ignore_next_seq = write_clipboard_hdrop_files(Some(self.hwnd), &item.files.iter().map(PathBuf::from).collect::<Vec<_>>(), false);
            }
            ClipKind::Image => {
                if let Some(ref im) = item.image {
                    if let Ok(bgra) = self.store.load_image_bgra(&im.blob_hash) {
                        self.ignore_next_seq = write_clipboard_image_bgra(Some(self.hwnd), im.width, im.height, &bgra, false);
                    }
                }
            }
            _ => {
                self.ignore_next_seq = write_clipboard_text(Some(self.hwnd), &item.text, item.kind == ClipKind::Secret);
            }
        }
        let target = self.target_hwnd;
        self.hide_popup();
        restore_focus_and_paste(self.hwnd, target);
    }

    fn on_clipboard_update(&mut self) {
        let seq = prismclip::win32::clipboard::clipboard_sequence();
        if self.ignore_next_seq == Some(seq) {
            self.ignore_next_seq = None;
            return;
        }
        let (_, src) = foreground_source_context();
        if self.config.is_app_excluded(&src.app_name) {
            return;
        }
        let Some(payload) = read_clipboard(Some(self.hwnd)) else { return; };
        let added = match payload {
            ClipboardPayload::Text { text, source_url } => {
                let mut s = src;
                if let Some(u) = source_url {
                    s.window_title = if s.window_title.is_empty() { u } else { format!("{} ({})", s.window_title, u) };
                }
                self.store.add_text(text, s).ok().flatten()
            }
            ClipboardPayload::Files(files) => self.store.add_files(files, src).ok().flatten(),
            ClipboardPayload::ImageBgra { width, height, bgra } => {
                let added_id = self.store.add_image_bgra(&bgra, width, height, None, None, src).ok().flatten(); if let Some(id) = added_id { self.ocr_worker.enqueue(id, width, height, bgra); } added_id
            }
        };
        if let Some(id) = added {
            if let Some(item) = self.store.get_by_id(id) {
                self.search.upsert_item(item);
            }
            if self.visible {
                self.refresh_search();
                unsafe { let _ = InvalidateRect(self.hwnd, None, false); }
            }
        }
    }

    fn handle_click(&mut self, x_dip: f32, y_dip: f32) {
        let Some(hit) = hit_test_boxes(&self.renderer.last_hit_boxes, x_dip, y_dip) else { return; };
        if !matches!(hit, HitTarget::SettingClearUnpinned | HitTarget::SettingClearAll) {
            self.clear_confirm_step = 0;
        }
        match hit {
            HitTarget::ClearSearch => {
                self.clear_search();
            }
            HitTarget::OpenGuide => {
                self.set_ui_mode(UiMode::Guide);
            }
            HitTarget::OpenSettings => {
                self.set_ui_mode(UiMode::Settings);
            }
            HitTarget::CloseOverlay => {
                if self.ui_mode == UiMode::Guide && !self.config.onboarding_seen {
                    self.config.onboarding_seen = true;
                    let _ = self.config.save(&self.data_dir);
                }
                self.set_ui_mode(UiMode::Main);
            }
            HitTarget::DismissGuide => {
                self.config.onboarding_seen = true;
                let _ = self.config.save(&self.data_dir);
                self.set_ui_mode(UiMode::Main);
            }
            HitTarget::ScrollbarTrack => {
                self.scroll_to_y_dip(y_dip);
            }
            HitTarget::KindFilter(kf) => {
                self.kind_filter = kf;
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.refresh_search();
            }
            HitTarget::TimeScope(sc) => {
                self.time_scope = sc;
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.refresh_search();
            }
            HitTarget::InlinePaste => {
                if let Some(val) = self.inline_result.as_ref().map(|r| r.paste_value.clone()) {
                    self.paste_text_now(&val, true);
                }
            }
            HitTarget::CardItem { idx, item_id } => {
                if self.selected_idx == idx {
                    self.paste_item_by_id(item_id);
                } else {
                    self.selected_idx = idx;
                    self.refresh_transforms();
                    self.schedule_preview_debounce(true);
                }
            }
            HitTarget::TransformChip(ti) => {
                if let Some(out) = self.transforms.get(ti).map(|a| a.output.clone()) {
                    self.paste_text_now(&out, false);
                }
            }
            HitTarget::PinSelected(id) => {
                if let Ok(pinned) = self.store.toggle_pin(id) {
                    self.search.rebuild(self.store.items());
                    self.status_toast = if pinned { "Pinned".to_string() } else { "Unpinned".to_string() };
                    self.refresh_search();
                }
            }
            HitTarget::DeleteSelected(id) => {
                if self.store.delete_item(id).unwrap_or(false) {
                    self.search.remove_item(id);
                    self.status_toast = "Deleted".to_string();
                    self.refresh_search();
                }
            }
            HitTarget::CopyOcrSelected => {
                if let Some(ocr) = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)).and_then(|i| i.image.as_ref()).and_then(|im| im.ocr_text.clone()) {
                    self.paste_text_now(&ocr, false);
                }
            }
            HitTarget::FilePathPlain => {
                if let Some(item) = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)) {
                    let joined = item.files.join("\r\n");
                    if !joined.is_empty() { self.paste_text_now(&joined, false); }
                }
            }
            HitTarget::FilePathQuoted => {
                if let Some(item) = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)) {
                    let quoted: Vec<String> = item.files.iter().map(|f| format!("\"{f}\"")).collect();
                    let joined = quoted.join(" ");
                    if !joined.is_empty() { self.paste_text_now(&joined, false); }
                }
            }
            HitTarget::FileBase64 => {
                if let Some(first) = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)).and_then(|i| i.files.first()) {
                    let p = PathBuf::from(first);
                    match std::fs::metadata(&p) {
                        Ok(m) if m.len() <= 2 * 1024 * 1024 => {
                            if let Ok(bytes) = std::fs::read(&p) {
                                let b64 = base64_encode(&bytes);
                                self.paste_text_now(&b64, false);
                            }
                        }
                        Ok(_) => { self.status_toast = "File exceeds 2 MB limit".to_string(); }
                        Err(_) => { self.status_toast = "File not found".to_string(); }
                    }
                }
            }
            HitTarget::ImagePngBase64 | HitTarget::ImageDataUri => {
                let want_uri = matches!(hit, HitTarget::ImageDataUri);
                if let Some((w, h, hash)) = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)).and_then(|i| i.image.as_ref()).map(|im| (im.width, im.height, im.blob_hash)) {
                    if let Ok(bgra) = self.store.load_image_bgra(&hash) {
                        if let Some(png) = encode_bgra_to_png_bytes(w, h, &bgra) {
                            let b64 = base64_encode(&png);
                            let out = if want_uri { format!("data:image/png;base64,{b64}") } else { b64 };
                            self.paste_text_now(&out, false);
                        }
                    }
                }
            }
            HitTarget::AudioPlayToggle => {
                if let Some(path) = self.preview_data.as_ref().and_then(|p| p.path.clone()) {
                    let playing = self.audio_player.toggle(&path);
                    self.status_toast = if playing { "Playing".to_string() } else { "Stopped".to_string() };
                }
            }
            HitTarget::SettingCycleHotkey => {
                let candidate = self.config.hotkey.next();
                if self.apply_hotkey(candidate) {
                    self.config.hotkey = candidate;
                    let _ = self.config.save(&self.data_dir);
                    self.status_toast = format!("Shortcut set to {}", candidate.label());
                } else {
                    self.status_toast = format!("{} in use by another app", candidate.label());
                }
            }
            HitTarget::SettingToggleAutostart => {
                let enabled = toggle_autostart();
                self.status_toast = if enabled {
                    "Launch at sign-in enabled".to_string()
                } else {
                    "Launch at sign-in disabled".to_string()
                };
            }
            HitTarget::SettingCycleMaxItems => {
                let max = self.config.cycle_max_items();
                let _ = self.store.set_max_items(max);
                self.search.rebuild(self.store.items());
                let _ = self.config.save(&self.data_dir);
                self.refresh_search();
                self.status_toast = format!("History limit set to {max}");
            }
            HitTarget::SettingToggleCaptureProtect => {
                self.config.protect_from_capture = !self.config.protect_from_capture;
                apply_capture_protection(self.hwnd, self.config.protect_from_capture);
                let _ = self.config.save(&self.data_dir);
                self.status_toast = if self.config.protect_from_capture {
                    "Capture protection enabled".to_string()
                } else {
                    "Capture protection disabled".to_string()
                };
            }
            HitTarget::SettingAddActiveApp => {
                if self.config.add_excluded_app(&self.active_app) {
                    let _ = self.config.save(&self.data_dir);
                    self.status_toast = format!("Excluded {}", self.active_app.trim_end_matches(".exe"));
                } else {
                    self.status_toast = "Already excluded".to_string();
                }
            }
            HitTarget::SettingResetExcluded => {
                self.config.excluded_apps = default_excluded_apps();
                let _ = self.config.save(&self.data_dir);
                self.status_toast = "Default exclusions restored".to_string();
            }
            HitTarget::SettingRemoveExcluded(idx) => {
                if let Some(removed) = self.config.remove_excluded_app(idx) {
                    let _ = self.config.save(&self.data_dir);
                    self.status_toast = format!("Removed {}", removed.trim_end_matches(".exe"));
                }
            }
            HitTarget::SettingClearUnpinned => {
                if self.clear_confirm_step == 1 {
                    let n = self.store.clear_all(true).unwrap_or(0);
                    self.search.rebuild(self.store.items());
                    self.clear_confirm_step = 0;
                    self.refresh_search();
                    self.status_toast = format!("Cleared {n} unpinned items");
                } else {
                    self.clear_confirm_step = 1;
                    self.status_toast = "Click again to clear unpinned items".to_string();
                }
            }
            HitTarget::SettingClearAll => {
                if self.clear_confirm_step == 2 {
                    let n = self.store.clear_all(false).unwrap_or(0);
                    self.search.rebuild(self.store.items());
                    self.clear_confirm_step = 0;
                    self.refresh_search();
                    self.status_toast = format!("Cleared all {n} items");
                } else {
                    self.clear_confirm_step = 2;
                    self.status_toast = "Click again to clear all history".to_string();
                }
            }
        }
    }

    fn handle_shortcut_key(&mut self, vk: u16, edit_empty: bool) -> bool {
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
        let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };

        if vk == VK_ESCAPE.0 {
            if self.ui_mode != UiMode::Main {
                if self.ui_mode == UiMode::Guide && !self.config.onboarding_seen {
                    self.config.onboarding_seen = true;
                    let _ = self.config.save(&self.data_dir);
                }
                self.set_ui_mode(UiMode::Main);
            } else {
                self.hide_popup();
            }
            return true;
        }

        if ctrl && vk == VK_OEM_COMMA.0 {
            let next = if self.ui_mode == UiMode::Settings { UiMode::Main } else { UiMode::Settings };
            self.set_ui_mode(next);
            return true;
        }

        if self.ui_mode == UiMode::Guide {
            if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                self.config.onboarding_seen = true;
                let _ = self.config.save(&self.data_dir);
                self.set_ui_mode(UiMode::Main);
                return true;
            }
            return false;
        }
        if self.ui_mode == UiMode::Settings {
            return false;
        }

        // Ctrl+1..9 instant paste
        if ctrl && (b'1' as u16..=b'9' as u16).contains(&vk) {
            let idx = (vk - b'1' as u16) as usize;
            if let Some(&id) = self.visible_ids.get(idx) {
                self.paste_item_by_id(id);
                return true;
            }
        }

        // Ctrl+P pin toggle
        if ctrl && vk == b'P' as u16 {
            self.toggle_pin_selected();
            return true;
        }

        // Ctrl+T cycle time scope (Today -> 7d -> All)
        if ctrl && vk == b'T' as u16 {
            self.time_scope = self.time_scope.next();
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.refresh_search();
            return true;
        }

        // Tab / Shift+Tab filter switch
        if vk == VK_TAB.0 {
            self.cycle_kind_filter(shift);
            return true;
        }

        if vk == VK_DOWN.0 {
            self.move_selection(1);
            return true;
        }
        if vk == VK_UP.0 {
            self.move_selection(-1);
            return true;
        }
        if vk == VK_PRIOR.0 {
            let page = self.visible_row_capacity() as isize;
            self.move_selection(-page);
            return true;
        }
        if vk == VK_NEXT.0 {
            let page = self.visible_row_capacity() as isize;
            self.move_selection(page);
            return true;
        }
        if vk == VK_HOME.0 && (edit_empty || ctrl) {
            self.jump_selection(0);
            return true;
        }
        if vk == VK_END.0 && (edit_empty || ctrl) {
            if !self.visible_ids.is_empty() {
                self.jump_selection(self.visible_ids.len() - 1);
            }
            return true;
        }
        if vk == VK_DELETE.0 && (edit_empty || ctrl || shift) {
            self.delete_selected();
            return true;
        }
        if vk == VK_SPACE.0 && (edit_empty || ctrl) {
            self.preview_manual_lock = !self.preview_manual_lock;
            if self.preview_manual_lock {
                self.schedule_preview_debounce(true);
            } else {
                self.set_preview_width(false);
            }
            return true;
        }
        if vk == VK_RETURN.0 {
            if let Some(val) = self.inline_result.as_ref().map(|r| r.paste_value.clone()) {
                self.paste_text_now(&val, true);
            } else if let Some(&id) = self.visible_ids.get(self.selected_idx) {
                self.paste_item_by_id(id);
            }
            return true;
        }
        false
    }

    fn paint(&mut self) {
        let items: Vec<&ClipItem> = self.visible_ids.iter().filter_map(|&id| self.store.get_by_id(id)).collect();
        let audio_playing = self
            .preview_data
            .as_ref()
            .and_then(|p| p.path.as_deref())
            .map(|p| self.audio_player.is_playing(p))
            .unwrap_or(false);

        let selected_ocr = self.visible_ids.get(self.selected_idx).and_then(|&id| self.store.get_by_id(id)).and_then(|i| i.image.as_ref()).and_then(|im| im.ocr_text.as_deref());
        let state = PopupRenderState {
            ui_mode: self.ui_mode,
            query: &self.query,
            highlight_terms: &self.highlight_terms,
            kind_filter: self.kind_filter,
            time_scope: self.time_scope,
            total_store_items: self.store.items().len(),
            inline_result: self.inline_result.as_ref(),
            items: &items,
            selected_idx: self.selected_idx,
            scroll_offset: self.scroll_offset,
            scrollbar_dragging: self.scrollbar_dragging,
            transforms: &self.transforms,
            preview_open: self.preview_open,
            preview_data: self.preview_data.as_ref(),
            preview_loading: self.preview_loading,
            audio_playing,
            selected_ocr,
            hovered_target: self.hovered_target,
            pressed_target: self.pressed_target,
            status_toast: &self.status_toast,
            now_secs: ClipItem::now_secs(),
            config: &self.config,
            autostart_enabled: is_autostart_enabled(),
            active_app: &self.active_app,
            clear_confirm_step: self.clear_confirm_step,
        };
        let dpi = unsafe { GetDpiForWindow(self.hwnd).max(96) };
        let _ = self.renderer.render(self.hwnd, dpi, &state);
    }
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PrismClip")
}

fn resolve_cursor_placement(logical_w: i32, logical_h: i32) -> (i32, i32, i32, i32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = dpi_x.max(96) as f32 / 96.0;
        let pw = (logical_w as f32 * scale).round() as i32;
        let ph = (logical_h as f32 * scale).round() as i32;

        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let wa = info.rcWork;
            let x = (pt.x - pw / 4).clamp(wa.left + 8, (wa.right - pw - 8).max(wa.left));
            let y = (pt.y + 16).clamp(wa.top + 8, (wa.bottom - ph - 8).max(wa.top));
            return (x, y, pw, ph);
        }
        (100, 100, pw, ph)
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let vk = wparam.0 as u16;
        let edit_empty = GetWindowTextLengthW(hwnd) == 0;
        let mut handled = false;
        let _ = catch_unwind(AssertUnwindSafe(|| {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if app.handle_shortcut_key(vk, edit_empty) {
                        handled = true;
                        let _ = InvalidateRect(app.hwnd, None, false);
                    }
                }
            });
        }));
        if handled {
            return LRESULT(0);
        }
    }
    CallWindowProcW(ORIG_EDIT_PROC, hwnd, msg, wparam, lparam)
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let _mutex = CreateMutexW(None, true, w!("Local\\PrismClip_SingleInstance_Mutex"));
        if windows::Win32::Foundation::GetLastError()
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
        {
            return;
        }

        let hinst: HINSTANCE = match GetModuleHandleW(None) {
            Ok(h) => h.into(),
            Err(_) => return,
        };

        let class_name = w!("PrismClipMainPopup");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wndproc),
            hInstance: hinst,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("PrismClip"),
            WS_POPUP | WS_CLIPCHILDREN,
            0, 0, POPUP_LOGICAL_W, POPUP_LOGICAL_H,
            None, None, hinst, None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        let edit_hwnd = match CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            46, 19, 338, 22,
            hwnd,
            HMENU(ID_SEARCH_EDIT as *mut c_void),
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };
        let cue = w!("Search · app: · type: · -exclude · today");
        let _ = SendMessageW(edit_hwnd, 0x1501, WPARAM(1), LPARAM(cue.as_ptr() as isize));
        let prev = SetWindowLongPtrW(edit_hwnd, GWLP_WNDPROC, edit_subclass_proc as *const () as isize);
        ORIG_EDIT_PROC = std::mem::transmute::<isize, WNDPROC>(prev);

        let renderer = match PopupRenderer::new() {
            Ok(r) => r,
            Err(_) => return,
        };
        apply_win11_backdrop(hwnd, renderer.palette);

        let ddir = data_dir();
        let config = AppConfig::load(&ddir);
        apply_capture_protection(hwnd, config.protect_from_capture);
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let mut store = match ClipStore::open(&ddir) {
            Ok(s) => s,
            Err(_) => return,
        };
        let _ = store.set_max_items(config.max_items);
        let mut search = SearchEngine::new();
        search.rebuild(store.items());

        let preview_worker = PreviewWorker::start(hwnd);
        let ocr_worker = OcrWorker::start(hwnd);
        let audio_player = AudioPreviewPlayer::new();

        let taskbar_created_msg = register_taskbar_created_msg();
        add_tray_icon(hwnd, config.hotkey.label());
        let _ = AddClipboardFormatListener(hwnd);
        let (mods, vk) = config.hotkey.win32_mods_vk();
        if RegisterHotKey(hwnd, HOTKEY_OPEN, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk).is_err() {
            let (def_mods, def_vk) = HotkeyPreset::AltV.win32_mods_vk();
            let _ = RegisterHotKey(hwnd, HOTKEY_OPEN, HOT_KEY_MODIFIERS(def_mods) | MOD_NOREPEAT, def_vk);
        }
        let _ = SetTimer(hwnd, TIMER_EXPIRE_SECRETS, 30_000, None);

        let mut init_state = AppState {
            hwnd,
            edit_hwnd,
            edit_brush: HBRUSH::default(),
            edit_font: HFONT::default(),
            renderer,
            data_dir: ddir,
            config,
            store,
            search,
            preview_worker,
            ocr_worker,
            audio_player,
            visible: false,
            ui_mode: UiMode::Main,
            target_hwnd: HWND::default(),
            active_app: String::new(),
            ignore_next_seq: None,
            query: String::new(),
            highlight_terms: Vec::new(),
            kind_filter: None,
            time_scope: TimeScope::Today,
            inline_result: None,
            visible_ids: Vec::new(),
            selected_idx: 0,
            scroll_offset: 0,
            scrollbar_dragging: false,
            transforms: Vec::new(),
            preview_open: false,
            preview_manual_lock: false,
            preview_loading: false,
            preview_data: None,
            hovered_target: None,
            pressed_target: None,
            status_toast: String::new(),
            clear_confirm_step: 0,
            taskbar_created_msg,
        };
        init_state.sync_edit_layout_and_theme();
        APP.with(|cell| *cell.borrow_mut() = Some(init_state));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = WTSUnRegisterSessionNotification(hwnd);
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = UnregisterHotKey(hwnd, HOTKEY_OPEN);
        remove_tray_icon(hwnd);
    }
}

unsafe extern "system" fn main_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    catch_unwind(AssertUnwindSafe(|| main_wndproc_inner(hwnd, msg, wparam, lparam)))
        .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
}

unsafe fn main_wndproc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_recreated_hk = APP.with(|cell| {
        cell.try_borrow().ok().as_deref().and_then(|o| o.as_ref())
            .filter(|a| a.taskbar_created_msg != 0 && msg == a.taskbar_created_msg)
            .map(|a| a.config.hotkey.label())
    });
    if let Some(hk_lbl) = taskbar_recreated_hk {
        add_tray_icon(hwnd, hk_lbl);
        return LRESULT(0);
    }

    match msg {
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if app.handle_shortcut_key(vk, true) {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_OCR_READY => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    let mut updated = false;
                    for msg in app.ocr_worker.drain_ready() {
                        if app.store.update_image_ocr(msg.item_id, Some(msg.text), None).unwrap_or(false) {
                            if let Some(item) = app.store.get_by_id(msg.item_id) {
                                app.search.upsert_item(item);
                            }
                            updated = true;
                        }
                    }
                    if updated && app.visible {
                        app.refresh_search();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_PREVIEW_READY => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if let Some(data) = app.preview_worker.take_ready() {
                        // Strict generation check prevents stale ghost previews!
                        if data.generation == app.preview_worker.current_generation() && app.visible {
                            app.preview_data = Some(data);
                            app.preview_loading = false;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            return APP.with(|cell| {
                if let Some(app) = cell.try_borrow().ok().as_deref().and_then(|o| o.as_ref()) {
                    SetTextColor(hdc, app.renderer.palette.edit_fg_colorref);
                    SetBkColor(hdc, app.renderer.palette.edit_bg_colorref);
                    return LRESULT(app.edit_brush.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            });
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == ID_SEARCH_EDIT && code == EN_CHANGE {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        app.read_edit_text();
                        app.selected_idx = 0;
                        app.scroll_offset = 0;
                        app.refresh_search();
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            if wparam.0 == WTS_SESSION_LOCK {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        app.hide_popup();
                        if app.store.purge_all_secrets() > 0 {
                            app.search.rebuild(app.store.items());
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.on_clipboard_update();
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_EXPIRE_SECRETS {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.store.purge_expired() > 0 {
                            app.search.rebuild(app.store.items());
                            if app.visible {
                                app.refresh_search();
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                });
            } else if wparam.0 == TIMER_PREVIEW_PURGE {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_PURGE);
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if !app.visible {
                            app.preview_data = None;
                            app.renderer.clear_preview_bitmaps();
                        }
                    }
                });
            } else if wparam.0 == TIMER_PREVIEW_DEBOUNCE {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_DEBOUNCE);
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.visible && app.ui_mode == UiMode::Main {
                            app.trigger_preview_now();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_OPEN {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.visible { app.hide_popup(); } else { app.show_popup(); }
                    }
                });
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.renderer.refresh_theme(hwnd);
                    app.sync_edit_layout_and_theme();
                    if app.visible {
                        let _ = InvalidateRect(hwnd, None, true);
                        let _ = InvalidateRect(app.edit_hwnd, None, true);
                    }
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF).max(96) as u32;
            let suggested = *(lparam.0 as *const RECT);
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    let scale = new_dpi as f32 / 96.0;
                    let logical_w = if app.preview_open && app.ui_mode == UiMode::Main {
                        POPUP_PREVIEW_W
                    } else {
                        POPUP_LOGICAL_W
                    };
                    let pw = (logical_w as f32 * scale).round() as i32;
                    let ph = (POPUP_LOGICAL_H as f32 * scale).round() as i32;
                    let flags = if app.visible { SWP_NOZORDER | SWP_NOACTIVATE } else { SWP_NOZORDER | SWP_NOACTIVATE };
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, suggested.left, suggested.top, pw, ph, flags);
                    app.renderer.set_dpi(new_dpi as f32);
                    app.renderer.resize(pw.max(1) as u32, ph.max(1) as u32);
                    app.sync_edit_layout_and_theme();
                    if app.visible {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.renderer.resize(w, h);
                }
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let fg = GetForegroundWindow();
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.visible && fg != app.hwnd && fg != app.edit_hwnd {
                            app.hide_popup();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if app.scrollbar_dragging {
                        app.scrollbar_dragging = false;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = ((lparam.0 & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            let y_dip = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if app.scrollbar_dragging {
                        app.scroll_to_y_dip(y_dip);
                        let _ = InvalidateRect(hwnd, None, false);
                        return;
                    }
                    let hit = hit_test_boxes(&app.renderer.last_hit_boxes, x_dip, y_dip);
                    // Hover highlights only; selection stays locked so moving to bottom action bar never shifts selection!
                    if app.hovered_target != hit {
                        app.hovered_target = hit;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = ((lparam.0 & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            let y_dip = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    let hit = hit_test_boxes(&app.renderer.last_hit_boxes, x_dip, y_dip);
                    app.pressed_target = hit;
                    if hit == Some(HitTarget::ScrollbarTrack) {
                        app.scrollbar_dragging = true;
                        SetCapture(hwnd);
                        app.scroll_to_y_dip(y_dip);
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = ((lparam.0 & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            let y_dip = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.pressed_target = None;
                    if app.scrollbar_dragging {
                        app.scrollbar_dragging = false;
                        let _ = ReleaseCapture();
                        return;
                    }
                    app.handle_click(x_dip, y_dip);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if app.ui_mode == UiMode::Main {
                        if delta < 0 { app.move_selection(1); } else if delta > 0 { app.move_selection(-1); }
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.paint();
                }
            });
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONDOWN {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        app.show_popup();
                    }
                });
            } else if ev == WM_RBUTTONUP {
                let hk_lbl = APP.with(|cell| {
                    cell.try_borrow().ok().as_deref().and_then(|o| o.as_ref())
                        .map(|a| a.config.hotkey.label())
                        .unwrap_or("Alt + V")
                });
                match show_tray_menu(hwnd, hk_lbl) {
                    CMD_OPEN_POPUP => APP.with(|cell| {
                        if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                            app.show_popup();
                        }
                    }),
                    CMD_OPEN_SETTINGS => APP.with(|cell| {
                        if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                            app.show_popup_in_mode(UiMode::Settings);
                        }
                    }),
                    CMD_OPEN_GUIDE => APP.with(|cell| {
                        if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                            app.show_popup_in_mode(UiMode::Guide);
                        }
                    }),
                    CMD_TOGGLE_AUTOSTART => { let _ = toggle_autostart(); }
                    CMD_EXIT => {
                        APP.with(|cell| {
                            if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                                app.audio_player.stop();
                                let _ = app.store.purge_all_secrets();
                                let _ = app.store.compact();
                            }
                        });
                        PostQuitMessage(0);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    let _ = app.store.purge_all_secrets();
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
