//! Direct2D + DirectWrite Authentic Windows 11 Fluent Design 2 Clipboard HUD
//! with On-Demand Quick-Look Preview (Images, PDF, Office, Audio, Video).
//!
//! Layout:
//!   - Calm single pane: `480 × 504 DIP` (zero noise when browsing plain text).
//!   - On-demand Quick-Look pane (`+300 DIP` -> `780 × 504 DIP`): opens automatically after 120ms
//!     dwell on Image / PDF / Office / Audio / Video items (or on `Space`), showing aspect-fit
//!     `ID2D1Bitmap` preview (LRU capped at 16), metadata, and 1-click Audio Play/Stop button.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::core::config::AppConfig;
use crate::core::model::{ClipItem, ClipKind};
use crate::core::search::{
    extract_ocr_match_excerpt, find_highlight_utf16_ranges, local_today_start_secs,
    time_group_label, TimeScope,
};
use crate::core::transform::{InlineResult, TransformAction};
use crate::ui::theme::{current_palette, rgba, ThemePalette};
use crate::win32::preview::{FilePreviewKind, PreviewData};

pub const POPUP_LOGICAL_W: i32 = 480;
pub const POPUP_PREVIEW_W: i32 = 780;
pub const POPUP_LOGICAL_H: i32 = 504;

pub const LIST_LEFT: f32 = 16.0;
pub const LIST_RIGHT: f32 = 464.0;
pub const LIST_TOP: f32 = 88.0;
pub const LIST_BOTTOM: f32 = 436.0;

pub const PREVIEW_LEFT: f32 = 480.0;
pub const PREVIEW_RIGHT: f32 = 764.0;
pub const PREVIEW_TOP: f32 = 12.0;
pub const PREVIEW_BOTTOM: f32 = 470.0;

pub const CARD_HEIGHT: f32 = 52.0;
pub const CARD_GAP: f32 = 4.0;
pub const CARD_STRIDE: f32 = CARD_HEIGHT + CARD_GAP; // 56.0 DIP
pub const ACTION_BAR_TOP: f32 = 444.0;
pub const FOOTER_TOP: f32 = 476.0;

pub const SEARCH_BOX_DIP: DipRect = DipRect::new(16.0, 12.0, 464.0, 48.0);
pub const SEARCH_EDIT_DIP: DipRect = DipRect::new(46.0, 19.0, 384.0, 41.0);

