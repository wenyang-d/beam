//! 系统文件对话框（打开 / 保存）薄封装。
//!
//! 用 comdlg32 的 `GetOpenFileNameW` / `GetSaveFileNameW`，不引新依赖；
//! 统一走 `OFN_EXPLORER | OFN_NOCHANGEDIR`：前者保证现代样式，
//! 后者避免用户挑文件时把进程当前目录改掉（会影响相对路径的目标）。

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OPENFILENAMEW, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use crate::win::{from_wide, to_wide};

/// 过滤器编码：`描述\0通配符\0\0`（宽字符）。
/// Win32 要求整块以双 NUL 结尾，不能只给一对。
fn filter(desc: &str, pattern: &str) -> Vec<u16> {
    let mut v: Vec<u16> = Vec::new();
    for s in [desc, pattern] {
        v.extend(s.encode_utf16());
        v.push(0);
    }
    v.push(0);
    v
}

/// 让对话框打开在指定文件所在目录（并预填文件名）。
fn seed(buf: &mut [u16], initial: Option<&std::path::Path>) {
    if let Some(p) = initial {
        let s = p.to_string_lossy();
        let w: Vec<u16> = s.encode_utf16().collect();
        let n = w.len().min(buf.len().saturating_sub(1));
        buf[..n].copy_from_slice(&w[..n]);
        buf[n] = 0;
    }
}

/// 弹出「保存为」对话框，返回用户选的路径。取消返回 `None`。
pub fn pick_save(title: &str, initial: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u16; 1024];
    seed(&mut buf, initial);
    let filt = filter(crate::i18n::t("配置文件 (*.json)", "Config files (*.json)"), "*.json");
    let t = to_wide(title);
    let def_ext = to_wide("json");

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetForegroundWindow() },
        lpstrFilter: PCWSTR(filt.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(t.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        ..Default::default()
    };

    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if !ok.as_bool() {
        return None;
    }
    let s = from_wide(&buf);
    if s.trim().is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(s))
    }
}

/// 弹出「打开」对话框，返回用户选的路径。取消返回 `None`。
pub fn pick_open(title: &str, initial: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u16; 1024];
    seed(&mut buf, initial);
    let filt = filter(crate::i18n::t("配置文件 (*.json)", "Config files (*.json)"), "*.json");
    let t = to_wide(title);

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetForegroundWindow() },
        lpstrFilter: PCWSTR(filt.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(t.as_ptr()),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if !ok.as_bool() {
        return None;
    }
    let s = from_wide(&buf);
    if s.trim().is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(s))
    }
}


/// 选一个可执行文件（用于 Everything.exe）。取消返回 `None`。
pub fn pick_exe(title: &str, initial: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u16; 1024];
    seed(&mut buf, initial);
    let filt = filter(crate::i18n::t("可执行文件 (*.exe)", "Executables (*.exe)"), "*.exe");
    let t = to_wide(title);

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetForegroundWindow() },
        lpstrFilter: PCWSTR(filt.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(t.as_ptr()),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if !ok.as_bool() {
        return None;
    }
    let s = from_wide(&buf);
    if s.trim().is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(s))
    }
}
