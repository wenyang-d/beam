//! Win32 薄封装：字符串转换、DPI、日志。

pub mod context;
pub mod everything;
pub mod exec;
pub mod filedlg;
pub mod hotkey;
pub mod icon;
pub mod window;

use windows::core::PCWSTR;

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pcwstr(buf: &[u16]) -> PCWSTR {
    PCWSTR(buf.as_ptr())
}

/// 从宽字符缓冲区取到第一个 NUL 为止的字符串。
pub fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 系统 UI 语言：中文（含简繁）→ `Zh`，其余 → `En`。
/// 首次启动（配置里没有 `lang`）时用它定默认语言。
pub fn system_lang() -> crate::i18n::Lang {
    let langid = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    // LANGID 低 10 位是主语言 ID；0x04 = LANG_CHINESE
    if (langid & 0x3FF) == 0x04 {
        crate::i18n::Lang::Zh
    } else {
        crate::i18n::Lang::En
    }
}

pub fn log_line(msg: &str) {
    use std::io::Write;
    let dir = crate::config::Config::dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("beam.log"))
    {
        let _ = writeln!(f, "{}", msg);
    }
}

/// 简易时间戳（自进程启动起的毫秒数无意义，这里用系统时间格式化）。
pub fn now_stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}