// Segoe Fluent Icons Unicode glyphs
const GLYPH_SEARCH: &str = "\u{E721}";
const GLYPH_CLEAR: &str = "\u{E711}";
const GLYPH_HELP: &str = "\u{E897}";
const GLYPH_SETTINGS: &str = "\u{E713}";
const GLYPH_BACK: &str = "\u{E72B}";
const GLYPH_PIN: &str = "\u{E718}";
const GLYPH_DELETE: &str = "\u{E74D}";
const GLYPH_SECRET: &str = "\u{E72E}";
const GLYPH_IMAGE: &str = "\u{EB9F}";
const GLYPH_FILES: &str = "\u{E8B7}";
const GLYPH_LINK: &str = "\u{E71B}";
const GLYPH_TEXT: &str = "\u{E8C8}";
const GLYPH_PLAY: &str = "\u{E768}";
const GLYPH_STOP: &str = "\u{E71A}";
const GLYPH_AUDIO: &str = "\u{E8D6}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMode {
    Main,
    Guide,
    Settings,
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollbarMetrics {
    pub track_top: f32,
    pub track_bottom: f32,
    pub thumb_top: f32,
    pub thumb_bottom: f32,
    pub max_scroll: usize,
    pub max_vis: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DipRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl DipRect {
    #[inline]
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self { left, top, right, bottom }
    }

    #[inline]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    #[inline]
    pub fn intersects(&self, other: &DipRect) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    #[inline]
    pub fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.left, top: self.top, right: self.right, bottom: self.bottom }
    }

    #[inline]
    pub fn to_physical_rect(&self, dpi: u32) -> RECT {
        let s = dpi.max(96) as f32 / 96.0;
        RECT {
            left: (self.left * s).round() as i32,
            top: (self.top * s).round() as i32,
            right: (self.right * s).round() as i32,
            bottom: (self.bottom * s).round() as i32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    ClearSearch,
    OpenGuide,
    OpenSettings,
    CloseOverlay,
    DismissGuide,
    ScrollbarTrack,
    KindFilter(Option<ClipKind>),
    TimeScope(TimeScope),
    InlinePaste,
    CardItem { idx: usize, item_id: u64 },
    TransformChip(usize),
    PinSelected(u64),
    DeleteSelected(u64),
    AudioPlayToggle,
    CopyOcrSelected,
    FilePathPlain,
    FilePathQuoted,
    FileBase64,
    ImagePngBase64,
    ImageDataUri,
    // Settings panel targets
    SettingCycleHotkey,
    SettingToggleAutostart,
    SettingCycleMaxItems,
    SettingToggleCaptureProtect,
    SettingAddActiveApp,
    SettingResetExcluded,
    SettingRemoveExcluded(usize),
    SettingClearUnpinned,
    SettingClearAll,
}

impl HitTarget {
    pub fn hover_hint(self) -> &'static str {
        match self {
            HitTarget::ClearSearch => "Clear search",
            HitTarget::OpenGuide => "Shortcuts and guide",
            HitTarget::OpenSettings => "Settings · Ctrl+,",
            HitTarget::CloseOverlay => "Back · Esc",
            HitTarget::DismissGuide => "Close guide",
            HitTarget::ScrollbarTrack => "Drag or click to scroll",
            HitTarget::KindFilter(None) => "All items · Tab",
            HitTarget::KindFilter(Some(ClipKind::Text)) => "Text · type:text",
            HitTarget::KindFilter(Some(ClipKind::Image)) => "Images · type:img",
            HitTarget::KindFilter(Some(ClipKind::Files)) => "Files · type:files",
            HitTarget::KindFilter(_) => "Filter by type",
            HitTarget::TimeScope(TimeScope::Today) => "Pinned and today · Ctrl+T",
            HitTarget::TimeScope(TimeScope::Days7) => "Pinned and last 7 days · Ctrl+T",
            HitTarget::TimeScope(TimeScope::All) => "All history · Ctrl+T",
            HitTarget::InlinePaste => "Paste result · Enter",
            HitTarget::CardItem { .. } => "Click select · Enter paste · Ctrl+P pin · Del delete",
            HitTarget::TransformChip(_) => "Transform and paste",
            HitTarget::PinSelected(_) => "Toggle pin · Ctrl+P",
            HitTarget::DeleteSelected(_) => "Delete item · Del",
            HitTarget::AudioPlayToggle => "Play or stop audio",
            HitTarget::CopyOcrSelected => "Paste OCR text",
            HitTarget::FilePathPlain => "Paste file path",
            HitTarget::FilePathQuoted => "Paste quoted path",
            HitTarget::FileBase64 => "Paste file as Base64 · max 2 MB",
            HitTarget::ImagePngBase64 => "Paste PNG as Base64",
            HitTarget::ImageDataUri => "Paste PNG Data URI",
            HitTarget::SettingCycleHotkey => "Cycle summon shortcut",
            HitTarget::SettingToggleAutostart => "Toggle sign-in launch",
            HitTarget::SettingCycleMaxItems => "Cycle history capacity",
            HitTarget::SettingToggleCaptureProtect => "Hide HUD from screen share and capture",
            HitTarget::SettingAddActiveApp => "Exclude previous foreground app",
            HitTarget::SettingResetExcluded => "Restore default exclusions",
            HitTarget::SettingRemoveExcluded(_) => "Remove exclusion",
            HitTarget::SettingClearUnpinned => "Click twice to clear unpinned items",
            HitTarget::SettingClearAll => "Click twice to clear all history",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ComputedHitBox {
    pub rect: DipRect,
    pub target: HitTarget,
}

pub fn hit_test_boxes(boxes: &[ComputedHitBox], x_dip: f32, y_dip: f32) -> Option<HitTarget> {
    for b in boxes.iter().rev() {
        if b.rect.contains(x_dip, y_dip) {
            return Some(b.target);
        }
    }
    None
}

pub struct PopupRenderState<'a> {
    pub ui_mode: UiMode,
    pub query: &'a str,
    pub highlight_terms: &'a [String],
    pub kind_filter: Option<ClipKind>,
    pub time_scope: TimeScope,
    pub total_store_items: usize,
    pub inline_result: Option<&'a InlineResult>,
    pub items: &'a [&'a ClipItem],
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub scrollbar_dragging: bool,
    pub transforms: &'a [TransformAction],
    pub preview_open: bool,
    pub preview_data: Option<&'a PreviewData>,
    pub preview_loading: bool,
    pub audio_playing: bool,
    pub selected_ocr: Option<&'a str>,
    pub hovered_target: Option<HitTarget>,
    pub pressed_target: Option<HitTarget>,
    pub status_toast: &'a str,
    pub now_secs: u64,
    pub config: &'a AppConfig,
    pub autostart_enabled: bool,
    pub active_app: &'a str,
    pub clear_confirm_step: u8, // 0 = none, 1 = unpinned confirm, 2 = all confirm
}

struct BrushCache {
    text: ID2D1SolidColorBrush,
    sub: ID2D1SolidColorBrush,
    card: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    sel: ID2D1SolidColorBrush,
    pressed: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    border_top: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    highlight_bg: ID2D1SolidColorBrush,
    input: ID2D1SolidColorBrush,
    badge: ID2D1SolidColorBrush,
    pin: ID2D1SolidColorBrush,
    danger: ID2D1SolidColorBrush,
}

pub struct PopupRenderer {
    d2d_factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    brushes: Option<BrushCache>,
    /// Bounded LRU bitmap cache (max 16 previews to cap VRAM/RAM)
    preview_bitmaps: HashMap<(u64, u64), ID2D1Bitmap>,
    fmt_title: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_caption: IDWriteTextFormat,
    fmt_section: IDWriteTextFormat,
    fmt_wrap: IDWriteTextFormat,
    fmt_icon: IDWriteTextFormat,
    fmt_icon_lg: IDWriteTextFormat,
    pub palette: ThemePalette,
    pub last_hit_boxes: Vec<ComputedHitBox>,
    pub last_scrollbar: Option<ScrollbarMetrics>,
}

impl PopupRenderer {
    pub fn new() -> Result<Self> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let fmt_title = create_text_format(&dwrite, w!("Segoe UI Variable Display"), 16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false)?;
        let fmt_body = create_text_format(&dwrite, w!("Segoe UI Variable Text"), 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false)?;
        let fmt_caption = create_text_format(&dwrite, w!("Segoe UI Variable Small"), 12.0, DWRITE_FONT_WEIGHT_NORMAL, true, false)?;
        let fmt_section = create_text_format(&dwrite, w!("Segoe UI Variable Small"), 10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false)?;
        let fmt_wrap = create_text_format(&dwrite, w!("Segoe UI Variable Small"), 12.5, DWRITE_FONT_WEIGHT_NORMAL, false, true)?;
        let fmt_icon = create_text_format(&dwrite, w!("Segoe Fluent Icons"), 13.0, DWRITE_FONT_WEIGHT_NORMAL, false, false)?;
        let fmt_icon_lg = create_text_format(&dwrite, w!("Segoe Fluent Icons"), 32.0, DWRITE_FONT_WEIGHT_NORMAL, false, false)?;
        unsafe {
            let _ = fmt_icon.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt_icon_lg.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        }

        Ok(Self {
            d2d_factory,
            dwrite,
            rt: None,
            brushes: None,
            preview_bitmaps: HashMap::with_capacity(16),
            fmt_title,
            fmt_body,
            fmt_caption,
            fmt_section,
            fmt_wrap,
            fmt_icon,
            fmt_icon_lg,
            palette: current_palette(),
            last_hit_boxes: Vec::with_capacity(64),
            last_scrollbar: None,
        })
    }

    pub fn refresh_theme(&mut self, hwnd: HWND) {
        self.palette = current_palette();
        self.brushes = None;
        apply_win11_backdrop(hwnd, self.palette);
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        if let Some(ref rt) = self.rt {
            unsafe { rt.SetDpi(dpi, dpi); }
        }
    }

    pub fn clear_preview_bitmaps(&mut self) {
        self.preview_bitmaps.clear();
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(ref rt) = self.rt {
            let _ = unsafe { rt.Resize(&D2D_SIZE_U { width, height }) };
        }
    }

    fn ensure_target(&mut self, hwnd: HWND, dpi: f32) -> Result<()> {
        if self.rt.is_none() {
            let mut rc = RECT::default();
            unsafe { let _ = GetClientRect(hwnd, &mut rc); }
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: w, height: h },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let target = unsafe { self.d2d_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props)? };
            unsafe { target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); }
            self.rt = Some(target);
            self.brushes = None;
            self.preview_bitmaps.clear();
        } else if let Some(ref rt) = self.rt {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1) as u32;
                let h = (rc.bottom - rc.top).max(1) as u32;
                let cur = rt.GetPixelSize();
                if cur.width != w || cur.height != h {
                    let _ = rt.Resize(&D2D_SIZE_U { width: w, height: h });
                }
                rt.SetDpi(dpi, dpi);
            }
        }

        if self.brushes.is_none() {
            let rt_base: ID2D1RenderTarget = self.rt.as_ref().unwrap().cast()?;
            let p = self.palette;
            let mut hi_bg = p.accent;
            hi_bg.a = if p.high_contrast { 0.45 } else if p.dark { 0.28 } else { 0.20 };
            unsafe {
                self.brushes = Some(BrushCache {
                    text: rt_base.CreateSolidColorBrush(&p.text_primary, None)?,
                    sub: rt_base.CreateSolidColorBrush(&p.text_secondary, None)?,
                    card: rt_base.CreateSolidColorBrush(&p.card_bg, None)?,
                    hover: rt_base.CreateSolidColorBrush(&p.card_hover, None)?,
                    sel: rt_base.CreateSolidColorBrush(&p.card_selected, None)?,
                    pressed: rt_base.CreateSolidColorBrush(&p.card_pressed, None)?,
                    border: rt_base.CreateSolidColorBrush(&p.card_border, None)?,
                    border_top: rt_base.CreateSolidColorBrush(&p.card_border_top, None)?,
                    accent: rt_base.CreateSolidColorBrush(&p.accent, None)?,
                    highlight_bg: rt_base.CreateSolidColorBrush(&hi_bg, None)?,
                    input: rt_base.CreateSolidColorBrush(&p.input_bg, None)?,
                    badge: rt_base.CreateSolidColorBrush(&p.badge_bg, None)?,
                    pin: rt_base.CreateSolidColorBrush(&p.pin_gold, None)?,
                    danger: rt_base.CreateSolidColorBrush(&p.secret_red, None)?,
                });
            }
        }
        Ok(())
    }

    pub fn render(&mut self, hwnd: HWND, dpi: u32, state: &PopupRenderState<'_>) -> Result<()> {
        self.ensure_target(hwnd, dpi as f32)?;
        self.last_hit_boxes.clear();
        self.last_scrollbar = None;

        let palette = self.palette;
        let rt: ID2D1RenderTarget = self.rt.as_ref().unwrap().cast()?;

        // Materialize ID2D1Bitmap for active preview if BGRA pixels are present (LRU capped at 16)
        let active_bmp_key = if state.ui_mode == UiMode::Main {
            if let Some(pd) = state.preview_data {
                if pd.width > 0 && pd.height > 0 && pd.bgra_premul.len() == (pd.width * pd.height * 4) as usize {
                    let key = (pd.item_id, pd.generation);
                    if !self.preview_bitmaps.contains_key(&key) {
                        if self.preview_bitmaps.len() >= 16 {
                            self.preview_bitmaps.clear();
                        }
                        let props = D2D1_BITMAP_PROPERTIES {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                        };
                        if let Ok(bmp) = unsafe {
                            rt.CreateBitmap(
                                D2D_SIZE_U { width: pd.width, height: pd.height },
                                Some(pd.bgra_premul.as_ptr() as *const c_void),
                                pd.width * 4,
                                &props,
                            )
                        } {
                            self.preview_bitmaps.insert(key, bmp);
                        }
                    }
                    Some(key)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let b = self.brushes.as_ref().unwrap();
        let mut hit_boxes = Vec::with_capacity(64);
        let mut computed_sb: Option<ScrollbarMetrics> = None;

        unsafe {
            let size = rt.GetSize();
            let w = size.width;
            let h = size.height;

            rt.BeginDraw();
            rt.Clear(Some(&palette.bg_surface));

            match state.ui_mode {
                UiMode::Guide => {
                    self.render_guide(&rt, b, state, &mut hit_boxes);
                }
                UiMode::Settings => {
                    self.render_settings(&rt, b, state, &mut hit_boxes);
                }
                UiMode::Main => {
                    // 1. SEARCH BAR FRAME + CLEAR (×) / GUIDE (?) / SETTINGS (⚙) BUTTONS
                    let search_rr = D2D1_ROUNDED_RECT { rect: SEARCH_BOX_DIP.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
                    rt.FillRoundedRectangle(&search_rr, &b.input);
                    rt.DrawRoundedRectangle(&search_rr, &b.border, 1.0, None);
                    rt.DrawLine(
                        D2D_POINT_2F { x: SEARCH_BOX_DIP.left + 6.0, y: SEARCH_BOX_DIP.bottom - 1.0 },
                        D2D_POINT_2F { x: SEARCH_BOX_DIP.right - 6.0, y: SEARCH_BOX_DIP.bottom - 1.0 },
                        &b.accent,
                        2.0,
                        None,
                    );
                    draw_text(
                        &rt,
                        GLYPH_SEARCH,
                        &self.fmt_icon,
                        D2D_RECT_F { left: SEARCH_BOX_DIP.left + 6.0, top: SEARCH_BOX_DIP.top, right: SEARCH_BOX_DIP.left + 36.0, bottom: SEARCH_BOX_DIP.bottom },
                        &b.sub,
                    );

                    // Clear button (×) when query is non-empty
                    if !state.query.is_empty() {
                        let clr_r = DipRect::new(386.0, 17.0, 410.0, 43.0);
                        let clr_t = HitTarget::ClearSearch;
                        if state.hovered_target == Some(clr_t) || state.pressed_target == Some(clr_t) {
                            let fill = if state.pressed_target == Some(clr_t) { &b.pressed } else { &b.hover };
                            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: clr_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, fill);
                        }
                        draw_text(&rt, GLYPH_CLEAR, &self.fmt_icon, clr_r.to_d2d(), &b.sub);
                        hit_boxes.push(ComputedHitBox { rect: clr_r, target: clr_t });
                    }

                    // Quick Guide (?) button
                    let help_r = DipRect::new(412.0, 17.0, 436.0, 43.0);
                    let help_t = HitTarget::OpenGuide;
                    if state.hovered_target == Some(help_t) || state.pressed_target == Some(help_t) {
                        let fill = if state.pressed_target == Some(help_t) { &b.pressed } else { &b.hover };
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: help_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, fill);
                    }
                    draw_text(&rt, GLYPH_HELP, &self.fmt_icon, help_r.to_d2d(), &b.sub);
                    hit_boxes.push(ComputedHitBox { rect: help_r, target: help_t });

                    // Settings (⚙) button
                    let set_r = DipRect::new(438.0, 17.0, 462.0, 43.0);
                    let set_t = HitTarget::OpenSettings;
                    if state.hovered_target == Some(set_t) || state.pressed_target == Some(set_t) {
                        let fill = if state.pressed_target == Some(set_t) { &b.pressed } else { &b.hover };
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: set_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, fill);
                    }
                    draw_text(&rt, GLYPH_SETTINGS, &self.fmt_icon, set_r.to_d2d(), &b.sub);
                    hit_boxes.push(ComputedHitBox { rect: set_r, target: set_t });

                    // 2. KIND FILTER TABS (left) + TIME SCOPE SEGMENTED PILLS (right)
                    let filters: &[(Option<ClipKind>, &str, f32)] = &[
                        (None, "All", 36.0),
                        (Some(ClipKind::Text), "Text", 42.0),
                        (Some(ClipKind::Image), "Images", 56.0),
                        (Some(ClipKind::Files), "Files", 42.0),
                    ];
                    let mut fx = LIST_LEFT;
                    for &(kf, lbl, fw) in filters {
                        let fr = DipRect::new(fx, 56.0, fx + fw, 80.0);
                        let active = state.kind_filter == kf;
                        let t = HitTarget::KindFilter(kf);
                        let fill = if active { &b.sel } else if state.hovered_target == Some(t) { &b.hover } else { &b.badge };
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: fr.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, fill);
                        if active {
                            rt.DrawLine(
                                D2D_POINT_2F { x: fr.left + 8.0, y: fr.bottom - 1.5 },
                                D2D_POINT_2F { x: fr.right - 8.0, y: fr.bottom - 1.5 },
                                &b.accent,
                                2.0,
                                None,
                            );
                        }
                        draw_text(&rt, lbl, &self.fmt_caption, D2D_RECT_F { left: fr.left + 8.0, top: fr.top, right: fr.right - 4.0, bottom: fr.bottom }, &b.text);
                        hit_boxes.push(ComputedHitBox { rect: fr, target: t });
                        fx += fw + 5.0;
                    }

                    let is_searching = !state.query.trim().is_empty();
                    if is_searching {
                        let pos_lbl = if state.items.is_empty() {
                            "0 matches".to_string()
                        } else {
                            format!("{} matches · {}/{}", state.items.len(), state.selected_idx + 1, state.items.len())
                        };
                        draw_text(
                            &rt,
                            &pos_lbl,
                            &self.fmt_caption,
                            D2D_RECT_F { left: (fx + 8.0).max(LIST_RIGHT - 156.0), top: 56.0, right: LIST_RIGHT, bottom: 80.0 },
                            &b.accent,
                        );
                    } else {
                        // Segmented TimeScope pills: Today | 7d | All
                        let scopes: &[(TimeScope, &str, f32)] = &[
                            (TimeScope::Today, "Today", 48.0),
                            (TimeScope::Days7, "7d", 32.0),
                            (TimeScope::All, "All", 32.0),
                        ];
                        let total_sw: f32 = scopes.iter().map(|s| s.2).sum::<f32>() + 8.0;
                        let mut sx = LIST_RIGHT - total_sw;
                        let pill_bg = DipRect::new(sx - 2.0, 56.0, LIST_RIGHT, 80.0);
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pill_bg.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, &b.badge);
                        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pill_bg.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, &b.border, 1.0, None);
                        for &(sc, lbl, sw) in scopes {
                            let sr = DipRect::new(sx, 58.0, sx + sw, 78.0);
                            let active = state.time_scope == sc;
                            let st = HitTarget::TimeScope(sc);
                            if active {
                                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sr.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.highlight_bg);
                                rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sr.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.accent, 0.9, None);
                            } else if state.hovered_target == Some(st) {
                                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sr.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.hover);
                            }
                            draw_text(
                                &rt,
                                lbl,
                                &self.fmt_caption,
                                D2D_RECT_F { left: sr.left + 8.0, top: sr.top, right: sr.right - 2.0, bottom: sr.bottom },
                                if active { &b.accent } else { &b.sub },
                            );
                            hit_boxes.push(ComputedHitBox { rect: sr, target: st });
                            sx += sw + 3.0;
                        }
                    }

                    // 3. OPTIONAL INLINE RESULT CARD
                    let mut y = LIST_TOP;
                    if let Some(inl) = state.inline_result {
                        let ir = DipRect::new(LIST_LEFT, y, LIST_RIGHT, y + CARD_HEIGHT);
                        let irr = D2D1_ROUNDED_RECT { rect: ir.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
                        rt.FillRoundedRectangle(&irr, &b.sel);
                        rt.DrawRoundedRectangle(&irr, &b.accent, 1.2, None);
                        draw_text(&rt, &inl.title, &self.fmt_body, D2D_RECT_F { left: ir.left + 14.0, top: ir.top + 5.0, right: ir.right - 12.0, bottom: ir.top + 27.0 }, &b.text);
                        draw_text(&rt, &inl.subtitle, &self.fmt_caption, D2D_RECT_F { left: ir.left + 14.0, top: ir.top + 27.0, right: ir.right - 12.0, bottom: ir.bottom - 4.0 }, &b.sub);
                        hit_boxes.push(ComputedHitBox { rect: ir, target: HitTarget::InlinePaste });
                        y += CARD_STRIDE;
                    }

                    // 4. HISTORY LIST WITH TIME/PIN SECTION HEADERS
                    if state.items.is_empty() && state.inline_result.is_none() {
                        if is_searching {
                            draw_text(&rt, "No matches", &self.fmt_caption, D2D_RECT_F { left: LIST_LEFT + 8.0, top: y + 20.0, right: LIST_RIGHT - 8.0, bottom: y + 48.0 }, &b.sub);
                        } else if state.time_scope != TimeScope::All && state.total_store_items > 0 {
                            let msg = match state.time_scope {
                                TimeScope::Today => "Nothing copied today",
                                TimeScope::Days7 => "Nothing copied in last 7 days",
                                TimeScope::All => "No clipboard history",
                            };
                            draw_text(&rt, msg, &self.fmt_body, D2D_RECT_F { left: LIST_LEFT + 8.0, top: y + 24.0, right: LIST_RIGHT - 8.0, bottom: y + 48.0 }, &b.sub);

                            let mut bx = LIST_LEFT + 8.0;
                            if state.time_scope == TimeScope::Today {
                                let b7 = DipRect::new(bx, y + 58.0, bx + 92.0, y + 86.0);
                                let t7 = HitTarget::TimeScope(TimeScope::Days7);
                                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: b7.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, if state.hovered_target == Some(t7) { &b.hover } else { &b.badge });
                                rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: b7.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, &b.border, 1.0, None);
                                draw_text(&rt, "Show 7d", &self.fmt_caption, D2D_RECT_F { left: b7.left + 14.0, top: b7.top, right: b7.right - 6.0, bottom: b7.bottom }, &b.text);
                                hit_boxes.push(ComputedHitBox { rect: b7, target: t7 });
                                bx += 100.0;
                            }
                            let all_lbl = format!("Show all · {}", state.total_store_items);
                            let ba = DipRect::new(bx, y + 58.0, bx + 118.0, y + 86.0);
                            let ta = HitTarget::TimeScope(TimeScope::All);
                            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: ba.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, if state.hovered_target == Some(ta) { &b.hover } else { &b.highlight_bg });
                            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: ba.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, &b.accent, 1.0, None);
                            draw_text(&rt, &all_lbl, &self.fmt_caption, D2D_RECT_F { left: ba.left + 14.0, top: ba.top, right: ba.right - 6.0, bottom: ba.bottom }, &b.accent);
                            hit_boxes.push(ComputedHitBox { rect: ba, target: ta });
                        } else {
                            draw_text(&rt, "No clipboard history", &self.fmt_caption, D2D_RECT_F { left: LIST_LEFT + 8.0, top: y + 20.0, right: LIST_RIGHT - 8.0, bottom: y + 48.0 }, &b.sub);
                        }
                    } else {
                        let today_start = local_today_start_secs(state.now_secs);
                        let newest_idx = state
                            .items
                            .iter()
                            .position(|it| !it.pinned)
                            .or(if state.items.is_empty() { None } else { Some(0) });
                        let list_start_y = y;
                        let mut cy = y;
                        let mut last_group: Option<&'static str> = None;
                        let mut rendered_cards = 0usize;
                        let mut first_header_drawn = false;

                        for (abs_idx, item) in state.items.iter().enumerate().skip(state.scroll_offset) {
                            let group = if is_searching {
                                "RESULTS"
                            } else {
                                time_group_label(item.last_used_at, item.pinned, today_start)
                            };
                            if last_group != Some(group) {
                                let hdr_h = 18.0;
                                if cy + hdr_h + CARD_HEIGHT > LIST_BOTTOM {
                                    break;
                                }
                                draw_text(
                                    &rt,
                                    group,
                                    &self.fmt_section,
                                    D2D_RECT_F { left: LIST_LEFT + 4.0, top: cy, right: LIST_RIGHT - 84.0, bottom: cy + hdr_h },
                                    &b.sub,
                                );
                                if !first_header_drawn {
                                    first_header_drawn = true;
                                    let count_lbl = format!("{}/{}", state.selected_idx + 1, state.items.len());
                                    draw_text(
                                        &rt,
                                        &count_lbl,
                                        &self.fmt_section,
                                        D2D_RECT_F { left: LIST_RIGHT - 72.0, top: cy, right: LIST_RIGHT - 2.0, bottom: cy + hdr_h },
                                        &b.sub,
                                    );
                                }
                                cy += hdr_h + 2.0;
                                last_group = Some(group);
                            }

                            if cy + CARD_HEIGHT > LIST_BOTTOM {
                                break;
                            }
                            rendered_cards += 1;
                            let is_selected = abs_idx == state.selected_idx;
                            let is_newest = newest_idx == Some(abs_idx) && state.inline_result.is_none() && !is_searching && state.kind_filter.is_none();
                            let cr = DipRect::new(LIST_LEFT, cy, LIST_RIGHT, cy + CARD_HEIGHT);
                            let ct = HitTarget::CardItem { idx: abs_idx, item_id: item.id };
                            let fill = if state.pressed_target == Some(ct) { &b.pressed } else if is_selected { &b.sel } else if state.hovered_target == Some(ct) { &b.hover } else { &b.card };
                            let crr = D2D1_ROUNDED_RECT { rect: cr.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
                            rt.FillRoundedRectangle(&crr, fill);
                            rt.DrawRoundedRectangle(&crr, &b.border, 1.0, None);
                            if is_selected {
                                rt.DrawLine(D2D_POINT_2F { x: cr.left + 6.0, y: cr.top + 0.5 }, D2D_POINT_2F { x: cr.right - 6.0, y: cr.top + 0.5 }, &b.border_top, 1.0, None);
                                rt.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: cr.left + 2.0, top: cy + 12.0, right: cr.left + 5.0, bottom: cy + CARD_HEIGHT - 12.0 }, radiusX: 1.5, radiusY: 1.5 },
                                    &b.accent,
                                );
                            }

                            if item.kind == ClipKind::Color {
                                if let Some(c) = item.color_rgba {
                                    let sw_col = rgba(((c >> 24) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, 1.0);
                                    if let Ok(sw_brush) = rt.CreateSolidColorBrush(&sw_col, None) {
                                        let sr = D2D1_ROUNDED_RECT {
                                            rect: D2D_RECT_F { left: cr.left + 15.0, top: cy + 18.0, right: cr.left + 31.0, bottom: cy + 34.0 },
                                            radiusX: 4.0,
                                            radiusY: 4.0,
                                        };
                                        rt.FillRoundedRectangle(&sr, &sw_brush);
                                        rt.DrawRoundedRectangle(&sr, &b.border_top, 1.0, None);
                                    }
                                }
                            } else {
                                let (glyph, g_brush) = match item.kind {
                                    ClipKind::Secret => (GLYPH_SECRET, &b.danger),
                                    ClipKind::Image => (GLYPH_IMAGE, &b.accent),
                                    ClipKind::Files => (GLYPH_FILES, &b.accent),
                                    ClipKind::Url => (GLYPH_LINK, &b.accent),
                                    _ => (GLYPH_TEXT, &b.sub),
                                };
                                draw_text(&rt, glyph, &self.fmt_icon, D2D_RECT_F { left: cr.left + 10.0, top: cy + 8.0, right: cr.left + 36.0, bottom: cy + 44.0 }, g_brush);
                            }

                            let title_right = if is_newest {
                                if item.pinned { cr.right - 72.0 } else { cr.right - 52.0 }
                            } else if item.pinned {
                                cr.right - 28.0
                            } else {
                                cr.right - 12.0
                            };

                            // Check for OCR search hit on Image items -> show [OCR] badge + matched excerpt
                            let ocr_excerpt = if item.kind == ClipKind::Image && !state.highlight_terms.is_empty() {
                                item.image
                                    .as_ref()
                                    .and_then(|im| im.ocr_text.as_deref())
                                    .and_then(|ocr| extract_ocr_match_excerpt(ocr, state.highlight_terms, 44))
                            } else {
                                None
                            };

                            let (title_left, preview) = if let Some(excerpt) = ocr_excerpt {
                                let ob = DipRect::new(cr.left + 40.0, cy + 7.0, cr.left + 80.0, cy + 25.0);
                                let obrr = D2D1_ROUNDED_RECT { rect: ob.to_d2d(), radiusX: 4.0, radiusY: 4.0 };
                                rt.FillRoundedRectangle(&obrr, &b.highlight_bg);
                                rt.DrawRoundedRectangle(&obrr, &b.accent, 0.9, None);
                                draw_text(&rt, "OCR", &self.fmt_caption, D2D_RECT_F { left: ob.left + 7.0, top: ob.top, right: ob.right - 2.0, bottom: ob.bottom }, &b.accent);
                                (cr.left + 86.0, excerpt)
                            } else {
                                (cr.left + 40.0, one_line_preview(item))
                            };

                            let title_rect = D2D_RECT_F { left: title_left, top: cy + 5.0, right: title_right, bottom: cy + 27.0 };
                            if !state.highlight_terms.is_empty() && item.kind != ClipKind::Secret {
                                let spans = find_highlight_utf16_ranges(&preview, state.highlight_terms);
                                if !spans.is_empty() {
                                    draw_text_highlighted(&rt, &self.dwrite, &preview, &self.fmt_body, title_rect, &b.text, &b.highlight_bg, &spans);
                                } else {
                                    draw_text(&rt, &preview, &self.fmt_body, title_rect, &b.text);
                                }
                            } else {
                                draw_text(&rt, &preview, &self.fmt_body, title_rect, &b.text);
                            }

                            let clock = format_local_clock(item.last_used_at, state.now_secs);
                            let age = format_age(state.now_secs.saturating_sub(item.last_used_at));
                            let app_lbl = if item.source.app_name.is_empty() { "Clipboard" } else { item.source.app_name.trim_end_matches(".exe") };
                            let mut meta = if clock.is_empty() {
                                format!("{age} · {app_lbl}")
                            } else {
                                format!("{clock} · {age} · {app_lbl}")
                            };
                            if item.kind == ClipKind::Secret { meta.push_str(" · RAM only"); }
                            draw_text(&rt, &meta, &self.fmt_caption, D2D_RECT_F { left: cr.left + 40.0, top: cy + 27.0, right: cr.right - 34.0, bottom: cy + 47.0 }, if item.kind == ClipKind::Secret { &b.danger } else { &b.sub });

                            if abs_idx < 9 {
                                let k_lbl = format!("^{}", abs_idx + 1);
                                draw_text(&rt, &k_lbl, &self.fmt_section, D2D_RECT_F { left: cr.right - 26.0, top: cy + 28.0, right: cr.right - 6.0, bottom: cy + 46.0 }, &b.sub);
                            }

                            if is_newest {
                                let br_right = if item.pinned { cr.right - 28.0 } else { cr.right - 8.0 };
                                let br = DipRect::new(br_right - 38.0, cy + 7.0, br_right, cy + 25.0);
                                let brr = D2D1_ROUNDED_RECT { rect: br.to_d2d(), radiusX: 4.0, radiusY: 4.0 };
                                rt.FillRoundedRectangle(&brr, &b.badge);
                                rt.DrawRoundedRectangle(&brr, &b.accent, 1.0, None);
                                draw_text(&rt, "New", &self.fmt_caption, D2D_RECT_F { left: br.left + 7.0, top: br.top, right: br.right - 2.0, bottom: br.bottom }, &b.accent);
                            }

                            if item.pinned {
                                draw_text(&rt, GLYPH_PIN, &self.fmt_icon, D2D_RECT_F { left: cr.right - 26.0, top: cy + 8.0, right: cr.right - 6.0, bottom: cy + 30.0 }, &b.pin);
                            }
                            hit_boxes.push(ComputedHitBox { rect: cr, target: ct });
                            cy += CARD_STRIDE;
                        }

                        // Interactive Win11 vertical scrollbar when history exceeds visible rows
                        let max_vis = rendered_cards.max(1);
                        if state.items.len() > max_vis {
                            let track_top = list_start_y + 2.0;
                            let track_bottom = (LIST_BOTTOM - 4.0).max(track_top + 24.0);
                            let track_h = (track_bottom - track_top).max(24.0);
                            let sb_active = state.scrollbar_dragging || state.hovered_target == Some(HitTarget::ScrollbarTrack);
                            let sb_left = if sb_active { LIST_RIGHT + 3.0 } else { LIST_RIGHT + 4.0 };
                            let sb_right = if sb_active { LIST_RIGHT + 9.0 } else { LIST_RIGHT + 8.0 };
                            let sb_rad = if sb_active { 3.0 } else { 2.0 };
                            let track_r = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F { left: sb_left, top: track_top, right: sb_right, bottom: track_bottom },
                                radiusX: sb_rad,
                                radiusY: sb_rad,
                            };
                            rt.FillRoundedRectangle(&track_r, &b.border);

                            let total = state.items.len() as f32;
                            let thumb_h = ((max_vis as f32 / total) * track_h).clamp(24.0, track_h);
                            let max_scroll = state.items.len() - max_vis;
                            let ratio = (state.scroll_offset as f32 / max_scroll as f32).clamp(0.0, 1.0);
                            let thumb_top = track_top + ratio * (track_h - thumb_h);
                            let thumb_bottom = thumb_top + thumb_h;
                            let thumb_r = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F { left: sb_left, top: thumb_top, right: sb_right, bottom: thumb_bottom },
                                radiusX: sb_rad,
                                radiusY: sb_rad,
                            };
                            rt.FillRoundedRectangle(&thumb_r, if state.scrollbar_dragging { &b.accent } else if sb_active { &b.text } else { &b.sub });

                            hit_boxes.push(ComputedHitBox {
                                rect: DipRect::new(LIST_RIGHT + 1.0, track_top, POPUP_LOGICAL_W as f32 - 2.0, track_bottom),
                                target: HitTarget::ScrollbarTrack,
                            });
                            computed_sb = Some(ScrollbarMetrics {
                                track_top,
                                track_bottom,
                                thumb_top,
                                thumb_bottom,
                                max_scroll,
                                max_vis,
                            });
                        }
                    }

                    // 5. BOTTOM TRANSFORM + PIN / DELETE STRIP
                    if let Some(sel) = state.items.get(state.selected_idx).copied() {
                        let mut tx = LIST_LEFT;
                        let max_tx = LIST_RIGHT - 88.0;
                        let mut draw_chip = |label: &str, w: f32, target: HitTarget, accent_border: bool| {
                            if tx + w > max_tx { return; }
                            let tr = DipRect::new(tx, ACTION_BAR_TOP, tx + w, ACTION_BAR_TOP + 26.0);
                            let fill = if state.pressed_target == Some(target) { &b.pressed } else if state.hovered_target == Some(target) { &b.hover } else { &b.badge };
                            let trr = D2D1_ROUNDED_RECT { rect: tr.to_d2d(), radiusX: 4.0, radiusY: 4.0 };
                            rt.FillRoundedRectangle(&trr, fill);
                            rt.DrawRoundedRectangle(&trr, if accent_border { &b.accent } else { &b.border }, 1.0, None);
                            draw_text(&rt, label, &self.fmt_caption, D2D_RECT_F { left: tr.left + 8.0, top: tr.top, right: tr.right - 4.0, bottom: tr.bottom }, &b.text);
                            hit_boxes.push(ComputedHitBox { rect: tr, target });
                            tx += w + 6.0;
                        };
                        match sel.kind {
                            ClipKind::Files => {
                                draw_chip("Path", 48.0, HitTarget::FilePathPlain, false);
                                draw_chip("Quoted", 60.0, HitTarget::FilePathQuoted, false);
                                draw_chip("Base64", 60.0, HitTarget::FileBase64, false);
                            }
                            ClipKind::Image => {
                                if state.selected_ocr.is_some() {
                                    draw_chip("OCR", 48.0, HitTarget::CopyOcrSelected, true);
                                }
                                draw_chip("PNG Base64", 84.0, HitTarget::ImagePngBase64, false);
                                draw_chip("Data URI", 70.0, HitTarget::ImageDataUri, false);
                            }
                            _ => {
                                for (ti, act) in state.transforms.iter().take(3).enumerate() {
                                    let tw = (act.label.chars().count() as f32 * 8.5 + 18.0).clamp(64.0, 128.0);
                                    draw_chip(act.label, tw, HitTarget::TransformChip(ti), false);
                                }
                            }
                        }

                        let pin_r = DipRect::new(LIST_RIGHT - 68.0, ACTION_BAR_TOP, LIST_RIGHT - 38.0, ACTION_BAR_TOP + 26.0);
                        let pin_t = HitTarget::PinSelected(sel.id);
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pin_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, if state.hovered_target == Some(pin_t) { &b.hover } else { &b.badge });
                        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pin_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.border, 1.0, None);
                        draw_text(&rt, GLYPH_PIN, &self.fmt_icon, pin_r.to_d2d(), if sel.pinned { &b.pin } else { &b.sub });
                        hit_boxes.push(ComputedHitBox { rect: pin_r, target: pin_t });

                        let del_r = DipRect::new(LIST_RIGHT - 32.0, ACTION_BAR_TOP, LIST_RIGHT, ACTION_BAR_TOP + 26.0);
                        let del_t = HitTarget::DeleteSelected(sel.id);
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: del_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, if state.hovered_target == Some(del_t) { &b.hover } else { &b.badge });
                        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: del_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.border, 1.0, None);
                        draw_text(&rt, GLYPH_DELETE, &self.fmt_icon, del_r.to_d2d(), &b.danger);
                        hit_boxes.push(ComputedHitBox { rect: del_r, target: del_t });
                    }

                    // 6. ON-DEMAND QUICK-LOOK PREVIEW PANE (x: 480..764, only when preview_open)
                    if state.preview_open && w >= 720.0 {
                        let pr = DipRect::new(PREVIEW_LEFT, PREVIEW_TOP, PREVIEW_RIGHT, PREVIEW_BOTTOM);
                        let prr = D2D1_ROUNDED_RECT { rect: pr.to_d2d(), radiusX: 8.0, radiusY: 8.0 };
                        rt.FillRoundedRectangle(&prr, &b.card);
                        rt.DrawRoundedRectangle(&prr, &b.border, 1.0, None);

                        let stage = DipRect::new(PREVIEW_LEFT + 12.0, PREVIEW_TOP + 12.0, PREVIEW_RIGHT - 12.0, PREVIEW_TOP + 292.0);
                        let stage_rr = D2D1_ROUNDED_RECT { rect: stage.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
                        rt.FillRoundedRectangle(&stage_rr, &b.input);

                        if let Some(pd) = state.preview_data {
                            if let Some(key) = active_bmp_key {
                                if let Some(bmp) = self.preview_bitmaps.get(&key) {
                                    let dest = fit_aspect(stage, pd.width as f32, pd.height as f32);
                                    rt.DrawBitmap(bmp, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                                }
                            } else if let Some(ref excerpt) = pd.text_excerpt {
                                draw_text(&rt, excerpt, &self.fmt_wrap, D2D_RECT_F { left: stage.left + 10.0, top: stage.top + 10.0, right: stage.right - 10.0, bottom: stage.bottom - 10.0 }, &b.text);
                            } else if pd.kind == FilePreviewKind::Audio {
                                draw_text(&rt, GLYPH_AUDIO, &self.fmt_icon_lg, stage.to_d2d(), &b.accent);
                            } else if state.preview_loading {
                                draw_text(&rt, "Loading", &self.fmt_caption, stage.to_d2d(), &b.sub);
                            } else if let Some(ref notice) = pd.notice {
                                draw_text(&rt, notice, &self.fmt_wrap, D2D_RECT_F { left: stage.left + 12.0, top: stage.top + 12.0, right: stage.right - 12.0, bottom: stage.bottom - 10.0 }, &b.sub);
                            }

                            draw_text(&rt, &pd.title, &self.fmt_body, D2D_RECT_F { left: PREVIEW_LEFT + 12.0, top: PREVIEW_TOP + 302.0, right: PREVIEW_RIGHT - 12.0, bottom: PREVIEW_TOP + 324.0 }, &b.text);
                            draw_text(&rt, &pd.subtitle, &self.fmt_caption, D2D_RECT_F { left: PREVIEW_LEFT + 12.0, top: PREVIEW_TOP + 324.0, right: PREVIEW_RIGHT - 12.0, bottom: PREVIEW_TOP + 344.0 }, &b.sub);
                            if let Some(ocr) = state.selected_ocr {
                                let bounded_ocr: String = ocr.chars().take(1_500).collect();
                                draw_text(&rt, &bounded_ocr, &self.fmt_wrap, D2D_RECT_F { left: PREVIEW_LEFT + 12.0, top: PREVIEW_TOP + 350.0, right: PREVIEW_RIGHT - 12.0, bottom: PREVIEW_BOTTOM - 8.0 }, &b.text);
                            }

                            if let Some(ref notice) = pd.notice {
                                draw_text(&rt, notice, &self.fmt_caption, D2D_RECT_F { left: PREVIEW_LEFT + 12.0, top: PREVIEW_TOP + 348.0, right: PREVIEW_RIGHT - 12.0, bottom: PREVIEW_TOP + 368.0 }, &b.pin);
                            }

                            if pd.kind == FilePreviewKind::Audio {
                                let play_r = DipRect::new(PREVIEW_LEFT + 12.0, PREVIEW_TOP + 382.0, PREVIEW_RIGHT - 12.0, PREVIEW_TOP + 416.0);
                                let pt = HitTarget::AudioPlayToggle;
                                let fill = if state.audio_playing { &b.sel } else if state.hovered_target == Some(pt) { &b.hover } else { &b.badge };
                                let prr2 = D2D1_ROUNDED_RECT { rect: play_r.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
                                rt.FillRoundedRectangle(&prr2, fill);
                                rt.DrawRoundedRectangle(&prr2, if state.audio_playing { &b.accent } else { &b.border }, 1.0, None);
                                let g = if state.audio_playing { GLYPH_STOP } else { GLYPH_PLAY };
                                draw_text(&rt, g, &self.fmt_icon, D2D_RECT_F { left: play_r.left + 8.0, top: play_r.top, right: play_r.left + 32.0, bottom: play_r.bottom }, &b.accent);
                                let lbl = if state.audio_playing {
                                    "Stop".to_string()
                                } else if let Some(ref d) = pd.duration_text {
                                    format!("Play · {d}")
                                } else {
                                    "Play".to_string()
                                };
                                draw_text(&rt, &lbl, &self.fmt_body, D2D_RECT_F { left: play_r.left + 34.0, top: play_r.top, right: play_r.right - 8.0, bottom: play_r.bottom }, &b.text);
                                hit_boxes.push(ComputedHitBox { rect: play_r, target: pt });
                            }
                        } else if let Some(sel) = state.items.get(state.selected_idx).copied() {
                            let bounded_txt: String = if sel.kind == ClipKind::Secret {
                                "••••••••".to_string()
                            } else {
                                sel.text.chars().take(4_000).collect()
                            };
                            draw_text(&rt, &bounded_txt, &self.fmt_wrap, D2D_RECT_F { left: stage.left + 10.0, top: stage.top + 10.0, right: stage.right - 10.0, bottom: stage.bottom - 10.0 }, &b.text);
                            draw_text(&rt, "Full text", &self.fmt_caption, D2D_RECT_F { left: PREVIEW_LEFT + 12.0, top: PREVIEW_TOP + 302.0, right: PREVIEW_RIGHT - 12.0, bottom: PREVIEW_TOP + 324.0 }, &b.sub);
                        }
                    }
                }
            }

            // 7. CALM FOOTER
            rt.DrawLine(D2D_POINT_2F { x: 16.0, y: FOOTER_TOP }, D2D_POINT_2F { x: w - 16.0, y: FOOTER_TOP }, &b.border, 1.0, None);
            let footer_msg = if !state.status_toast.is_empty() {
                state.status_toast
            } else if let Some(hov) = state.hovered_target {
                hov.hover_hint()
            } else {
                match state.ui_mode {
                    UiMode::Main => "Click select · Enter paste · Space preview · Tab filter",
                    UiMode::Guide => "Esc close",
                    UiMode::Settings => "Saved automatically · Esc back",
                }
            };
            draw_text(&rt, footer_msg, &self.fmt_caption, D2D_RECT_F { left: 16.0, top: FOOTER_TOP, right: w - 16.0, bottom: h }, if !state.status_toast.is_empty() { &b.accent } else { &b.sub });

            rt.EndDraw(None, None)?;
        }

        self.last_hit_boxes = hit_boxes;
        self.last_scrollbar = computed_sb;
        Ok(())
    }

    unsafe fn render_guide(
        &self,
        rt: &ID2D1RenderTarget,
        b: &BrushCache,
        state: &PopupRenderState<'_>,
        hit_boxes: &mut Vec<ComputedHitBox>,
    ) {
        // Header
        let back_r = DipRect::new(LIST_LEFT, 16.0, LIST_LEFT + 28.0, 44.0);
        let back_t = HitTarget::CloseOverlay;
        if state.hovered_target == Some(back_t) {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: back_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.hover);
        }
        draw_text(rt, GLYPH_BACK, &self.fmt_icon, back_r.to_d2d(), &b.text);
        hit_boxes.push(ComputedHitBox { rect: back_r, target: back_t });

        draw_text(rt, "Quick Guide", &self.fmt_title, D2D_RECT_F { left: LIST_LEFT + 34.0, top: 14.0, right: LIST_RIGHT, bottom: 46.0 }, &b.text);

        let hk = state.config.hotkey.label();
        let cards: [(&str, String); 4] = [
            ("Summon & Paste", format!("Press {hk} to open. Click to select, click again or press Enter to paste.")),
            ("Search Syntax", "Combine terms with AND, -exclude, app:name, type:kind, is:pinned, and today.".to_string()),
            ("Keyboard", "Arrows, Home/End, PageUp/Down, Ctrl+1–9 paste, Ctrl+P pin, Del delete, Space preview, Tab filter.".to_string()),
            ("Privacy", "Offline only. History is DPAPI-encrypted. Secrets stay in RAM and wipe on lock.".to_string()),
        ];

        let mut y = 58.0;
        for (title, body) in &cards {
            let cr = DipRect::new(LIST_LEFT, y, LIST_RIGHT, y + 80.0);
            let crr = D2D1_ROUNDED_RECT { rect: cr.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
            rt.FillRoundedRectangle(&crr, &b.card);
            rt.DrawRoundedRectangle(&crr, &b.border, 1.0, None);
            draw_text(rt, title, &self.fmt_body, D2D_RECT_F { left: cr.left + 12.0, top: cr.top + 6.0, right: cr.right - 12.0, bottom: cr.top + 28.0 }, &b.accent);
            draw_text(rt, body, &self.fmt_wrap, D2D_RECT_F { left: cr.left + 12.0, top: cr.top + 30.0, right: cr.right - 12.0, bottom: cr.bottom - 6.0 }, &b.text);
            y += 88.0;
        }

        // Primary CTA button
        let btn_r = DipRect::new(LIST_LEFT, 418.0, LIST_RIGHT, 456.0);
        let btn_t = HitTarget::DismissGuide;
        let fill = if state.pressed_target == Some(btn_t) { &b.pressed } else if state.hovered_target == Some(btn_t) { &b.sel } else { &b.highlight_bg };
        let brr = D2D1_ROUNDED_RECT { rect: btn_r.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
        rt.FillRoundedRectangle(&brr, fill);
        rt.DrawRoundedRectangle(&brr, &b.accent, 1.2, None);
        draw_text(rt, "Done", &self.fmt_body, D2D_RECT_F { left: btn_r.left + 206.0, top: btn_r.top, right: btn_r.right - 16.0, bottom: btn_r.bottom }, &b.text);
        hit_boxes.push(ComputedHitBox { rect: btn_r, target: btn_t });
    }

    unsafe fn render_settings(
        &self,
        rt: &ID2D1RenderTarget,
        b: &BrushCache,
        state: &PopupRenderState<'_>,
        hit_boxes: &mut Vec<ComputedHitBox>,
    ) {
        // Header
        let back_r = DipRect::new(LIST_LEFT, 16.0, LIST_LEFT + 28.0, 44.0);
        let back_t = HitTarget::CloseOverlay;
        if state.hovered_target == Some(back_t) {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: back_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.hover);
        }
        draw_text(rt, GLYPH_BACK, &self.fmt_icon, back_r.to_d2d(), &b.text);
        hit_boxes.push(ComputedHitBox { rect: back_r, target: back_t });

        draw_text(rt, "Settings", &self.fmt_title, D2D_RECT_F { left: LIST_LEFT + 34.0, top: 14.0, right: LIST_RIGHT, bottom: 46.0 }, &b.text);

        // Helper for a clean setting row
        let mut draw_row = |y: f32, title: &str, subtitle: &str, value_lbl: &str, target: HitTarget, accent_val: bool| {
            let cr = DipRect::new(LIST_LEFT, y, LIST_RIGHT, y + 46.0);
            let crr = D2D1_ROUNDED_RECT { rect: cr.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
            rt.FillRoundedRectangle(&crr, &b.card);
            rt.DrawRoundedRectangle(&crr, &b.border, 1.0, None);
            draw_text(rt, title, &self.fmt_body, D2D_RECT_F { left: cr.left + 12.0, top: cr.top + 4.0, right: cr.right - 136.0, bottom: cr.top + 24.0 }, &b.text);
            draw_text(rt, subtitle, &self.fmt_caption, D2D_RECT_F { left: cr.left + 12.0, top: cr.top + 24.0, right: cr.right - 136.0, bottom: cr.bottom - 4.0 }, &b.sub);

            let vr = DipRect::new(cr.right - 128.0, cr.top + 9.0, cr.right - 10.0, cr.bottom - 9.0);
            let fill = if state.pressed_target == Some(target) { &b.pressed } else if state.hovered_target == Some(target) { &b.hover } else if accent_val { &b.highlight_bg } else { &b.badge };
            let vrr = D2D1_ROUNDED_RECT { rect: vr.to_d2d(), radiusX: 5.0, radiusY: 5.0 };
            rt.FillRoundedRectangle(&vrr, fill);
            rt.DrawRoundedRectangle(&vrr, if accent_val { &b.accent } else { &b.border }, 1.0, None);
            draw_text(rt, value_lbl, &self.fmt_caption, D2D_RECT_F { left: vr.left + 10.0, top: vr.top, right: vr.right - 6.0, bottom: vr.bottom }, if accent_val { &b.accent } else { &b.text });
            hit_boxes.push(ComputedHitBox { rect: vr, target });
        };

        // 1. Hotkey
        draw_row(
            54.0,
            "Shortcut",
            "Global summon hotkey",
            state.config.hotkey.label(),
            HitTarget::SettingCycleHotkey,
            true,
        );

        // 2. Autostart
        draw_row(
            106.0,
            "Launch at sign-in",
            "Background startup",
            if state.autostart_enabled { "On" } else { "Off" },
            HitTarget::SettingToggleAutostart,
            state.autostart_enabled,
        );

        // 3. Max history items
        let max_lbl = format!("{}", state.config.max_items);
        draw_row(
            158.0,
            "History limit",
            "DPAPI-encrypted local WAL",
            &max_lbl,
            HitTarget::SettingCycleMaxItems,
            false,
        );

        // 4. Screen capture & lock-screen security
        draw_row(
            210.0,
            "Capture protection",
            "Hide from screen share · wipe secrets on lock",
            if state.config.protect_from_capture { "On" } else { "Off" },
            HitTarget::SettingToggleCaptureProtect,
            state.config.protect_from_capture,
        );

        // 5. Excluded apps card
        let ex_r = DipRect::new(LIST_LEFT, 262.0, LIST_RIGHT, 396.0);
        let ex_rr = D2D1_ROUNDED_RECT { rect: ex_r.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
        rt.FillRoundedRectangle(&ex_rr, &b.card);
        rt.DrawRoundedRectangle(&ex_rr, &b.border, 1.0, None);
        draw_text(rt, "Excluded apps", &self.fmt_body, D2D_RECT_F { left: ex_r.left + 12.0, top: ex_r.top + 6.0, right: ex_r.right - 140.0, bottom: ex_r.top + 28.0 }, &b.text);

        // Reset defaults button
        let rst_r = DipRect::new(ex_r.right - 72.0, ex_r.top + 6.0, ex_r.right - 10.0, ex_r.top + 28.0);
        let rst_t = HitTarget::SettingResetExcluded;
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rst_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, if state.hovered_target == Some(rst_t) { &b.hover } else { &b.badge });
        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rst_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.border, 1.0, None);
        draw_text(rt, "Reset", &self.fmt_caption, D2D_RECT_F { left: rst_r.left + 14.0, top: rst_r.top, right: rst_r.right - 4.0, bottom: rst_r.bottom }, &b.sub);
        hit_boxes.push(ComputedHitBox { rect: rst_r, target: rst_t });

        // Excluded app chips (click to remove)
        let mut cx = ex_r.left + 12.0;
        let mut cy = ex_r.top + 34.0;
        for (idx, app) in state.config.excluded_apps.iter().enumerate() {
            let short = app.trim_end_matches(".exe");
            let lbl = format!("{short} ×");
            let cw = (lbl.chars().count() as f32 * 8.0 + 18.0).clamp(58.0, 148.0);
            if cx + cw > ex_r.right - 12.0 {
                cx = ex_r.left + 12.0;
                cy += 28.0;
            }
            if cy + 24.0 > ex_r.bottom - 36.0 {
                break;
            }
            let chip_r = DipRect::new(cx, cy, cx + cw, cy + 24.0);
            let chip_t = HitTarget::SettingRemoveExcluded(idx);
            let fill = if state.hovered_target == Some(chip_t) { &b.hover } else { &b.badge };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: chip_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, fill);
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: chip_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.border, 1.0, None);
            draw_text(rt, &lbl, &self.fmt_caption, D2D_RECT_F { left: chip_r.left + 8.0, top: chip_r.top, right: chip_r.right - 4.0, bottom: chip_r.bottom }, &b.text);
            hit_boxes.push(ComputedHitBox { rect: chip_r, target: chip_t });
            cx += cw + 6.0;
        }

        // Quick-add currently active app button
        let add_lbl = if !state.active_app.is_empty() {
            format!("+ Exclude {}", state.active_app.trim_end_matches(".exe"))
        } else {
            "Open from another app to add exclusion".to_string()
        };
        let add_r = DipRect::new(ex_r.left + 12.0, ex_r.bottom - 32.0, ex_r.right - 12.0, ex_r.bottom - 6.0);
        if !state.active_app.is_empty() {
            let add_t = HitTarget::SettingAddActiveApp;
            let fill = if state.hovered_target == Some(add_t) { &b.hover } else { &b.badge };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: add_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, fill);
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: add_r.to_d2d(), radiusX: 4.0, radiusY: 4.0 }, &b.accent, 0.9, None);
            draw_text(rt, &add_lbl, &self.fmt_caption, D2D_RECT_F { left: add_r.left + 10.0, top: add_r.top, right: add_r.right - 8.0, bottom: add_r.bottom }, &b.accent);
            hit_boxes.push(ComputedHitBox { rect: add_r, target: add_t });
        } else {
            draw_text(rt, &add_lbl, &self.fmt_caption, add_r.to_d2d(), &b.sub);
        }

        // 6. Clear history buttons (2-click confirm)
        let cu_r = DipRect::new(LIST_LEFT, 406.0, LIST_LEFT + 218.0, 442.0);
        let cu_t = HitTarget::SettingClearUnpinned;
        let cu_confirm = state.clear_confirm_step == 1;
        let cu_lbl = if cu_confirm { "Confirm clear unpinned" } else { "Clear unpinned" };
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: cu_r.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, if state.hovered_target == Some(cu_t) { &b.hover } else { &b.badge });
        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: cu_r.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, if cu_confirm { &b.danger } else { &b.border }, 1.0, None);
        draw_text(rt, cu_lbl, &self.fmt_caption, D2D_RECT_F { left: cu_r.left + 12.0, top: cu_r.top, right: cu_r.right - 6.0, bottom: cu_r.bottom }, if cu_confirm { &b.danger } else { &b.text });
        hit_boxes.push(ComputedHitBox { rect: cu_r, target: cu_t });

        let ca_r = DipRect::new(LIST_LEFT + 226.0, 406.0, LIST_RIGHT, 442.0);
        let ca_t = HitTarget::SettingClearAll;
        let ca_confirm = state.clear_confirm_step == 2;
        let ca_lbl = if ca_confirm { "Confirm clear all" } else { "Clear all" };
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: ca_r.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, if state.hovered_target == Some(ca_t) { &b.hover } else { &b.badge });
        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: ca_r.to_d2d(), radiusX: 5.0, radiusY: 5.0 }, &b.danger, if ca_confirm { 1.5 } else { 0.9 }, None);
        draw_text(rt, ca_lbl, &self.fmt_caption, D2D_RECT_F { left: ca_r.left + 12.0, top: ca_r.top, right: ca_r.right - 6.0, bottom: ca_r.bottom }, &b.danger);
        hit_boxes.push(ComputedHitBox { rect: ca_r, target: ca_t });
    }
}

