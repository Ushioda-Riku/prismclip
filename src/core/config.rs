use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::search::TimeScope;

pub const MAX_ITEMS_PRESETS: &[usize] = &[200, 500, 1_000, 5_000, 50_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotkeyPreset {
    AltV,
    CtrlShiftV,
    CtrlAltV,
    AltShiftV,
}

impl Default for HotkeyPreset {
    fn default() -> Self {
        Self::AltV
    }
}

impl HotkeyPreset {
    pub const ALL: &'static [HotkeyPreset] = &[
        HotkeyPreset::AltV,
        HotkeyPreset::CtrlShiftV,
        HotkeyPreset::CtrlAltV,
        HotkeyPreset::AltShiftV,
    ];

    pub fn label(self) -> &'static str {
        match self {
            HotkeyPreset::AltV => "Alt + V",
            HotkeyPreset::CtrlShiftV => "Ctrl + Shift + V",
            HotkeyPreset::CtrlAltV => "Ctrl + Alt + V",
            HotkeyPreset::AltShiftV => "Alt + Shift + V",
        }
    }

    /// Returns `(win32_mod_bits, vk)` where mod bits match MOD_ALT(0x1), MOD_CONTROL(0x2), MOD_SHIFT(0x4).
    pub fn win32_mods_vk(self) -> (u32, u32) {
        match self {
            HotkeyPreset::AltV => (0x0001, b'V' as u32),
            HotkeyPreset::CtrlShiftV => (0x0002 | 0x0004, b'V' as u32),
            HotkeyPreset::CtrlAltV => (0x0002 | 0x0001, b'V' as u32),
            HotkeyPreset::AltShiftV => (0x0001 | 0x0004, b'V' as u32),
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&p| p == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub hotkey: HotkeyPreset,
    pub default_scope: TimeScope,
    pub max_items: usize,
    pub excluded_apps: Vec<String>,
    pub onboarding_seen: bool,
    pub protect_from_capture: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hotkey: HotkeyPreset::AltV,
            default_scope: TimeScope::Today,
            max_items: 1_000,
            excluded_apps: default_excluded_apps(),
            onboarding_seen: false,
            protect_from_capture: true,
        }
    }
}

pub fn default_excluded_apps() -> Vec<String> {
    vec![
        "KeePass.exe".to_string(),
        "KeePassXC.exe".to_string(),
        "1Password.exe".to_string(),
        "Bitwarden.exe".to_string(),
    ]
}

impl AppConfig {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("config.json");
        let Ok(bytes) = fs::read(&path) else {
            return Self::default();
        };
        let mut cfg: Self = serde_json::from_slice(&bytes).unwrap_or_default();
        cfg.max_items = cfg.max_items.clamp(50, 50_000);
        cfg
    }

    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join("config.json");
        let tmp = data_dir.join("config.json.tmp");
        let data = serde_json::to_vec_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn is_app_excluded(&self, app_name: &str) -> bool {
        let target = normalize_app_key(app_name);
        if target.is_empty() {
            return false;
        }
        self.excluded_apps
            .iter()
            .any(|ex| normalize_app_key(ex) == target)
    }

    pub fn add_excluded_app(&mut self, app_name: &str) -> bool {
        let clean = app_name.trim();
        if clean.is_empty() || self.is_app_excluded(clean) {
            return false;
        }
        self.excluded_apps.push(clean.to_string());
        true
    }

    pub fn remove_excluded_app(&mut self, idx: usize) -> Option<String> {
        if idx < self.excluded_apps.len() {
            Some(self.excluded_apps.remove(idx))
        } else {
            None
        }
    }

    pub fn cycle_hotkey(&mut self) -> HotkeyPreset {
        self.hotkey = self.hotkey.next();
        self.hotkey
    }

    pub fn cycle_max_items(&mut self) -> usize {
        let idx = MAX_ITEMS_PRESETS
            .iter()
            .position(|&v| v == self.max_items)
            .map(|i| (i + 1) % MAX_ITEMS_PRESETS.len())
            .unwrap_or(2);
        self.max_items = MAX_ITEMS_PRESETS[idx];
        self.max_items
    }
}

fn normalize_app_key(name: &str) -> String {
    let trimmed = name.trim().to_ascii_lowercase();
    trimmed.strip_suffix(".exe").unwrap_or(&trimmed).to_string()
}
