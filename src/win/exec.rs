//! 执行：统一走 ShellExecuteW（URL / exe / 文件夹 / 文件都交给系统默认处理）。

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, IPersistFile, STGM_READ};
use windows::core::Interface;
use windows::Win32::UI::Shell::ShellLink;
use windows::Win32::UI::Shell::{IShellLinkW, SLGP_UNCPRIORITY, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::model::{Action, Kind, Shortcut};
use crate::win::{from_wide, pcwstr, to_wide};

/// ShellExecuteW 返回值大于 32 表示成功。
fn ok_code(code: isize) -> bool {
    code > 32
}

/// 执行一个结果项。`Save` / `Delete` 由上层（改配置）处理，这里视为无操作。
pub fn run_action(cfg: &crate::config::Config, action: &Action) -> Result<(), String> {
    match action {
        Action::None => Ok(()),
        Action::Open(target) => open(target, None),
        Action::SearchWeb { template, q } => {
            let url = template.replace("{q}", &crate::model::url_encode(q));
            open(&url, None)
        }
        Action::ExecShortcut { key, param } => {
            let s = cfg
                .find(key)
                .ok_or_else(|| crate::i18n::t(&format!("快捷方式 {} 不存在", key), &format!("Shortcut {} not found", key)).to_string())?;
            run_shortcut(s, param.as_deref())
        }
        Action::Save { .. } | Action::Delete { .. } => Ok(()),
    }
}

/// 运行一个已定义的快捷方式。
pub fn run_shortcut(s: &Shortcut, param: Option<&str>) -> Result<(), String> {
    let target = s.target.trim();
    if target.is_empty() {
        return Err(crate::i18n::t("目标为空", "Target is empty").to_string());
    }
    match s.kind {
        Kind::Web | Kind::Search => {
            let url = if s.target.contains("{q}") {
                let q = param.unwrap_or("");
                s.target.replace("{q}", &crate::model::url_encode(q))
            } else {
                s.target.clone()
            };
            open(&url, None)
        }
        Kind::Cmd => {
            // 反引号包裹的内容就是命令行；{q} 会被本次参数替换
            let raw = crate::model::strip_cmd_literal(target);
            let cmdline = if raw.contains("{q}") {
                raw.replace("{q}", param.unwrap_or(""))
            } else if let Some(p) = param {
                // 没有 {q} 但有参数：直接追到末尾
                format!("{} {}", raw, p)
            } else {
                raw
            };
            run_in_cmd(&cmdline)
        }
        Kind::Dir => {
            let expanded = crate::fsutil::expand_env(target);
            if !crate::fsutil::path_exists(&expanded) {
                return Err(crate::i18n::t(
                    &format!("找不到目录：{}", expanded),
                    &format!("Folder not found: {}", expanded),
                )
                .to_string());
            }
            open(&expanded, None)
        }
        Kind::Run => {
            let expanded = crate::fsutil::expand_env(target);
            // 本次参数优先；没有本次参数时用配置里写死的 args
            let args = match (param, s.args.trim()) {
                (Some(p), fixed) if fixed.is_empty() => p.to_string(),
                (None, fixed) => fixed.to_string(),
                (Some(p), fixed) => format!("{} {}", fixed, p),
            };
            let args = crate::fsutil::expand_env(&args);
            if !crate::fsutil::path_exists(&expanded) {
                return Err(crate::i18n::t(
                    &format!("找不到目标：{}", expanded),
                    &format!("Target not found: {}", expanded),
                )
                .to_string());
            }
            if args.is_empty() {
                open(&expanded, None)
            } else {
                open(&expanded, Some(&args))
            }
        }
    }
}

/// 在 cmd 中执行命令行。工作目录取配置里的 `cmd_workdir`，
/// 留空则用用户主目录。窗口保持打开（/k）方便看输出与报错。
pub fn run_in_cmd(cmdline: &str) -> Result<(), String> {
    if cmdline.trim().is_empty() {
        return Err(crate::i18n::t("cmd 指令为空", "Empty cmd command").to_string());
    }
    let cfg = crate::config::Config::load();
    let workdir = if cfg.cmd_workdir.trim().is_empty() {
        std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".to_string())
    } else {
        crate::fsutil::expand_env(cfg.cmd_workdir.trim())
    };

    // 用 /k 而不是 /c：执行完窗口留着，用户可以看输出。
    // 命令里若显式带 exit 则按用户意图关闭。
    let args = format!("/k {}", cmdline);
    open_in_dir("cmd.exe", Some(&args), &workdir)
}

/// 用系统默认方式打开路径或 URL。
pub fn open(target: &str, args: Option<&str>) -> Result<(), String> {
    let target = target.trim();
    if target.is_empty() {
        return Err(crate::i18n::t("目标为空", "Target is empty").to_string());
    }
    let wide_target = to_wide(target);
    let wide_args = args.map(|a| to_wide(a.trim()));
    let args_pcw: PCWSTR = match &wide_args {
        Some(v) => pcwstr(v),
        None => PCWSTR::null(),
    };
    // 工作目录取目标所在目录，避免程序相对路径找不到资源
    let wd = crate::fsutil::parent_dir(target).map(|p| to_wide(&p.to_string_lossy()));
    let wd_pcw: PCWSTR = match &wd {
        Some(v) if v.len() > 1 => pcwstr(v),
        _ => PCWSTR::null(),
    };

    let code = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            pcwstr(&wide_target),
            args_pcw,
            wd_pcw,
            SW_SHOWNORMAL,
        )
    };
    if ok_code(code.0 as isize) {
        Ok(())
    } else {
        Err(crate::i18n::t(
            &format!("ShellExecuteW 失败（代码 {}）：{}", code.0 as isize, target),
            &format!("ShellExecuteW failed (code {}): {}", code.0 as isize, target),
        )
        .to_string())
    }
}