unsafe fn draw_text_highlighted(
    rt: &ID2D1RenderTarget,
    dwrite: &IDWriteFactory,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    text_brush: &ID2D1SolidColorBrush,
    hi_bg_brush: &ID2D1SolidColorBrush,
    spans: &[(u32, u32)],
) {
    let wide: Vec<u16> = text.encode_utf16().take(160).collect();
    if wide.is_empty() {
        return;
    }
    let max_w = (rect.right - rect.left).max(1.0);
    let max_h = (rect.bottom - rect.top).max(1.0);
    let Ok(layout) = dwrite.CreateTextLayout(&wide, fmt, max_w, max_h) else {
        draw_text(rt, text, fmt, rect, text_brush);
        return;
    };

    for &(start, len) in spans.iter().take(8) {
        if len == 0 || start as usize >= wide.len() {
            continue;
        }
        let clamped_len = len.min((wide.len() as u32).saturating_sub(start));
        let _ = layout.SetFontWeight(
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_RANGE {
                startPosition: start,
                length: clamped_len,
            },
        );

        let mut metrics = [DWRITE_HIT_TEST_METRICS::default(); 4];
        let mut actual = 0u32;
        if layout
            .HitTestTextRange(start, clamped_len, rect.left, rect.top, Some(&mut metrics), &mut actual)
            .is_ok()
        {
            for m in metrics.iter().take((actual as usize).min(metrics.len())) {
                if m.width <= 0.0 || m.height <= 0.0 {
                    continue;
                }
                let hl = D2D_RECT_F {
                    left: (m.left - 1.5).max(rect.left),
                    top: (m.top + 1.0).max(rect.top),
                    right: (m.left + m.width + 1.5).min(rect.right),
                    bottom: (m.top + m.height - 1.0).min(rect.bottom),
                };
                if hl.right > hl.left && hl.bottom > hl.top {
                    rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: hl, radiusX: 3.0, radiusY: 3.0 },
                        hi_bg_brush,
                    );
                }
            }
        }
    }

    rt.DrawTextLayout(
        D2D_POINT_2F { x: rect.left, y: rect.top },
        &layout,
        text_brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
    );
}

