//! 应用编排：热键响应、上下文捕获、结果激活、托盘菜单、路径补全。

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::win::{pcwstr, to_wide};

use crate::i18n::{t, Lang};
use crate::model::Action;
use crate::win::window::{self, Window};

pub fn main_entry() {
    let mut cfg = crate::config::Config::load();
    // 首次启动（配置里没有 lang）按系统语言定，并落盘
    let (lang, need_persist) = crate::i18n::resolve(&cfg.lang, crate::win::system_lang());
    crate::i18n::set(lang);
    if need_persist {
        cfg.lang = lang.as_config().to_string();
        cfg.save();
    }
    crate::win::log_line(&format!(
        "{} Beam 启动 (lang={})",
        crate::win::now_stamp(),
        lang.as_config()
    ));

    let apps = crate::apps::AppIndex::build();
    crate::win::log_line(&format!("应用索引 {} 条", apps.entries.len()));

    let _gdi = window::GdiplusGuard::init();
    let win = Window::new(cfg, apps);
    win.run();
}

/// 热键 / 托盘触发：抓取上下文后唤起搜索框。
pub fn on_hotkey(hwnd: HWND) {
    if window::is_visible() {
        window::hide(hwnd);
        return;
    }

    // ⚠️ 顺序关键：先同步抓前台窗口句柄，再异步取内容。
    //
    // 之前是 spawn + join 同步等待，一旦 Shell COM 卡住（Explorer 忙、进程外
    // COM 排队），UI 线程就被堵死 —— 热键和托盘一起失灵。
    // 现在改为：
    //   1) 立刻记住前台窗口（此时焦点还没被 Beam 抢走）
    //   2) 先把搜索框弹出来（用户立刻能输入，零卡顿）
    //   3) 后台线程慢悠悠取上下文，取到了再回填
    let fg_raw = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize
    };
    window::request_show(hwnd, None);

    let cfg = window::current_config();
    std::thread::spawn(move || {
        let fg = windows::Win32::Foundation::HWND(fg_raw as *mut _);
        let prefill = crate::win::context::grab_context_for(&cfg, fg);
        if let Some(text) = prefill {
            // 只有输入框仍为空时才回填，避免覆盖用户已经敲的内容
            window::post_prefill(text);
        }
    });
}

/// 回车 / 点击：执行当前选中项。
pub fn activate_selected(hwnd: HWND) {
    let action = match window::selected_action() {
        Some(a) => a,
        None => return,
    };

    match &action {
        Action::Save { key, kind, target } => {
            let sc = crate::model::Shortcut {
                key: key.clone(),
                kind: *kind,
                target: target.clone(),
                args: String::new(),
            };
            if let Err(e) = crate::config::Config::save_shortcut(&sc) {
                window::set_toast(hwnd, t(&format!("保存失败：{}", e), &format!("Save failed: {}", e)));
                return;
            }
            window::reload_keep_input(hwnd);
            window::set_toast(hwnd, t(&format!("已保存：{}", key), &format!("Saved: {}", key)));
            return;
        }
        Action::Delete { key } => {
            if let Err(e) = crate::config::Config::delete_shortcut(key) {
                window::set_toast(hwnd, t(&format!("删除失败：{}", e), &format!("Delete failed: {}", e)));
                return;
            }
            window::reload_keep_input(hwnd);
            window::set_toast(hwnd, t(&format!("已删除：{}", key), &format!("Deleted: {}", key)));
            return;
        }
        Action::None => return,
        _ => {}
    }

    let cfg = window::current_config();
    window::hide(hwnd);
    if let Err(e) = crate::win::exec::run_action(&cfg, &action) {
        crate::win::log_line(&format!("执行失败: {}", e));
        window::request_show(hwnd, None);
    }
}

/// Ctrl+C：复制选中候选项指向的实体路径。
/// （输入框内已选中文本时由 EDIT 原生处理，不会走到这里）
pub fn copy_selected_path(hwnd: HWND) {
    let cfg = window::current_config();
    let action = match window::selected_action() {
        Some(a) => a,
        None => return,
    };
    let entity = match crate::model::action_entity(&cfg, &action) {
        Some(e) => e,
        None => return,
    };
    if crate::win::context::write_clipboard_text(&entity.path) {
        crate::win::log_line(&format!("[copy] {}", entity.path));
        window::set_toast(hwnd, t("已复制路径", "Path copied"));
    } else {
        window::set_toast(hwnd, t("复制失败", "Copy failed"));
    }
}

