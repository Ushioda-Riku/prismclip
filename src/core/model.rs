use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipKind {
    Text,
    Url,
    Json,
    Code,
    Color,
    Path,
    Table,
    Math,
    Timestamp,
    Secret,
    Image,
    Files,
}

impl ClipKind {
    pub fn label(self) -> &'static str {
        match self {
            ClipKind::Text => "TEXT",
            ClipKind::Url => "URL",
            ClipKind::Json => "JSON",
            ClipKind::Code => "CODE",
            ClipKind::Color => "COLOR",
            ClipKind::Path => "PATH",
            ClipKind::Table => "TABLE",
            ClipKind::Math => "MATH",
            ClipKind::Timestamp => "TIME",
            ClipKind::Secret => "SECRET",
            ClipKind::Image => "IMG",
            ClipKind::Files => "FILES",
        }
    }

    pub fn filter_tag(self) -> &'static str {
        match self {
            ClipKind::Text => "text",
            ClipKind::Url => "url",
            ClipKind::Json => "json",
            ClipKind::Code => "code",
            ClipKind::Color => "color",
            ClipKind::Path => "path",
            ClipKind::Table => "table",
            ClipKind::Math => "math",
            ClipKind::Timestamp => "time",
            ClipKind::Secret => "secret",
            ClipKind::Image => "img",
            ClipKind::Files => "files",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceContext {
    pub app_name: String,
    pub window_title: String,
    #[serde(default)]
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub dhash: u64,
    pub blob_hash: [u8; 32],
    pub byte_len: u32,
    pub ocr_text: Option<String>,
    pub qr_text: Option<String>,
    /// QOI-compressed thumbnail (~2-5 KB) for <35us Direct2D GPU bitmap upload.
    #[serde(default)]
    pub thumb_qoi: Option<Vec<u8>>,
    #[serde(default)]
    pub thumb_w: u16,
    #[serde(default)]
    pub thumb_h: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipItem {
    pub id: u64,
    pub hash: [u8; 32],
    pub kind: ClipKind,
    pub text: String,
    pub color_rgba: Option<u32>,
    pub image: Option<ImageMeta>,
    pub files: Vec<String>,
    pub source: SourceContext,
    pub created_at: u64,
    pub last_used_at: u64,
    pub use_count: u32,
    pub frecency: f32,
    pub pinned: bool,
    pub expires_at: Option<u64>,
}

impl ClipItem {
    pub fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub fn preview_line(&self, max_chars: usize) -> String {
        let src = if self.kind == ClipKind::Image {
            if let Some(ref img) = self.image {
                if let Some(ref qr) = img.qr_text {
                    return format!("[QR] {}", truncate_single_line(qr, max_chars));
                }
                if let Some(ref ocr) = img.ocr_text {
                    if !ocr.trim().is_empty() {
                        return format!(
                            "[{}x{} OCR] {}",
                            img.width,
                            img.height,
                            truncate_single_line(ocr, max_chars)
                        );
                    }
                }
                return format!("Image {}x{} ({} KB)", img.width, img.height, img.byte_len / 1024);
            }
            self.text.as_str()
        } else if self.kind == ClipKind::Files && !self.files.is_empty() {
            if self.files.len() == 1 {
                self.files[0].as_str()
            } else {
                return format!("{} files: {}", self.files.len(), truncate_single_line(&self.files[0], max_chars));
            }
        } else {
            self.text.as_str()
        };

        if self.kind == ClipKind::Secret {
            return mask_secret_preview(src);
        }

        truncate_single_line(src, max_chars)
    }

    pub fn searchable_text(&self) -> String {
        let mut out = String::with_capacity(self.text.len() + 96);
        if self.kind != ClipKind::Secret {
            out.push_str(&self.text);
        } else {
            out.push_str("secret token credential");
        }
        if let Some(ref img) = self.image {
            if let Some(ref ocr) = img.ocr_text {
                out.push(' ');
                out.push_str(ocr);
            }
            if let Some(ref qr) = img.qr_text {
                out.push(' ');
                out.push_str(qr);
            }
        }
        if !self.source.app_name.is_empty() {
            out.push(' ');
            out.push_str(&self.source.app_name);
        }
        if !self.source.window_title.is_empty() {
            out.push(' ');
            out.push_str(&self.source.window_title);
        }
        if let Some(ref url) = self.source.source_url {
            out.push(' ');
            out.push_str(url);
        }
        out
    }

    pub fn touch_frecency(&mut self, now: u64, weight: f32) {
        const HALF_LIFE_SECS: f64 = 7.0 * 86400.0;
        let lambda = std::f64::consts::LN_2 / HALF_LIFE_SECS;
        let dt = now.saturating_sub(self.last_used_at) as f64;
        let decayed = (self.frecency as f64) * (-lambda * dt).exp();
        self.frecency = (decayed as f32) + weight;
        self.last_used_at = now;
        self.use_count = self.use_count.saturating_add(1);
    }

    pub fn current_frecency(&self, now: u64) -> f32 {
        const HALF_LIFE_SECS: f64 = 7.0 * 86400.0;
        let lambda = std::f64::consts::LN_2 / HALF_LIFE_SECS;
        let dt = now.saturating_sub(self.last_used_at) as f64;
        ((self.frecency as f64) * (-lambda * dt).exp()) as f32
    }

    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at.map(|exp| now >= exp).unwrap_or(false)
    }
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(s.len()));
    let mut prev_ws = false;
    let mut count = 0;
    for ch in s.trim().chars() {
        if count >= max_chars {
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

fn mask_secret_preview(s: &str) -> String {
    let trimmed = s.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••••••{tail} [auto-expires]")
}
