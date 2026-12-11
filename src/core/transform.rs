use crate::core::detector::parse_color_rgba;
use crate::core::model::{ClipItem, ClipKind};

#[derive(Debug, Clone)]
pub struct TransformAction {
    pub id: &'static str,
    pub label: &'static str,
    pub shortcut: char,
    pub preview: String,
    pub output: String,
}

#[derive(Debug, Clone)]
pub struct InlineResult {
    pub badge: &'static str,
    pub title: String,
    pub subtitle: String,
    pub paste_value: String,
    pub color_rgba: Option<u32>,
}

/// Evaluates live instant search-bar queries:
/// - `= <expr>` (supports fullwidth Japanese digits/operators & 万/億 suffixes!)
/// - `now` (current Unix epoch & JST ISO-8601)
/// - `#RRGGBB` / `rgb(...)` (live color swatch + RGB/HSL/OKLCH)
/// - 10/13-digit Unix timestamp -> JST & UTC
/// - Windows/WSL path -> instant converted path
pub fn eval_inline_query(query: &str, now_secs: u64) -> Option<InlineResult> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }

    if q.eq_ignore_ascii_case("now") {
        let jst = unix_to_iso8601(now_secs as i64, 9 * 3600, "+09:00");
        return Some(InlineResult {
            badge: "NOW",
            title: jst.clone(),
            subtitle: format!("Unix: {now_secs} · Press Enter to paste JST"),
            paste_value: jst,
            color_rgba: None,
        });
    }

    if let Some(expr_raw) = q.strip_prefix('=').or_else(|| q.strip_prefix('＝')) {
        let norm = normalize_math_input(expr_raw);
        if let Some(val) = eval_math_expr(&norm) {
            let formatted = format_number(val);
            return Some(InlineResult {
                badge: "CALC",
                title: format!("= {formatted}"),
                subtitle: format!("From: {} · Enter to paste result", expr_raw.trim()),
                paste_value: formatted,
                color_rgba: None,
            });
        }
    }

    if let Some(rgba) = parse_color_rgba(q) {
        let r = ((rgba >> 24) & 0xFF) as u8;
        let g = ((rgba >> 16) & 0xFF) as u8;
        let b = ((rgba >> 8) & 0xFF) as u8;
        let hex = format!("#{r:02X}{g:02X}{b:02X}");
        let oklch = rgb_to_oklch_string(r, g, b);
        let hsl = rgb_to_hsl_string(r, g, b);
        return Some(InlineResult {
            badge: "COLOR",
            title: format!("{hex}  |  {oklch}"),
            subtitle: format!("rgb({r}, {g}, {b}) · {hsl} · Enter to paste OKLCH"),
            paste_value: oklch,
            color_rgba: Some(rgba),
        });
    }

    if (q.len() == 10 || q.len() == 13) && q.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(v) = q.parse::<i64>() {
            let secs = if q.len() == 13 { v / 1000 } else { v };
            if (1_000_000_000..=4_102_444_800).contains(&secs) {
                let jst = unix_to_iso8601(secs, 9 * 3600, "+09:00");
                let utc = unix_to_iso8601(secs, 0, "Z");
                return Some(InlineResult {
                    badge: "TIME",
                    title: jst.clone(),
                    subtitle: format!("UTC: {utc} · Enter to paste JST"),
                    paste_value: jst,
                    color_rgba: None,
                });
            }
        }
    }

    if let Some(wsl) = win_to_wsl_path(q.trim_matches('"')) {
        return Some(InlineResult {
            badge: "WSL",
            title: wsl.clone(),
            subtitle: "Windows -> WSL path · Enter to paste".to_string(),
            paste_value: wsl,
            color_rgba: None,
        });
    }
    if let Some(win) = wsl_to_win_path(q.trim_matches('"')) {
        return Some(InlineResult {
            badge: "WIN",
            title: win.clone(),
            subtitle: "WSL -> Windows path · Enter to paste".to_string(),
            paste_value: win,
            color_rgba: None,
        });
    }

    None
}