/// Shift+Enter / 鼠标右键：打开到选中候选项所在目录（并选中它）。
/// 候选项是 Cmd 快捷方式时与 Enter 同义（直接执行）。
pub fn open_selected_dir(hwnd: HWND) {
    let cfg = window::current_config();
    let action = match window::selected_action() {
        Some(a) => a,
        None => return,
    };
    if crate::model::is_cmd_action(&cfg, &action) {
        activate_selected(hwnd);
        return;
    }
    let entity = match crate::model::action_entity(&cfg, &action) {
        Some(e) => e,
        None => return,
    };
    window::hide(hwnd);
    if let Err(e) = crate::win::exec::reveal_in_explorer(&entity.path) {
        crate::win::log_line(&format!("打开所在目录失败: {}", e));
        window::set_toast(hwnd, t(&format!("打开失败：{}", e), &format!("Open failed: {}", e)));
        window::request_show(hwnd, None);
    }
}

/// Tab：对当前输入的路径前缀做补全。
pub fn complete_path(_hwnd: HWND) {
    let input = window::current_input();
    if let Some(completed) = crate::fsutil::complete_path(&input) {
        window::set_input(&completed);
    }
}

/// 托盘右键菜单。
///
/// 菜单宽度由最长项决定；之前「细成一条线」是因为 TrackPopupMenu 在
/// 模态循环里被外部鼠标事件打断，改成显式 `SetMenuInfo` 去掉空图标列、
/// 给每项都写非空文本后恢复正常。
pub fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let hmenu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            1001,
            pcwstr(&to_wide(t("显示 Beam  (Alt+Space)", "Show Beam  (Alt+Space)"))),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());

        // 快捷键子菜单：点一下就写进配置并立刻重新注册
        let hk_menu = CreatePopupMenu().unwrap_or_default();
        let current = window::current_config().hotkey.to_ascii_uppercase();
        for (i, (label, spec)) in HOTKEY_PRESETS.iter().enumerate() {
            let flags = if current == *spec {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let text = to_wide(label);
            let _ = AppendMenuW(hk_menu, flags, 2000 + i, pcwstr(&text));
        }
        let _ = AppendMenuW(
            hmenu,
            MF_POPUP,
            hk_menu.0 as usize,
            pcwstr(&to_wide(t("修改快捷键", "Change Hotkey"))),
        );

        // 候选行数子菜单：点一下改配置，窗口高度立即跟着变
        let rows_menu = CreatePopupMenu().unwrap_or_default();
        let cur_rows = window::current_config().max_results;
        for (i, n) in ROW_PRESETS.iter().enumerate() {
            let flags = if cur_rows == *n { MF_STRING | MF_CHECKED } else { MF_STRING };
            let text = to_wide(t(&format!("{} 条", n), &format!("{} rows", n)));
            let _ = AppendMenuW(rows_menu, flags, 2100 + i, pcwstr(&text));
        }
        let _ = AppendMenuW(
            hmenu,
            MF_POPUP,
            rows_menu.0 as usize,
            pcwstr(&to_wide(t("候选条数", "Result Rows"))),
        );

        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            2300,
            pcwstr(&to_wide(t("设置 Everything 路径…", "Set Everything Path…"))),
        );

        // 语言子菜单（Everything 路径下面、主题上面）
        let lang_menu = CreatePopupMenu().unwrap_or_default();
        let cur_lang = crate::i18n::current();
        for (i, lang) in LANG_PRESETS.iter().enumerate() {
            let flags = if cur_lang == *lang { MF_STRING | MF_CHECKED } else { MF_STRING };
            let text = to_wide(lang.label());
            let _ = AppendMenuW(lang_menu, flags, 2600 + i, pcwstr(&text));
        }
        let _ = AppendMenuW(
            hmenu,
            MF_POPUP,
            lang_menu.0 as usize,
            pcwstr(&to_wide(t("选择语言", "Language"))),
        );

        // 主题子菜单
        let theme_menu = CreatePopupMenu().unwrap_or_default();
        let cur_theme = window::current_config().theme;
        for (i, (label, key)) in THEME_PRESETS.iter().enumerate() {
            let flags = if cur_theme == *key { MF_STRING | MF_CHECKED } else { MF_STRING };
            let text = to_wide(t(label.0, label.1));
            let _ = AppendMenuW(theme_menu, flags, 2400 + i, pcwstr(&text));
        }
        let _ = AppendMenuW(
            hmenu,
            MF_POPUP,
            theme_menu.0 as usize,
            pcwstr(&to_wide(t("选择主题", "Theme"))),
        );

        // 透明度子菜单
        let opacity_menu = CreatePopupMenu().unwrap_or_default();
        let cur_opacity = window::current_config().opacity;
        for (i, v) in OPACITY_PRESETS.iter().enumerate() {
            let flags = if (cur_opacity - *v).abs() < 0.005 {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let text = to_wide(&format!("{}%", (v * 100.0).round() as i32));
            let _ = AppendMenuW(opacity_menu, flags, 2500 + i, pcwstr(&text));
        }
        let _ = AppendMenuW(
            hmenu,
            MF_POPUP,
            opacity_menu.0 as usize,
            pcwstr(&to_wide(t("设置透明度", "Opacity"))),
        );

        let _ = AppendMenuW(hmenu, MF_STRING, 2200, pcwstr(&to_wide(t("导出配置…", "Export Config…"))));
        let _ = AppendMenuW(hmenu, MF_STRING, 2201, pcwstr(&to_wide(t("导入配置…", "Import Config…"))));
        let _ = AppendMenuW(hmenu, MF_STRING, 2009, pcwstr(&to_wide(t("打开配置文件…", "Open Config File…"))));
        let _ = AppendMenuW(hmenu, MF_STRING, 2011, pcwstr(&to_wide(t("打开配置目录", "Open Config Folder"))));
        let _ = AppendMenuW(hmenu, MF_STRING, 2010, pcwstr(&to_wide(t("查看日志…", "View Log…"))));
        let _ = AppendMenuW(hmenu, MF_STRING, 2012, pcwstr(&to_wide(t("清空日志", "Clear Log"))));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, 1003, pcwstr(&to_wide(t("重载配置", "Reload Config"))));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, 1004, pcwstr(&to_wide(t("退出", "Exit"))));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // 托盘菜单必须先抢前台，否则点菜单外面不会自动关闭
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(hmenu);

        match cmd.0 as u32 {
            1001 => on_hotkey(hwnd),
            1003 => window::reload_config(hwnd),
            1004 => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            2009 => {
                let path = crate::config::Config::path().to_string_lossy().to_string();
                let _ = crate::win::exec::open(&path, None);
            }
            2010 => {
                // 用系统默认程序（通常是记事本）打开日志
                let path = crate::config::Config::dir().join("beam.log");
                if !path.exists() {
                    let _ = std::fs::write(&path, "");
                }
                let _ = crate::win::exec::open(&path.to_string_lossy(), None);
            }
            2011 => {
                let dir = crate::config::Config::dir().to_string_lossy().to_string();
                let _ = crate::win::exec::open(&dir, None);
            }
            2012 => {
                // 清空但保留文件，方便下次直接「查看日志」
                let path = crate::config::Config::dir().join("beam.log");
                let _ = std::fs::create_dir_all(crate::config::Config::dir());
                let _ = std::fs::write(
                    &path,
                    format!("{} ---- 日志已清空 ----\n", crate::win::now_stamp()),
                );
                window::set_toast(hwnd, t("日志已清空", "Log cleared"));
            }
            n if (2000..2009).contains(&n) => {
                let idx = (n - 2000) as usize;
                if let Some((label, spec)) = HOTKEY_PRESETS.get(idx) {
                    match window::set_hotkey(hwnd, spec) {
                        Ok(()) => window::set_toast(
                            hwnd,
                            t(&format!("快捷键已改为 {}", label), &format!("Hotkey changed to {}", label)),
                        ),
                        Err(e) => window::set_toast(
                            hwnd,
                            t(&format!("设置失败：{}", e), &format!("Failed: {}", e)),
                        ),
                    }
                }
            }
            n if (2100..2110).contains(&n) => {
                let idx = (n - 2100) as usize;
                if let Some(count) = ROW_PRESETS.get(idx) {
                    window::set_max_results(hwnd, *count);
                }
            }
            n if (2600..2610).contains(&n) => {
                let idx = (n - 2600) as usize;
                if let Some(lang) = LANG_PRESETS.get(idx) {
                    window::set_language(hwnd, *lang);
                }
            }
            n if (2400..2410).contains(&n) => {
                let idx = (n - 2400) as usize;
                if let Some((label, key)) = THEME_PRESETS.get(idx) {
                    window::set_theme(hwnd, key);
                    window::set_toast(
                        hwnd,
                        t(&format!("主题已切换：{}", label.0), &format!("Theme: {}", label.1)),
                    );
                }
            }
            n if (2500..2510).contains(&n) => {
                let idx = (n - 2500) as usize;
                if let Some(v) = OPACITY_PRESETS.get(idx) {
                    window::set_opacity(hwnd, *v);
                }
            }
            2300 => match pick_everything_path(hwnd) {
                Ok(msg) => window::set_toast(hwnd, msg),
                Err(e) => window::set_toast(hwnd, t(&format!("设置失败：{}", e), &format!("Failed: {}", e))),
            },
            2200 => match export_config() {
                Ok(msg) => window::set_toast(hwnd, msg),
                Err(e) => window::set_toast(hwnd, t(&format!("导出失败：{}", e), &format!("Export failed: {}", e))),
            },
            2201 => match import_config(hwnd) {
                Ok(msg) => window::set_toast(hwnd, msg),
                Err(e) => window::set_toast(hwnd, t(&format!("导入失败：{}", e), &format!("Import failed: {}", e))),
            },
            _ => {}
        }
    }
}

