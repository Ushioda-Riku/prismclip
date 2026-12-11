use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
    VK_CONTROL, VK_INSERT, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    SetForegroundWindow, ShowWindow, SW_HIDE,
};

/// Cleanly hands foreground focus back to `target_hwnd`, clears stuck hotkey modifiers,
/// and sends a terminal-aware atomic paste chord (Shift+Insert for terminals, Ctrl+V otherwise).
pub fn restore_focus_and_paste(popup_hwnd: HWND, target_hwnd: HWND) {
    unsafe {
        if !target_hwnd.0.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(target_hwnd, Some(&mut pid));
            if pid != 0 {
                let _ = AllowSetForegroundWindow(pid);
            }
            let _ = SetForegroundWindow(target_hwnd);
        }
        let _ = ShowWindow(popup_hwnd, SW_HIDE);

        // Wait up to 120ms for target window to regain foreground (resolves in ~10-25ms)
        let deadline = Instant::now() + Duration::from_millis(120);
        while !target_hwnd.0.is_null() && Instant::now() < deadline {
            if GetForegroundWindow() == target_hwnd {
                break;
            }
            thread::sleep(Duration::from_millis(6));
        }

        // Wait briefly for user to release trigger modifier keys (Alt/Win/Shift)
        wait_modifiers_released(Duration::from_millis(140));

        // Release any still-held Alt/Win/Shift synthetically so they don't corrupt Ctrl+V
        release_held_modifiers();

        // Route terminal windows to Shift+Insert (avoids Vim/tmux Ctrl+V conflicts)
        let use_shift_insert = is_terminal_window(target_hwnd);
        if use_shift_insert {
            send_chord(VK_SHIFT, VK_INSERT, true);
        } else {
            send_chord(VK_CONTROL, VK_V, false);
        }
    }
}

fn is_terminal_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len <= 0 {
            return false;
        }
        let class = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(
            class.as_str(),
            "CASCADIA_HOSTING_WINDOW_CLASS" | "ConsoleWindowClass" | "mintty"
        )
    }
}

unsafe fn wait_modifiers_released(timeout: Duration) {
    let start = Instant::now();
    let mods = [VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN, VK_LSHIFT, VK_RSHIFT];
    while start.elapsed() < timeout {
        let any_down = mods.iter().any(|&vk| (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0);
        if !any_down {
            return;
        }
        thread::sleep(Duration::from_millis(8));
    }
}

unsafe fn release_held_modifiers() {
    let mods = [
        VK_LMENU, VK_RMENU, VK_MENU, VK_LWIN, VK_RWIN, VK_LSHIFT, VK_RSHIFT, VK_LCONTROL,
        VK_RCONTROL,
    ];
    let mut inputs = Vec::new();
    for vk in mods {
        if (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 {
            inputs.push(make_key_input(vk, KEYEVENTF_KEYUP, false));
        }
    }
    if !inputs.is_empty() {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        thread::sleep(Duration::from_millis(5));
    }
}

unsafe fn send_chord(modifier: VIRTUAL_KEY, key: VIRTUAL_KEY, key_extended: bool) {
    let inputs = [
        make_key_input(modifier, KEYBD_EVENT_FLAGS(0), false),
        make_key_input(key, KEYBD_EVENT_FLAGS(0), key_extended),
        make_key_input(key, KEYEVENTF_KEYUP, key_extended),
        make_key_input(modifier, KEYEVENTF_KEYUP, false),
    ];
    let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
}

unsafe fn make_key_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS, extended: bool) -> INPUT {
    let scan = MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16;
    let f = if extended {
        flags | KEYEVENTF_EXTENDEDKEY
    } else {
        flags
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: f,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}