/// Normalizes fullwidth Japanese digits/operators and 万/億 suffixes for math evaluation.
pub fn normalize_math_input(raw: &str) -> String {
    let mut s = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\u{FF10}'..='\u{FF19}' => s.push(char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)),
            '＋' => s.push('+'),
            '－' | 'ー' | '−' => s.push('-'),
            '＊' | '×' => s.push('*'),
            '／' | '÷' => s.push('/'),
            '（' => s.push('('),
            '）' => s.push(')'),
            '．' => s.push('.'),
            '％' => s.push('%'),
            '＾' => s.push('^'),
            ',' | '，' | '円' | '¥' => {}
            '万' => s.push_str("*10000"),
            '億' => s.push_str("*100000000"),
            _ => s.push(ch),
        }
    }
    s
}

/// Computes all applicable zero-latency deterministic transforms for a ClipItem.
pub fn available_transforms(item: &ClipItem) -> Vec<TransformAction> {
    let mut actions = Vec::new();
    let raw = item.text.as_str();
    let trimmed = raw.trim();

    if trimmed.is_empty() {
        return actions;
    }

    if raw != trimmed || raw.contains('\r') {
        let cleaned = trimmed.replace("\r\n", "\n");
        actions.push(make_action("trim", "Trim & Normalize LF", 't', cleaned));
    }

    if item.kind == ClipKind::Url
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        let cleaned = clean_tracking_url(trimmed);
        if cleaned != trimmed {
            actions.push(make_action("clean_url", "Strip Tracking Params", 'u', cleaned));
        }
        if let Some(decoded) = percent_decode(trimmed) {
            if decoded != trimmed {
                actions.push(make_action("url_decode", "URL Decode", 'd', decoded));
            }
        }
        actions.push(make_action(
            "md_link",
            "Markdown Link",
            'm',
            format!("[link]({trimmed})"),
        ));
    }

    if item.kind == ClipKind::Json {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                if pretty != trimmed {
                    actions.push(make_action("json_pretty", "JSON Pretty Print", 'p', pretty));
                }
            }
            if let Ok(mini) = serde_json::to_string(&val) {
                if mini != trimmed {
                    actions.push(make_action("json_minify", "JSON Minify", 'm', mini));
                }
            }
            if let Some(obj) = val.as_object() {
                let keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
                if !keys.is_empty() {
                    actions.push(make_action(
                        "json_keys",
                        "Extract Top-Level Keys",
                        'k',
                        keys.join("\n"),
                    ));
                }
            }
        }
    }

    if let Some(rgba) = item.color_rgba.or_else(|| parse_color_rgba(trimmed)) {
        let r = ((rgba >> 24) & 0xFF) as u8;
        let g = ((rgba >> 16) & 0xFF) as u8;
        let b = ((rgba >> 8) & 0xFF) as u8;
        let a = (rgba & 0xFF) as u8;
        let hex = if a == 255 {
            format!("#{r:02X}{g:02X}{b:02X}")
        } else {
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        };
        let rgb = if a == 255 {
            format!("rgb({r}, {g}, {b})")
        } else {
            format!("rgba({r}, {g}, {b}, {:.2})", a as f64 / 255.0)
        };
        let hsl = rgb_to_hsl_string(r, g, b);
        let oklch = rgb_to_oklch_string(r, g, b);
        if hex.to_ascii_lowercase() != trimmed.to_ascii_lowercase() {
            actions.push(make_action("color_hex", "Color -> HEX", 'h', hex));
        }
        actions.push(make_action("color_rgb", "Color -> RGB", 'r', rgb));
        actions.push(make_action("color_hsl", "Color -> HSL", 's', hsl));
        actions.push(make_action("color_oklch", "Color -> OKLCH", 'o', oklch));
    }

    if item.kind == ClipKind::Timestamp {
        if let Ok(val) = trimmed.parse::<i64>() {
            let secs = if trimmed.len() == 13 { val / 1000 } else { val };
            let iso_utc = unix_to_iso8601(secs, 0, "Z");
            let iso_jst = unix_to_iso8601(secs, 9 * 3600, "+09:00");
            actions.push(make_action("ts_jst", "Timestamp -> JST (+09:00)", 'j', iso_jst));
            actions.push(make_action("ts_utc", "Timestamp -> UTC (ISO)", 'u', iso_utc));
        }
    }

    if item.kind == ClipKind::Path {
        let unquoted = trimmed.trim_matches('"');
        if let Some(wsl) = win_to_wsl_path(unquoted) {
            actions.push(make_action("path_wsl", "Path -> WSL (/mnt/...)", 'w', wsl));
            actions.push(make_action(
                "path_fwd",
                "Path -> Forward Slashes",
                'f',
                unquoted.replace('\\', "/"),
            ));
        } else if let Some(win) = wsl_to_win_path(unquoted) {
            actions.push(make_action("path_win", "Path -> Windows (C:\\...)", 'w', win));
        }
    }

    if item.kind == ClipKind::Math {
        let norm = normalize_math_input(trimmed);
        if let Some(res) = eval_math_expr(&norm) {
            let formatted = format_number(res);
            actions.push(make_action("math_eval", "Evaluate Math (= Result)", 'e', formatted.clone()));
            actions.push(make_action(
                "math_eq",
                "Append Result (expr = val)",
                '=',
                format!("{trimmed} = {formatted}"),
            ));
        }
    }

    if item.kind == ClipKind::Table {
        if let Some(md) = tabular_to_markdown(trimmed) {
            actions.push(make_action("table_md", "Table -> Markdown", 'm', md));
        }
    }

    if trimmed.starts_with("eyJ") && trimmed.matches('.').count() == 2 && !trimmed.contains(' ') {
        if let Some(jwt_json) = decode_jwt_payload(trimmed) {
            actions.push(make_action("jwt_decode", "Decode JWT Payload (Unverified)", 'j', jwt_json));
        }
    }

    if trimmed.len() >= 12 && trimmed.len() <= 8192 && !trimmed.contains(' ') && !trimmed.contains('\n') {
        if let Some(decoded) = try_base64_decode_utf8(trimmed) {
            if decoded != trimmed && decoded.chars().all(|c| !c.is_control() || c == '\n' || c == '\t') {
                actions.push(make_action("b64_decode", "Base64 Decode", 'b', decoded));
            }
        }
    }

    // Regex-free entity extraction (URLs, Emails, IPv4s) when embedded in longer prose/logs
    if item.kind != ClipKind::Url && item.kind != ClipKind::Secret && trimmed.len() > 20 {
        let urls = extract_urls(trimmed);
        if !urls.is_empty() {
            actions.push(make_action("extract_urls", "Extract All URLs", 'x', urls.join("\n")));
        }
        let emails = extract_emails(trimmed);
        if !emails.is_empty() {
            actions.push(make_action("extract_emails", "Extract Emails", 'a', emails.join("\n")));
        }
    }

    if trimmed.contains('\n') {
        let lines: Vec<&str> = trimmed.lines().collect();
        if lines.len() >= 2 {
            let mut seen = std::collections::HashSet::new();
            let deduped: Vec<&str> = lines.iter().copied().filter(|l| seen.insert(*l)).collect();
            if deduped.len() < lines.len() {
                actions.push(make_action(
                    "dedup_lines",
                    "Deduplicate Lines",
                    'd',
                    deduped.join("\n"),
                ));
            }
            let joined = lines
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            actions.push(make_action("join_lines", "Join to Single Line", 'l', joined));
        }
    }

    if item.kind != ClipKind::Secret && trimmed.len() <= 4096 {
        let lower = trimmed.to_lowercase();
        let upper = trimmed.to_uppercase();
        if lower != trimmed {
            actions.push(make_action("lowercase", "lowercase", 'v', lower));
        }
        if upper != trimmed {
            actions.push(make_action("uppercase", "UPPERCASE", 'c', upper));
        }
        actions.push(make_action("b64_encode", "Base64 Encode", '6', base64_encode(trimmed.as_bytes())));
    }

    if item.kind == ClipKind::Secret {
        actions.push(make_action("redact", "Paste Redacted Mask", 'r', "[REDACTED_SECRET]".to_string()));
    }

    actions.truncate(9);
    actions
}