/// 以指定工作目录启动程序。
fn open_in_dir(program: &str, args: Option<&str>, workdir: &str) -> Result<(), String> {
    let wide_prog = to_wide(program);
    let wide_args = args.map(|a| to_wide(a));
    let args_pcw: PCWSTR = match &wide_args {
        Some(v) => pcwstr(v),
        None => PCWSTR::null(),
    };
    let wide_wd = to_wide(workdir);
    // workdir 目录不存在时退回 null，交给系统决定
    let wd_pcw: PCWSTR = if crate::fsutil::is_dir(workdir) {
        pcwstr(&wide_wd)
    } else {
        crate::win::log_line(&format!("cmd 工作目录不存在，回退默认: {}", workdir));
        PCWSTR::null()
    };

    let code = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            pcwstr(&wide_prog),
            args_pcw,
            wd_pcw,
            SW_SHOWNORMAL,
        )
    };
    if ok_code(code.0 as isize) {
        Ok(())
    } else {
        Err(crate::i18n::t(
            &format!("启动 cmd 失败（代码 {}）", code.0 as isize),
            &format!("Failed to start cmd (code {})", code.0 as isize),
        )
        .to_string())
    }
}

/// 在资源管理器中定位实体：打开它所在目录并选中它。
/// 盘符根（如 `C:\`）没有父目录，直接打开它本身。
pub fn reveal_in_explorer(path: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if !p.exists() {
        return Err(crate::i18n::t(
            &format!("找不到路径：{}", path),
            &format!("Path not found: {}", path),
        )
        .to_string());
    }
    let has_parent = p
        .parent()
        .map(|v| !v.as_os_str().is_empty())
        .unwrap_or(false);
    if !has_parent {
        return open(path, None);
    }
    let args = format!("/select,\"{}\"", path.replace('/', "\\"));
    let wide_prog = to_wide("explorer.exe");
    let wide_args = to_wide(&args);
    let code = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            pcwstr(&wide_prog),
            pcwstr(&wide_args),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if ok_code(code.0 as isize) {
        Ok(())
    } else {
        Err(crate::i18n::t(
            &format!("打开所在目录失败（代码 {}）：{}", code.0 as isize, path),
            &format!("Open folder failed (code {}): {}", code.0 as isize, path),
        )
        .to_string())
    }
}

/// 解析 .lnk 的真实目标路径；解析失败返回 None。
pub fn resolve_lnk(lnk_path: &str) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide = to_wide(lnk_path);
        persist.Load(pcwstr(&wide), STGM_READ).ok()?;
        let mut buf = [0u16; 260];
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_UNCPRIORITY.0 as u32)
            .ok()?;
        let s = from_wide(&buf);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}