/// 让用户选 Everything.exe，写进配置；清空则关闭该能力。
fn pick_everything_path(hwnd: HWND) -> Result<String, String> {
    let cfg = window::current_config();
    let initial = if cfg.everything_path.trim().is_empty() {
        // 常见安装位置作为起点
        ["C:\\Program Files\\Everything\\Everything.exe"]
            .iter()
            .map(std::path::PathBuf::from)
            .find(|p| p.exists())
    } else {
        Some(std::path::PathBuf::from(&cfg.everything_path))
    };
    let path = crate::win::filedlg::pick_exe(t("选择 Everything.exe", "Select Everything.exe"), initial.as_deref())
        .ok_or_else(|| t("已取消", "Cancelled").to_string())?;
    window::set_everything_path(hwnd, &path.to_string_lossy())
}

/// 候选行数预设。
const ROW_PRESETS: [usize; 7] = [5, 8, 10, 12, 15, 20, 30];

/// 主题预设：(中文文案, 英文文案, 配置值)
const THEME_PRESETS: [((&str, &str), &str); 2] = [( ("深色", "Dark"), "dark"), (("浅色", "Light"), "light")];

/// 语言预设（下拉顺序）
const LANG_PRESETS: [Lang; 2] = [Lang::Zh, Lang::En];

