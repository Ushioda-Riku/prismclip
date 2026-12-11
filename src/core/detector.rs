use crate::core::model::ClipKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectionResult {
    pub kind: ClipKind,
    pub color_rgba: Option<u32>,
}

/// Deterministic, zero-allocation-heavy content classifier for clipboard text.
pub fn classify_text(raw: &str) -> DetectionResult {
    let s = raw.trim();
    if s.is_empty() {
        return DetectionResult {
            kind: ClipKind::Text,
            color_rgba: None,
        };
    }

    // 1. Secret / credential patterns (highest priority for safety & auto-expiry)
    if is_likely_secret(s) {
        return DetectionResult {
            kind: ClipKind::Secret,
            color_rgba: None,
        };
    }

    // 2. Color literal (#RGB, #RRGGBB, #RRGGBBAA, rgb(...), rgba(...))
    if let Some(rgba) = parse_color_rgba(s) {
        return DetectionResult {
            kind: ClipKind::Color,
            color_rgba: Some(rgba),
        };
    }

    // 3. Single-line URL
    if !s.contains('\n')
        && !s.contains(' ')
        && (s.starts_with("https://") || s.starts_with("http://") || s.starts_with("ftp://"))
        && s.len() >= 10
    {
        return DetectionResult {
            kind: ClipKind::Url,
            color_rgba: None,
        };
    }

    // 4. Valid JSON object or array
    if ((s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']')))
        && s.len() <= 512 * 1024
        && serde_json::from_str::<serde_json::Value>(s).is_ok()
    {
        return DetectionResult {
            kind: ClipKind::Json,
            color_rgba: None,
        };
    }

    // 5. Unix timestamp (10-digit seconds or 13-digit milliseconds in plausible 2001..2100 range)
    if is_unix_timestamp(s) {
        return DetectionResult {
            kind: ClipKind::Timestamp,
            color_rgba: None,
        };
    }

    // 6. Windows / WSL / POSIX file path
    if is_file_path(s) {
        return DetectionResult {
            kind: ClipKind::Path,
            color_rgba: None,
        };
    }

    // 7. Pure math expression (e.g. "1920 * 1080 / 4" or "(12.5 + 3.5) * 2")
    if is_math_expression(s) {
        return DetectionResult {
            kind: ClipKind::Math,
            color_rgba: None,
        };
    }

    // 8. Tabular data (TSV or CSV with >= 2 rows and consistent delimiter count)
    if is_tabular(s) {
        return DetectionResult {
            kind: ClipKind::Table,
            color_rgba: None,
        };
    }

    // 9. Code heuristic
    if is_likely_code(s) {
        return DetectionResult {
            kind: ClipKind::Code,
            color_rgba: None,
        };
    }

    DetectionResult {
        kind: ClipKind::Text,
        color_rgba: None,
    }
}

pub fn is_likely_secret(s: &str) -> bool {
    if s.contains('\n') {
        return s.contains("-----BEGIN ") && s.contains("PRIVATE KEY-----");
    }
    if s.len() < 8 || s.len() > 2048 {
        return false;
    }
    // Authorization headers & SSH keys (may contain a single space)
    if (s.starts_with("Bearer ") || s.starts_with("Basic ")) && s.len() >= 20 {
        return true;
    }
    if (s.starts_with("ssh-rsa ") || s.starts_with("ssh-ed25519 ")) && s.len() >= 48 {
        return true;
    }
    if s.contains(' ') {
        return false;
    }

    // Connection strings containing embedded credentials (scheme://user:pass@host)
    if let Some(scheme_end) = s.find("://") {
        let after = &s[scheme_end + 3..];
        if let Some(at_pos) = after.find('@') {
            let auth = &after[..at_pos];
            if auth.contains(':') && !auth.starts_with(':') && !auth.ends_with(':') {
                return true;
            }
        }
        return false;
    }

    let prefixes = [
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "AIzaSy",
        "AKIA",
        "ASIA",
        "xoxb-",
        "xoxp-",
        "xapp-",
        "npm_",
        "pypi-",
        "hf_",
        "eyJhbGciOi", // JWT header
    ];
    if s.len() >= 16 && prefixes.iter().any(|p| s.starts_with(p)) {
        return true;
    }

    // High-entropy password heuristic:
    // Catches random/strong passwords (8..=64 ASCII chars, no spaces, not a path/color/domain)
    // so accidental password copies stay RAM-only and auto-expire.
    if s.len() <= 64
        && s.is_ascii()
        && !s.starts_with('#')
        && !s.starts_with('/')
        && !s.starts_with('\\')
        && !(s.len() >= 3 && s.as_bytes()[1] == b':' && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/'))
        && !s.contains("::")
    {
        let mut has_lower = false;
        let mut has_upper = false;
        let mut has_digit = false;
        let mut has_symbol = false;
        for b in s.bytes() {
            if !b.is_ascii_graphic() {
                return false;
            }
            if b.is_ascii_lowercase() {
                has_lower = true;
            } else if b.is_ascii_uppercase() {
                has_upper = true;
            } else if b.is_ascii_digit() {
                has_digit = true;
            } else if b != b'_' {
                // Exclude '_' alone so snake_case identifiers aren't false-positived
                has_symbol = true;
            }
        }
        let classes = (has_lower as u8) + (has_upper as u8) + (has_digit as u8) + (has_symbol as u8);
        let entropy = shannon_entropy_ascii(s.as_bytes());
        if classes == 4 && s.len() >= 8 && entropy >= 2.8 {
            return true;
        }
        if classes >= 3 && has_symbol && s.len() >= 10 && entropy >= 3.2 {
            return true;
        }
        if classes >= 3 && s.len() >= 14 && !s.contains('_') && entropy >= 3.7 {
            return true;
        }
    }

    false
}

fn shannon_entropy_ascii(bytes: &[u8]) -> f32 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 128];
    for &b in bytes {
        if (b as usize) < 128 {
            counts[b as usize] += 1;
        }
    }
    let len = bytes.len() as f32;
    let mut ent = 0.0f32;
    for &c in &counts {
        if c > 0 {
            let p = c as f32 / len;
            ent -= p * p.log2();
        }
    }
    ent
}