fn make_action(id: &'static str, label: &'static str, shortcut: char, output: String) -> TransformAction {
    let preview: String = output
        .chars()
        .take(56)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    TransformAction {
        id,
        label,
        shortcut,
        preview,
        output,
    }
}

pub fn extract_urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'));
        if (clean.starts_with("https://") || clean.starts_with("http://")) && clean.len() >= 10 {
            if !out.iter().any(|x| x == clean) {
                out.push(clean.to_string());
            }
        }
    }
    out
}

pub fn extract_emails(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | '"' | '\'' | ',' | ';' | ':' | '.'));
        if let Some((local, domain)) = clean.split_once('@') {
            if !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !clean.contains('/')
            {
                if !out.iter().any(|x| x == clean) {
                    out.push(clean.to_string());
                }
            }
        }
    }
    out
}

pub fn clean_tracking_url(url: &str) -> String {
    let Some((base, query_and_frag)) = url.split_once('?') else {
        return url.to_string();
    };
    let (query, frag) = match query_and_frag.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (query_and_frag, None),
    };
    let blocked_exact = [
        "fbclid", "gclid", "dclid", "msclkid", "yclid", "mc_cid", "mc_eid",
        "si", "igshid", "feature", "spm", "ref", "ref_src", "ref_url",
        "s", "t", "share_id", "mkt_tok", "_hsenc", "_hsmi", "vero_id",
    ];
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
            if key.is_empty() || key.starts_with("utm_") || key.starts_with("ga_") {
                return false;
            }
            !blocked_exact.contains(&key.as_str())
        })
        .collect();
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    out
}

pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                changed = true;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    if !changed {
        return None;
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn win_to_wsl_path(p: &str) -> Option<String> {
    let cleaned = p.strip_prefix(r"\\?\").unwrap_or(p);
    // \\wsl.localhost\<Distro>\home\... or \\wsl$\<Distro>\...
    if let Some(rest) = cleaned
        .strip_prefix(r"\\wsl.localhost\")
        .or_else(|| cleaned.strip_prefix(r"\\wsl$\"))
    {
        if let Some((_, linux_tail)) = rest.split_once('\\') {
            return Some(format!("/{}", linux_tail.replace('\\', "/")));
        }
    }
    let b = cleaned.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        let drive = (b[0] as char).to_ascii_lowercase();
        let rest = cleaned[2..].replace('\\', "/");
        Some(format!("/mnt/{drive}{rest}"))
    } else {
        None
    }
}

pub fn wsl_to_win_path(p: &str) -> Option<String> {
    let rest = p.strip_prefix("/mnt/")?;
    let mut chars = rest.chars();
    let drive = chars.next()?;
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let tail: String = chars.collect();
    if !tail.is_empty() && !tail.starts_with('/') {
        return None;
    }
    let win_tail = tail.replace('/', "\\");
    Some(format!(
        "{}:{}",
        drive.to_ascii_uppercase(),
        if win_tail.is_empty() { "\\" } else { &win_tail }
    ))
}

pub fn unix_to_iso8601(epoch_secs: i64, tz_offset_secs: i64, suffix: &str) -> String {
    let local = epoch_secs + tz_offset_secs;
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}{suffix}")
}

pub fn rgb_to_hsl_string(r: u8, g: u8, b: u8) -> String {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    let (h, s) = if d.abs() < 1e-9 {
        (0.0, 0.0)
    } else {
        let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        let mut h = if (max - rf).abs() < 1e-9 {
            (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
        } else if (max - gf).abs() < 1e-9 {
            (bf - rf) / d + 2.0
        } else {
            (rf - gf) / d + 4.0
        };
        h *= 60.0;
        (h, s)
    };
    format!("hsl({:.0}, {:.0}%, {:.0}%)", h.round(), (s * 100.0).round(), (l * 100.0).round())
}

pub fn rgb_to_oklch_string(r: u8, g: u8, b: u8) -> String {
    let lin = |u: u8| -> f64 {
        let v = u as f64 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let (lr, lg, lb) = (lin(r), lin(g), lin(b));
    let l = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb).cbrt();
    let m = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb).cbrt();
    let s = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb).cbrt();

    let big_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let b_ok = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;

    let c = (a * a + b_ok * b_ok).sqrt();
    let mut h = b_ok.atan2(a).to_degrees();
    if h < 0.0 {
        h += 360.0;
    }
    format!("oklch({:.2}% {:.4} {:.1})", big_l * 100.0, c, h)
}

/// RFC 4180-aware CSV/TSV to Markdown table converter (handles quoted commas, escaped quotes, UTF-8 BOM, pipes).
pub fn tabular_to_markdown(input: &str) -> Option<String> {
    let clean = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let lines: Vec<&str> = clean.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 2 {
        return None;
    }
    let delim = if lines[0].contains('\t') { '\t' } else { ',' };
    let rows: Vec<Vec<String>> = lines
        .iter()
        .map(|l| parse_delimited_row(l, delim))
        .collect();
    let cols = rows[0].len();
    if cols < 2 {
        return None;
    }
    let mut out = String::new();
    out.push_str("| ");
    out.push_str(&rows[0].join(" | "));
    out.push_str(" |\n| ");
    out.push_str(&vec!["---"; cols].join(" | "));
    out.push_str(" |\n");
    for row in &rows[1..] {
        let mut padded = row.clone();
        padded.resize(cols, String::new());
        out.push_str("| ");
        out.push_str(&padded[..cols].join(" | "));
        out.push_str(" |\n");
    }
    Some(out.trim_end().to_string())
}

fn parse_delimited_row(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == '"' && cur.trim().is_empty() {
            cur.clear();
            in_quotes = true;
        } else if ch == delim {
            fields.push(cur.trim().replace('|', "\\|"));
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur.trim().replace('|', "\\|"));
    fields
}

pub fn decode_jwt_payload(jwt: &str) -> Option<String> {
    let mut parts = jwt.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let bytes = base64_url_decode(payload)?;
    let raw_str = String::from_utf8(bytes).ok()?;
    let mut val: serde_json::Value = serde_json::from_str(&raw_str).ok()?;
    if let Some(obj) = val.as_object_mut() {
        if let Some(exp) = obj.get("exp").and_then(|v| v.as_i64()) {
            obj.insert(
                "_exp_jst".to_string(),
                serde_json::Value::String(unix_to_iso8601(exp, 9 * 3600, "+09:00")),
            );
        }
    }
    serde_json::to_string_pretty(&val).ok()
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_url_decode(s: &str) -> Option<Vec<u8>> {
    let mut std_b64 = s.replace('-', "+").replace('_', "/");
    while std_b64.len() % 4 != 0 {
        std_b64.push('=');
    }
    base64_decode(&std_b64)
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

pub fn try_base64_decode_utf8(s: &str) -> Option<String> {
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=' || b == b'-' || b == b'_') {
        return None;
    }
    let decoded = base64_url_decode(s)?;
    if decoded.is_empty() {
        return None;
    }
    String::from_utf8(decoded).ok()
}

pub fn eval_math_expr(expr: &str) -> Option<f64> {
    let mut parser = MathParser {
        bytes: expr.as_bytes(),
        pos: 0,
    };
    let val = parser.parse_expr()?;
    parser.skip_ws();
    if parser.pos == parser.bytes.len() && val.is_finite() {
        Some(val)
    } else {
        None
    }
}

struct MathParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut left = self.parse_term()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let right = self.parse_term()?;
                left = if op == b'+' { left + right } else { left - right };
            } else {
                break;
            }
        }
        Some(left)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut left = self.parse_power()?;
        while let Some(op) = self.peek() {
            if op == b'*' || op == b'/' || op == b'%' {
                self.pos += 1;
                let right = self.parse_power()?;
                left = match op {
                    b'*' => left * right,
                    b'/' => {
                        if right == 0.0 {
                            return None;
                        }
                        left / right
                    }
                    b'%' => {
                        if right == 0.0 {
                            return None;
                        }
                        left % right
                    }
                    _ => unreachable!(),
                };
            } else {
                break;
            }
        }
        Some(left)
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek()? {
            b'-' => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            b'+' => {
                self.pos += 1;
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let val = self.parse_expr()?;
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                Some(val)
            }
            b'0'..=b'9' | b'.' => {
                let start = self.pos;
                while self.pos < self.bytes.len()
                    && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'.')
                {
                    self.pos += 1;
                }
                std::str::from_utf8(&self.bytes[start..self.pos]).ok()?.parse::<f64>().ok()
            }
            _ => None,
        }
    }
}

pub fn format_number(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.8}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}