fn fit_aspect(stage: DipRect, sw: f32, sh: f32) -> D2D_RECT_F {
    let dw = (stage.right - stage.left - 16.0).max(1.0);
    let dh = (stage.bottom - stage.top - 16.0).max(1.0);
    let scale = (dw / sw.max(1.0)).min(dh / sh.max(1.0)).min(1.0);
    let fw = sw * scale;
    let fh = sh * scale;
    let lx = stage.left + ((stage.right - stage.left) - fw) * 0.5;
    let ly = stage.top + ((stage.bottom - stage.top) - fh) * 0.5;
    D2D_RECT_F { left: lx, top: ly, right: lx + fw, bottom: ly + fh }
}

fn one_line_preview(item: &ClipItem) -> String {
    const MAX_PREVIEW_CHARS: usize = 140;
    match item.kind {
        ClipKind::Image => {
            if let Some(ref im) = item.image {
                format!("Image {}×{}", im.width, im.height)
            } else {
                "Image".to_string()
            }
        }
        ClipKind::Files => {
            if let Some(first) = item.files.first() {
                let name = first.rsplit(['\\', '/']).next().unwrap_or(first);
                if item.files.len() > 1 {
                    format!("{name} +{}", item.files.len() - 1)
                } else {
                    name.chars().take(MAX_PREVIEW_CHARS).collect()
                }
            } else {
                "Files".to_string()
            }
        }
        ClipKind::Secret => "••••••••".to_string(),
        _ => {
            // Strictly cap input scan so multi-100KB clipboard items never stall DirectWrite layout
            let mut out = String::with_capacity(MAX_PREVIEW_CHARS);
            let mut prev_ws = false;
            let mut count = 0usize;
            for ch in item.text.trim_start().chars().take(1024) {
                if count >= MAX_PREVIEW_CHARS {
                    out.push('…');
                    break;
                }
                if ch.is_whitespace() {
                    if !prev_ws {
                        out.push(' ');
                        count += 1;
                        prev_ws = true;
                    }
                } else {
                    out.push(ch);
                    count += 1;
                    prev_ws = false;
                }
            }
            out
        }
    }
}

