use windows::core::{w, HSTRING, PCWSTR};
use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, RegisterWindowMessageW,
    SetForegroundWindow, TrackPopupMenu, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WM_APP,
};

pub const WM_TRAY_ICON: u32 = WM_APP + 101;
pub const CMD_OPEN_POPUP: usize = 1001;
pub const CMD_OPEN_SETTINGS: usize = 1002;
pub const CMD_OPEN_GUIDE: usize = 1003;
pub const CMD_TOGGLE_AUTOSTART: usize = 1009;
pub const CMD_EXIT: usize = 1099;

const MSIX_STARTUP_TASK_ID: &str = "PrismClipStartupTask";

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentPackageFullName(package_full_name_length: *mut u32, package_full_name: *mut u16) -> i32;
}

/// Returns true when running inside an MSIX package (Microsoft Store / sideload).
pub fn is_packaged_msix() -> bool {
    let mut len = 0u32;
    let err = unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) };
    // ERROR_INSUFFICIENT_BUFFER (122) means a package full name exists; APPMODEL_ERROR_NO_PACKAGE (15700) means unpackaged.
    err == 122
}

pub fn register_taskbar_created_msg() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

fn load_app_icon() -> windows::Win32::UI::WindowsAndMessaging::HICON {
    unsafe {
        if let Ok(hmod) = GetModuleHandleW(None) {
            if let Ok(ic) = LoadIconW(hmod, PCWSTR(1usize as *const u16)) {
                if !ic.0.is_null() {
                    return ic;
                }
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

pub fn add_tray_icon(hwnd: HWND, hotkey_label: &str) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: load_app_icon(),
            ..Default::default()
        };
        let tip = format!("PrismClip · {hotkey_label}");
        for (i, u) in tip.encode_utf16().take(127).enumerate() {
            nid.szTip[i] = u;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn update_tray_tip(hwnd: HWND, hotkey_label: &str) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        let tip = format!("PrismClip · {hotkey_label}");
        for (i, u) in tip.encode_utf16().take(127).enumerate() {
            nid.szTip[i] = u;
        }
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn is_msix_startup_enabled() -> Option<bool> {
    let op = StartupTask::GetAsync(&HSTRING::from(MSIX_STARTUP_TASK_ID)).ok()?;
    let task = op.get().ok()?;
    let state = task.State().ok()?;
    Some(state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy)
}

fn toggle_msix_startup() -> Option<bool> {
    let op = StartupTask::GetAsync(&HSTRING::from(MSIX_STARTUP_TASK_ID)).ok()?;
    let task = op.get().ok()?;
    let state = task.State().ok()?;
    if state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy {
        let _ = task.Disable();
        Some(false)
    } else {
        let req = task.RequestEnableAsync().ok()?;
        let new_state = req.get().ok()?;
        Some(new_state == StartupTaskState::Enabled || new_state == StartupTaskState::EnabledByPolicy)
    }
}

pub fn is_autostart_enabled() -> bool {
    if is_packaged_msix() {
        if let Some(enabled) = is_msix_startup_enabled() {
            return enabled;
        }
    }
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut size = 0u32;
        let ok = RegQueryValueExW(hkey, w!("PrismClip"), None, None, None, Some(&mut size)).is_ok();
        let _ = RegCloseKey(hkey);
        ok && size > 2
    }
}

pub fn toggle_autostart() -> bool {
    if is_packaged_msix() {
        if let Some(enabled) = toggle_msix_startup() {
            return enabled;
        }
    }
    let currently = is_autostart_enabled();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return currently;
        }
        if currently {
            let _ = RegDeleteValueW(hkey, w!("PrismClip"));
            let _ = RegCloseKey(hkey);
            false
        } else {
            if let Ok(exe) = std::env::current_exe() {
                let mut val: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().collect();
                val.push(0);
                let bytes = std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2);
                let _ = RegSetValueExW(hkey, w!("PrismClip"), 0, REG_SZ, Some(bytes));
            }
            let _ = RegCloseKey(hkey);
            true
        }
    }
}

pub fn show_tray_menu(hwnd: HWND, hotkey_label: &str) -> usize {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return 0;
        };
        let open_w: Vec<u16> = format!("Open PrismClip\t{hotkey_label}\0").encode_utf16().collect();
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_POPUP, PCWSTR(open_w.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_SETTINGS, w!("Settings"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_GUIDE, w!("Quick Guide"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            hmenu,
            MF_STRING
                | if is_autostart_enabled() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_TOGGLE_AUTOSTART,
            w!("Launch at sign-in"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT, w!("Exit"));

        let mut pt = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(hmenu);
        cmd.0 as usize
    }
}