/// 透明度预设（配置值 0.3 ~ 1.0，菜单显示百分比）
const OPACITY_PRESETS: [f32; 7] = [0.6, 0.7, 0.8, 0.85, 0.9, 0.95, 1.0];

/// 导出配置：弹出另存对话框 → 写 JSON。
fn export_config() -> Result<String, String> {
    let dir = crate::config::Config::dir();
    let stamp = crate::win::now_stamp()
        .replace(['-', ':', ' '], "")
        .chars()
        .take(12)
        .collect::<String>();
    let initial = dir.join(format!("beam-config-{}.json", stamp));
    let path = crate::win::filedlg::pick_save(t("导出 Beam 配置", "Export Beam Config"), Some(&initial))
        .ok_or_else(|| t("已取消", "Cancelled").to_string())?;
    crate::config::Config::export_to(&path)?;
    Ok(t(&format!("已导出到 {}", path.display()), &format!("Exported to {}", path.display())).to_string())
}

/// 导入配置：弹出打开对话框 → 校验并落盘 → 立即重载。
fn import_config(hwnd: HWND) -> Result<String, String> {
    let initial = crate::config::Config::path();
    let path = crate::win::filedlg::pick_open(t("导入 Beam 配置", "Import Beam Config"), Some(&initial))
        .ok_or_else(|| t("已取消", "Cancelled").to_string())?;
    let n = crate::config::Config::import_from(&path)?;
    window::reload_keep_input(hwnd);
    Ok(t(&format!("已导入 {} 条快捷方式", n), &format!("Imported {} shortcuts", n)).to_string())
}

/// 预设热键（避免做复杂的按键录制 UI）。
const HOTKEY_PRESETS: [(&str, &str); 9] = [
    ("Alt+Space", "ALT+SPACE"),
    ("Ctrl+Alt+Space", "CTRL+ALT+SPACE"),
    ("Ctrl+Shift+Space", "CTRL+SHIFT+SPACE"),
    ("Win+Space", "WIN+SPACE"),
    ("Alt+`", "ALT+`"),
    ("Ctrl+`", "CTRL+`"),
    ("Alt+Q", "ALT+Q"),
    ("Ctrl+Alt+B", "CTRL+ALT+B"),
    ("F12", "F12"),
];