pub fn parse_color_rgba(s: &str) -> Option<u32> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                return Some(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xFF);
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                return Some(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xFF);
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                return Some(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32));
            }
            _ => return None,
        }
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .and_then(|v| v.strip_suffix(')'))
        .or_else(|| lower.strip_prefix("rgba(").and_then(|v| v.strip_suffix(')')))
    {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 3 || parts.len() == 4 {
            let r: u8 = parts[0].parse().ok()?;
            let g: u8 = parts[1].parse().ok()?;
            let b: u8 = parts[2].parse().ok()?;
            let a: u8 = if parts.len() == 4 {
                let af: f32 = parts[3].parse().ok()?;
                if af <= 1.0 {
                    (af.clamp(0.0, 1.0) * 255.0).round() as u8
                } else {
                    af.clamp(0.0, 255.0).round() as u8
                }
            } else {
                255
            };
            return Some(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32));
        }
    }
    None
}

fn is_unix_timestamp(s: &str) -> bool {
    if !(s.len() == 10 || s.len() == 13) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if let Ok(val) = s.parse::<i64>() {
        if s.len() == 10 {
            (1_000_000_000..=4_102_444_800).contains(&val)
        } else {
            (1_000_000_000_000..=4_102_444_800_000).contains(&val)
        }
    } else {
        false
    }
}

fn is_file_path(s: &str) -> bool {
    if s.contains('\n') || s.len() < 3 || s.len() > 512 {
        return false;
    }
    let unquoted = s.trim_matches('"');
    let bytes = unquoted.as_bytes();
    // Windows drive path: C:\... or C:/...
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // UNC path: \\server\share
    if unquoted.starts_with("\\\\") && unquoted.len() > 4 {
        return true;
    }
    // WSL / POSIX path: /mnt/c/... or /home/... or /usr/...
    if unquoted.starts_with("/mnt/")
        || unquoted.starts_with("/home/")
        || unquoted.starts_with("/Users/")
        || unquoted.starts_with("/usr/")
        || unquoted.starts_with("/etc/")
        || unquoted.starts_with("/var/")
    {
        return true;
    }
    false
}

fn is_math_expression(s: &str) -> bool {
    if s.contains('\n') || s.len() < 3 || s.len() > 128 {
        return false;
    }
    let mut has_digit = false;
    let mut has_op = false;
    for ch in s.chars() {
        match ch {
            '0'..='9' => has_digit = true,
            '+' | '-' | '*' | '/' | '^' | '%' => has_op = true,
            '.' | '(' | ')' | ' ' | '\t' => {}
            _ => return false,
        }
    }
    has_digit && has_op
}

fn is_tabular(s: &str) -> bool {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).take(6).collect();
    if lines.len() < 2 {
        return false;
    }
    for delim in ['\t', ','] {
        let first = lines[0].matches(delim).count();
        if first >= 1 && lines.iter().all(|l| l.matches(delim).count() == first) {
            return true;
        }
    }
    false
}

fn is_likely_code(s: &str) -> bool {
    let signals = [
        "fn ", "pub fn ", "let mut ", "impl ", "struct ", "enum ",
        "function ", "const ", "import ", "export ", "return ",
        "def ", "class ", "async ", "#include", "SELECT ", "FROM ",
        " => ", " -> ", "::", "&&", "||", "==", "!=",
    ];
    let hits = signals.iter().filter(|sig| s.contains(*sig)).count();
    hits >= 2 || (s.contains('\n') && hits >= 1 && (s.contains('{') || s.contains(';')))
}