fn format_age(secs: u64) -> String {
    if secs < 60 { "now".to_string() }
    else if secs < 3600 { format!("{}m", secs / 60) }
    else if secs < 86400 { format!("{}h", secs / 3600) }
    else { format!("{}d", secs / 86400) }
}

fn format_local_clock(unix_secs: u64, now_secs: u64) -> String {
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToLocalFileTime(src: *const FileTime, dst: *mut FileTime) -> i32;
        fn FileTimeToSystemTime(src: *const FileTime, dst: *mut SystemTimeWin) -> i32;
    }
    fn to_local_st(secs: u64) -> Option<SystemTimeWin> {
        let ticks = secs.checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
        let utc = FileTime { low: ticks as u32, high: (ticks >> 32) as u32 };
        let mut local = FileTime::default();
        let mut st = SystemTimeWin::default();
        unsafe {
            if FileTimeToLocalFileTime(&utc, &mut local) == 0 { return None; }
            if FileTimeToSystemTime(&local, &mut st) == 0 { return None; }
        }
        Some(st)
    }
    let Some(st) = to_local_st(unix_secs) else { return String::new(); };
    if let Some(now_st) = to_local_st(now_secs) {
        if st.year == now_st.year && st.month == now_st.month && st.day == now_st.day {
            return format!("{:02}:{:02}", st.hour, st.minute);
        }
    }
    format!("{}/{} {:02}:{:02}", st.month, st.day, st.hour, st.minute)
}

fn create_text_format(
    dwrite: &IDWriteFactory,
    family: windows::core::PCWSTR,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    ellipsis: bool,
    wrap: bool,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let fmt = dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-US"),
        )?;
        fmt.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
        if !wrap {
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        if ellipsis {
            if let Ok(sign) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
        }
        Ok(fmt)
    }
}

unsafe fn draw_text(
    rt: &ID2D1RenderTarget,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() { return; }
    rt.DrawText(&wide, fmt, &rect, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
}

pub fn apply_win11_backdrop(hwnd: HWND, palette: ThemePalette) {
    unsafe {
        let margins = if palette.transparency && !palette.high_contrast {
            MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 }
        } else {
            MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 0 }
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let dark_val: i32 = if palette.dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );

        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );

        let backdrop = if palette.transparency && !palette.high_contrast {
            DWMSBT_TRANSIENTWINDOW.0
        } else {
            DWMSBT_NONE.0
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}
