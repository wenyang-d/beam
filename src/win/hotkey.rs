//! 全局热键：字符串解析 + 注册/注销。

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const HOTKEY_ID: i32 = 0xBEA1;

pub fn parse(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk: Option<u32> = None;
    for part in spec.split('+') {
        let p = part.trim().to_ascii_uppercase();
        if p.is_empty() {
            continue;
        }
        match p.as_str() {
            "ALT" => mods |= MOD_ALT,
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "WINDOWS" | "META" | "SUPER" => mods |= MOD_WIN,
            other => {
                vk = Some(parse_key(other)?);
            }
        }
    }
    let vk = vk?;
    if mods.0 == 0 {
        return None;
    }
    Some((mods, vk))
}

fn parse_key(k: &str) -> Option<u32> {
    // 单字母 / 单数字
    if k.len() == 1 {
        let c = k.chars().next().unwrap();
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase() as u32);
        }
    }
    let vk = match k {
        "SPACE" => VK_SPACE.0 as u32,
        "TAB" => VK_TAB.0 as u32,
        "ENTER" | "RETURN" => VK_RETURN.0 as u32,
        "ESC" | "ESCAPE" => VK_ESCAPE.0 as u32,
        "BACKSPACE" | "BACK" => VK_BACK.0 as u32,
        "INSERT" | "INS" => VK_INSERT.0 as u32,
        "DELETE" | "DEL" => VK_DELETE.0 as u32,
        "HOME" => VK_HOME.0 as u32,
        "END" => VK_END.0 as u32,
        "PAGEUP" | "PGUP" => VK_PRIOR.0 as u32,
        "PAGEDOWN" | "PGDN" => VK_NEXT.0 as u32,
        "UP" => VK_UP.0 as u32,
        "DOWN" => VK_DOWN.0 as u32,
        "LEFT" => VK_LEFT.0 as u32,
        "RIGHT" => VK_RIGHT.0 as u32,
        "PAUSE" => VK_PAUSE.0 as u32,
        "CAPSLOCK" => VK_CAPITAL.0 as u32,
        "PRINTSCREEN" => VK_SNAPSHOT.0 as u32,
        "`" | "BACKQUOTE" | "GRAVE" => VK_OEM_3.0 as u32,
        "-" | "MINUS" => VK_OEM_MINUS.0 as u32,
        "=" | "EQUAL" => VK_OEM_PLUS.0 as u32,
        "[" => VK_OEM_4.0 as u32,
        "]" => VK_OEM_6.0 as u32,
        ";" => VK_OEM_1.0 as u32,
        "'" => VK_OEM_7.0 as u32,
        "," => VK_OEM_COMMA.0 as u32,
        "." => VK_OEM_PERIOD.0 as u32,
        "/" => VK_OEM_2.0 as u32,
        "\\" => VK_OEM_5.0 as u32,
        _ => {
            if let Some(rest) = k.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u32>() {
                    if (1..=24).contains(&n) {
                        return Some(VK_F1.0 as u32 + (n - 1));
                    }
                }
            }
            if let Some(rest) = k.strip_prefix("NUMPAD") {
                if let Ok(n) = rest.parse::<u32>() {
                    if n <= 9 {
                        return Some(VK_NUMPAD0.0 as u32 + n);
                    }
                }
            }
            return None;
        }
    };
    Some(vk)
}

pub fn register(hwnd: HWND, spec: &str) -> bool {
    match parse(spec) {
        Some((mods, vk)) => {
            let ok = unsafe { RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) };
            if ok.is_err() {
                crate::win::log_line(&format!("注册热键 {} 失败（可能被占用）", spec));
                false
            } else {
                true
            }
        }
        None => {
            crate::win::log_line(&format!("热键格式无法解析: {}", spec));
            false
        }
    }
}

pub fn unregister(hwnd: HWND) {
    let _ = unsafe { UnregisterHotKey(hwnd, HOTKEY_ID) };
}
