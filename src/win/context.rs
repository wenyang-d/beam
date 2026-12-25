//! 唤起时抓取「当前上下文」：
//!  1. 资源管理器中选中文件 → Shell COM 直接取路径，不碰剪贴板
//!  2. 其它程序中的选中文本 → Ctrl+Insert 借用剪贴板，取完立即还原
//!
//! 必须在焦点交给 Beam 窗口之前调用。

use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_INSERT,
};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemArray, IShellWindows, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetForegroundWindow, GA_ROOT,
};

use crate::win::from_wide;

const EXPLORER_CLASSES: [&str; 2] = ["CabinetWClass", "ExploreWClass"];
/// Arke（第三方资源管理器）主窗口类名。弹层是 `ArkeWindow.Popup`，必须精确匹配。
const ARKE_CLASS: &str = "ArkeWindow";
/// Arke 集成接口 `state` 命令的返回上限：取选中项用不了那么大，但
/// 多选上千项时回复可达几 MB，这里留足余量。
const ARKE_API_TIMEOUT_MS: u64 = 2000;
/// 上下文文本长度上限，避免把整篇文档塞进输入框。
const MAX_CONTEXT_CHARS: usize = 1024;

/// CLSID_ShellWindows = {9BA05972-F6A8-11CF-A442-00A0C90A8F39}
const CLSID_SHELL_WINDOWS: windows::core::GUID =
    windows::core::GUID::from_u128(0x9BA05972_F6A8_11CF_A442_00A0C90A8F39);
/// 剪贴板文本格式（`windows` crate 未导出该常量）
const CF_UNICODETEXT: u32 = 13;

// ───────────────── 入口 ─────────────────

/// 抓取当前上下文文本；拿不到就返回 `None`，绝不阻断唤起。
/// 供 UI 线程调用：传入「唤起前」记下的前台窗口，避免异步时前台已经变成 Beam。
pub fn grab_context_for(cfg: &crate::config::Config, fg: HWND) -> Option<String> {
    grab_context_impl(cfg, fg)
}

/// 兼容入口：自己取前台窗口（仅在没有预先捕获时使用）。
pub fn grab_context(cfg: &crate::config::Config) -> Option<String> {
    let fg = unsafe { GetForegroundWindow() };
    grab_context_impl(cfg, fg)
}

fn grab_context_impl(cfg: &crate::config::Config, fg: HWND) -> Option<String> {
    if fg.0.is_null() {
        crate::win::log_line("[ctx] 前台窗口为空");
        return None;
    }

    // 诊断：记录前台窗口类名，方便排查「为什么没带入」
    {
        let mut buf = [0u16; 256];
        let len = unsafe { GetClassNameW(fg, &mut buf) };
        let cls = if len > 0 {
            from_wide(&buf[..len as usize])
        } else {
            String::from("<取不到>")
        };
        let mut title = [0u16; 512];
        let tl = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(fg, &mut title)
        };
        let t = if tl > 0 {
            from_wide(&title[..tl as usize])
        } else {
            String::new()
        };
        crate::win::log_line(&format!(
            "[ctx] 前台 hwnd={:?} class={} title={}",
            fg.0, cls, t
        ));
        crate::win::log_line(&format!("[ctx] is_explorer={}", is_explorer(fg)));
        crate::win::log_line(&format!("[ctx] is_arke={}", is_arke(fg)));
    }

    if is_explorer(fg) {
        if let Some(p) = explorer_selection(fg, &cfg.multi_select) {
            return Some(p);
        }
        // Explorer COM 拿不到时，退回读剪贴板里的文件列表（用户刚 Ctrl+C 过）
        if let Some(p) = clipboard_hdrop_first() {
            return Some(p);
        }
    }

    // Arke 不走 Shell COM（不是 Explorer 也不是 IExplorerBrowser 宿主），
    // 用它的官方 Integration API（`--api -` + stdin JSON）取选中项。
    if is_arke(fg) {
        if let Some(p) = arke_selection(fg, &cfg.multi_select) {
            return Some(p);
        }
    }
    grab_selected_text()
}

fn window_class(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return None;
    }
    Some(from_wide(&buf[..len as usize]))
}

fn is_explorer(hwnd: HWND) -> bool {
    match window_class(hwnd) {
        Some(cls) => EXPLORER_CLASSES.iter().any(|c| cls.eq_ignore_ascii_case(c)),
        None => false,
    }
}

/// 是否是 Arke 主窗口（精确匹配，`ArkeWindow.Popup` 不算）。
fn is_arke(hwnd: HWND) -> bool {
    match window_class(hwnd) {
        Some(cls) => cls.eq_ignore_ascii_case(ARKE_CLASS),
        None => false,
    }
}

// ───────────────── Arke 选中项（官方 Integration API） ─────────────────

/// Arke `WM_COPYDATA` 集成通道的魔数（"ARKE" 小端）。
const ARKE_COPYDATA_MAGIC: usize = 0x454B5241;
/// 回复暂存：Arke 在处理 WM_COPYDATA 时把回包 send 回来，由本线程的窗口过程收下。
static ARKE_REPLY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// 接收窗口类是否已注册。
static ARKE_CLASS_REGISTERED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
/// 串行化 copydata 往返，避免并发热键（理论上不会发生，但防一下）。
static ARKE_CALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 接收 Arke 回包的窗口过程（只需处理 WM_COPYDATA）。
unsafe extern "system" fn arke_reply_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_COPYDATA};
    if msg == WM_COPYDATA {
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if cds.dwData == ARKE_COPYDATA_MAGIC && !cds.lpData.is_null() {
            let bytes =
                std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let s = String::from_utf8_lossy(bytes).to_string();
            if let Ok(mut g) = ARKE_REPLY.lock() {
                *g = Some(s);
            }
            return LRESULT(1);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// 走 Arke 的 `WM_COPYDATA` 通道拿 `state` 回复（不启子进程，往返仅毫秒级）。
///
/// 需在自己的线程上建一个 message-only 窗口收回复；`SendMessageTimeoutW` 等待
/// Arke 处理期间，系统会把对方 send 回来的 WM_COPYDATA 分派给本线程的窗口过程。
unsafe fn arke_state_copydata(arke_hwnd: HWND) -> Option<String> {
    use windows::core::w;
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, RegisterClassW, SendMessageTimeoutW,
        HWND_MESSAGE, SMTO_ABORTIFHUNG, WM_COPYDATA, WNDCLASSW, WINDOW_STYLE,
    };

    ARKE_CLASS_REGISTERED.get_or_init(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(arke_reply_proc),
            lpszClassName: w!("BeamArkeAsk"),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });

    let recv = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        w!("BeamArkeAsk"),
        w!(""),
        WINDOW_STYLE(0),
        0,
        0,
        0,
        0,
        HWND_MESSAGE,
        None,
        None,
        None,
    )
    .ok()?;

    let req = br#"{"v":1,"cmd":"state"}"#;
    let cds = COPYDATASTRUCT {
        dwData: ARKE_COPYDATA_MAGIC,
        cbData: req.len() as u32,
        lpData: req.as_ptr() as *mut core::ffi::c_void,
    };

    // 清掉上一次的残留（若有），并串行化整个「发请求→收回包」过程，
    // 避免两次热键同时进来时互相踩 ARKE_REPLY。
    let _guard = match ARKE_CALL_LOCK.lock() {
        Ok(g) => g,
        Err(_) => return None,
    };
    if let Ok(mut g) = ARKE_REPLY.lock() {
        *g = None;
    }

    let mut result: usize = 0;
    let _ = SendMessageTimeoutW(
        arke_hwnd,
        WM_COPYDATA,
        WPARAM(recv.0 as usize),
        LPARAM(&cds as *const _ as isize),
        SMTO_ABORTIFHUNG,
        ARKE_API_TIMEOUT_MS as u32,
        Some(&mut result),
    );
    let _ = DestroyWindow(recv);

    ARKE_REPLY.lock().ok().and_then(|mut g| g.take())
}

/// 取 Arke 当前选中项路径。
///
/// Arke 提供了带版本号的 JSON 集成接口（`docs/integration.md`）：
/// `state` 命令返回所有窗口/标签/窗格及其 `selection`（完整路径数组）。
/// 优先走 `WM_COPYDATA` 通道（毫秒级，不启进程）；拿不到再回退命令行
/// `arke.exe --api -`（要启一个 58MB 的进程，约 500ms）。
fn arke_selection(hwnd: HWND, multi: &str) -> Option<String> {
    let t0 = std::time::Instant::now();
    // 先走快通道。`Some(路径列表)` = 通道成功（空列表也是有效结果）；
    // `None` = 通道失败，才值得花 500ms 启命令行进程。
    let fast: Option<Vec<String>> = unsafe {
        match arke_state_copydata(hwnd) {
            Some(raw) => {
                let (p, ok) = parse_arke_state(&raw);
                if ok {
                    Some(p)
                } else {
                    crate::win::log_line("[ctx] arke copydata 回包解析失败，回退命令行");
                    None
                }
            }
            None => {
                crate::win::log_line("[ctx] arke copydata 无回复，回退命令行");
                None
            }
        }
    };

    let paths: Vec<String> = match fast {
        Some(p) => p,
        None => match arke_exe_path(hwnd) {
            Some(exe) => {
                crate::win::log_line(&format!("[ctx] arke_selection: 回退命令行 exe={}", exe));
                query_arke_state(&exe).0
            }
            None => {
                crate::win::log_line("[ctx] arke_selection: 取不到 Arke 进程路径");
                return None;
            }
        },
    };

    crate::win::log_line(&format!("[ctx] arke_selection 耗时 {} ms", t0.elapsed().as_millis()));
    if paths.is_empty() {
        crate::win::log_line("[ctx] arke_selection: selection 为空");
        return None;
    }
    for (i, p) in paths.iter().enumerate() {
        crate::win::log_line(&format!("[ctx] arke 选中项[{}] → {}", i, p));
    }

    match multi {
        "none" | "empty" => None,
        "last" => paths.into_iter().last(),
        "all" => Some(paths.join(" ")),
        _ => paths.into_iter().next(),
    }
}

/// 从目标窗口的 PID 反查 Arke 的 exe 路径。
fn arke_exe_path(hwnd: HWND) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(handle);
        ok.ok()?;
        if len == 0 {
            return None;
        }
        Some(from_wide(&buf[..len as usize]))
    }
}

/// 调 Arke 的 `state` 命令，抽出选中项路径（按「活动窗口/活动标签/活动窗格」优先）。
/// 返回 `(paths, 是否成功拿到 replies)`。
fn query_arke_state(exe: &str) -> (Vec<String>, bool) {
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut child = match Command::new(exe)
        .arg("--api")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            crate::win::log_line(&format!("[ctx] arke 启动失败: {}", e));
            return (Vec::new(), false);
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(br#"{"v":1,"cmd":"state"}"#);
        // 关掉 stdin，否则 Arke 可能一直等 EOF
        drop(stdin);
    }

    // 读 stdout 放到子线程，主线程限时等待，避免 Arke 卡住拖着不返回。
    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => return (Vec::new(), false),
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });

    match rx.recv_timeout(Duration::from_millis(ARKE_API_TIMEOUT_MS)) {
        Ok(raw) => {
            let _ = child.wait();
            parse_arke_state(&raw)
        }
        Err(_) => {
            crate::win::log_line("[ctx] arke state 超时，强杀子进程");
            let _ = child.kill();
            let _ = child.wait();
            (Vec::new(), false)
        }
    }
}

/// 解析 Arke `state` 回复，抽取选中项。
/// 结构：windows[] → 取 active 的那个 → tabs[] → active → panes[] → active → selection[]。
/// 若活动的窗格没有选中项，则回退取第一个非空 selection。
fn parse_arke_state(raw: &str) -> (Vec<String>, bool) {
    let v: serde_json::Value = match serde_json::from_str(raw.trim()) {
        Ok(v) => v,
        Err(e) => {
            crate::win::log_line(&format!("[ctx] arke state JSON 解析失败: {} raw={}", e, raw.trim()));
            return (Vec::new(), false);
        }
    };
    if let Some(err) = v.get("error") {
        crate::win::log_line(&format!("[ctx] arke state 返回错误: {}", err));
        return (Vec::new(), false);
    }

    let sel_of = |pane: &serde_json::Value| -> Vec<String> {
        pane.get("selection")
            .and_then(|s| s.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut fallback: Vec<String> = Vec::new();
    if let Some(windows) = v.get("windows").and_then(|w| w.as_array()) {
        for w in windows {
            let w_active = w.get("active").and_then(|x| x.as_bool()).unwrap_or(false);
            if let Some(tabs) = w.get("tabs").and_then(|t| t.as_array()) {
                for t in tabs {
                    let t_active = t.get("active").and_then(|x| x.as_bool()).unwrap_or(false);
                    if let Some(panes) = t.get("panes").and_then(|p| p.as_array()) {
                        for p in panes {
                            let p_active = p.get("active").and_then(|x| x.as_bool()).unwrap_or(false);
                            let sel = sel_of(p);
                            if sel.is_empty() {
                                continue;
                            }
                            if w_active && t_active && p_active {
                                return (sel, true);
                            }
                            if fallback.is_empty() {
                                fallback = sel;
                            }
                        }
                    }
                }
            }
        }
    }
    (fallback, true)
}

// ───────────────── 资源管理器选中项 ─────────────────

/// 取资源管理器当前选中的路径。
///
/// COM 必须在 STA 线程；这里开一条短命线程做完全部调用再退出，
/// 避免与 UI 线程的 COM 状态互相干扰。
pub fn explorer_selection(explorer_hwnd: HWND, multi: &str) -> Option<String> {
    let hwnd_val = explorer_hwnd.0 as isize;
    let paths = std::thread::spawn(move || unsafe {
        explorer_selection_sta(HWND(hwnd_val as *mut _))
    })
    .join()
    .ok()??;

    match multi {
        "none" | "empty" => None,
        "last" => paths.into_iter().last(),
        // all：多个路径用空格拼接（方便一次性作为参数传递）
        "all" => {
            if paths.is_empty() {
                None
            } else {
                Some(paths.join(" "))
            }
        }
        // 默认 first：取列表中排在最前面的那个
        _ => paths.into_iter().next(),
    }
}

unsafe fn explorer_selection_sta(hwnd: HWND) -> Option<Vec<String>> {
    if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
        return None;
    }
    let result = explorer_selection_com(hwnd);
    CoUninitialize();
    result
}

unsafe fn explorer_selection_com(hwnd: HWND) -> Option<Vec<String>> {
    use windows::core::Interface;
    use windows::Win32::System::Com::IServiceProvider;
    use windows::Win32::System::Ole::IOleWindow;
    use windows::Win32::UI::Shell::{
        IFolderView, IShellBrowser, IShellView, SID_STopLevelBrowser, SVGIO_SELECTION,
    };

    let log = |m: &str| crate::win::log_line(&format!("[ctx] {}", m));

    let shell_windows: IShellWindows =
        match CoCreateInstance(&CLSID_SHELL_WINDOWS, None, CLSCTX_LOCAL_SERVER) {
            Ok(s) => s,
            Err(e) => {
                log(&format!("CoCreateInstance(ShellWindows) 失败: {}", e));
                return None;
            }
        };

    // FindWindowSW 在进程外 COM（LocalServer32）下传空 pvarloc 会失败
    // （0x800706F4 RPC null ref pointer）。改为遍历所有 ShellWindow，
    // 用 IOleWindow::GetWindow() 拿到各自的 HWND 来匹配目标窗口。
    let count = match shell_windows.Count() {
        Ok(c) => c,
        Err(e) => {
            log(&format!("ShellWindows.Count 失败: {}", e));
            return None;
        }
    };
    log(&format!("ShellWindows 数量 = {}", count));

    let target_root = GetAncestor(hwnd, GA_ROOT);
    let target_root_isize = target_root.0 as isize;
    log(&format!("target hwnd={:?} root={:?}", hwnd.0, target_root.0));

    for i in 0..count {
        let disp = match shell_windows.Item(&windows::core::VARIANT::from(i)) {
            Ok(d) => d,
            Err(_) => continue,
        };

        // IDispatch → IServiceProvider → IShellBrowser
        let provider: IServiceProvider = match disp.cast() {
            Ok(p) => p,
            Err(_) => continue,
        };
        let browser: IShellBrowser = match provider.QueryService(&SID_STopLevelBrowser) {
            Ok(b) => b,
            Err(_) => continue,
        };

        // 用 IShellBrowser 的 IOleWindow::GetWindow 判断是不是目标窗口
        let ole: &IOleWindow = &browser;
        let browser_hwnd = match ole.GetWindow() {
            Ok(h) => h,
            Err(_) => continue,
        };
        // GetWindow() 给的是 ShellBrowser 的中间层窗口，不是顶层 CabinetWClass。
        // 两边都上溯到根窗口再比对。
        let browser_root = GetAncestor(browser_hwnd, GA_ROOT);
        if browser_root.0 as isize != target_root_isize {
            log(&format!(
                "[{}] browser hwnd={:?} root={:?} != target root={:?}",
                i, browser_hwnd.0, browser_root.0, target_root
            ));
            continue;
        }
        log(&format!("找到匹配的 ShellBrowser (index={})", i));

        // 当前激活视图 → IFolderView
        let view: IShellView = match browser.QueryActiveShellView() {
            Ok(v) => v,
            Err(e) => {
                log(&format!("QueryActiveShellView 失败: {}", e));
                return None;
            }
        };
        let folder_view: IFolderView = match view.cast() {
            Ok(f) => f,
            Err(e) => {
                log(&format!("IShellView→IFolderView 失败: {}", e));
                return None;
            }
        };

        // ⚠️ 必须用 Items(SVGIO_SELECTION) 拿「选中项集合」。
        // IFolderView::Item(i) 取的是**视图里第 i 个条目**（整个文件夹的第 i 项），
        // 跟「第 i 个选中项」完全是两回事 —— 这正是之前「有些文件对、有些不对」的原因。
        let items: IShellItemArray = match folder_view.Items(SVGIO_SELECTION) {
            Ok(it) => it,
            Err(e) => {
                // 没有选中项时这里就会失败（E_FAIL），属正常情况
                log(&format!("Items(SVGIO_SELECTION) 失败（可能无选中）: {}", e));
                return None;
            }
        };

        let sel = items.GetCount().unwrap_or(0);
        log(&format!("选中项数量 = {}", sel));
        if sel == 0 {
            return None;
        }

        let mut paths = Vec::new();
        for k in 0..sel {
            let item: IShellItem = match items.GetItemAt(k) {
                Ok(i) => i,
                Err(e) => {
                    log(&format!("GetItemAt({}) 失败: {}", k, e));
                    continue;
                }
            };
            // SIGDN_FILESYSPATH：拿真实文件系统路径（带扩展名）
            match item.GetDisplayName(SIGDN_FILESYSPATH) {
                Ok(pw) => {
                    let path = pw.to_string().unwrap_or_default();
                    if !path.is_empty() {
                        log(&format!("选中项[{}] → {}", k, path));
                        paths.push(path);
                    }
                    // PWSTR 由 COM 分配，需要释放
                    CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
                }
                Err(e) => {
                    log(&format!("选中项[{}] 非文件系统路径: {}", k, e));
                }
            }
        }

        // IShellItemArray 的返回顺序**没有保证**（实测既不是选择顺序也不是字母序，
        // 而是 13/11/12 这种内部顺序）。这里统一按自然序排序，结果可预期：
        // 文件名里的数字按数值比较，prd_user11 < prd_user12 < prd_user13。
        paths.sort_by(|a, b| natural_cmp(a, b));

        if paths.len() > 1 {
            for (i, p) in paths.iter().enumerate() {
                log(&format!("  多选[{}] = {}", i, p));
            }
        }

        return if paths.is_empty() { None } else { Some(paths) };
    }

    log("遍历完毕，没有 ShellWindow 的 HWND 与目标匹配");
    None
}

/// 自然序字符串比较：把连续数字按数值比较，其余按字符比较（不区分大小写）。
/// 这样 "a2" < "a10"，符合人对文件名的直觉。
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    // 两边都是数字：取出完整数字串比数值（去前导零后比长度更安全）
                    let na = take_digits(&mut ai);
                    let nb = take_digits(&mut bi);
                    let ta = na.trim_start_matches('0');
                    let tb = nb.trim_start_matches('0');
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    let la = ca.to_ascii_lowercase();
                    let lb = cb.to_ascii_lowercase();
                    if la != lb {
                        return la.cmp(&lb);
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut out = String::new();
    while let Some(c) = it.peek().copied() {
        if c.is_ascii_digit() {
            out.push(c);
            it.next();
        } else {
            break;
        }
    }
    out
}

// ───────────────── 选中文本（借剪贴板） ─────────────────

/// 用 `Ctrl+Insert` 复制当前选中文本，读完立刻还原剪贴板。
pub fn grab_selected_text() -> Option<String> {
    // 记下「发按键前」的剪贴板序号。若发完之后序号没变，说明目标程序
    // 没有把任何东西放进剪贴板（即当前没有选中文本），此时读到的只是
    // 用户原有的旧内容 —— 必须当作「无上下文」，否则会污染输入框。
    let seq_before = unsafe { GetClipboardSequenceNumber() };
    let old_text = read_clipboard_text();

    send_ctrl_insert()?;

    let mut text = None;
    for _ in 0..15 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        if unsafe { GetClipboardSequenceNumber() } != seq_before {
            if let Some(t) = read_clipboard_text() {
                if !t.is_empty() {
                    text = Some(t);
                }
            }
            break;
        }
    }

    // 无论成功与否，都尽量把剪贴板还原成原样，避免污染用户的剪贴板
    if unsafe { GetClipboardSequenceNumber() } != seq_before {
        match &old_text {
            Some(t) => {
                let _ = write_clipboard_text(t);
            }
            None => {}
        }
    }

    text.map(|t| truncate_chars(&t, MAX_CONTEXT_CHARS))
}

fn truncate_chars(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

fn send_ctrl_insert() -> Option<()> {
    let mut inputs = [
        key_input(VK_CONTROL, false),
        key_input(VK_INSERT, false),
        key_input(VK_INSERT, true),
        key_input(VK_CONTROL, true),
    ];
    let sent = unsafe { SendInput(&mut inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Some(())
    } else {
        None
    }
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: windows::Win32::UI::Input::KeyboardAndMouse::KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

// ───────────────── 剪贴板 ─────────────────

/// 读剪贴板里的 UTF-16 文本。
pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let handle = GetClipboardData(CF_UNICODETEXT).ok();
        let text = handle.and_then(|h| {
            let ptr = GlobalLock(HGLOBAL(h.0));
            if ptr.is_null() {
                return None;
            }
            let size = GlobalSize(HGLOBAL(h.0)) / 2;
            let slice = std::slice::from_raw_parts(ptr as *const u16, size.max(1));
            let s = from_wide(slice);
            let _ = GlobalUnlock(HGLOBAL(h.0));
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        });
        let _ = CloseClipboard();
        text
    }
}

/// 把文本写回剪贴板（用于还原）。
pub fn write_clipboard_text(text: &str) -> bool {
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        let mut ok = false;
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let ptr = GlobalLock(HGLOBAL(h.0));
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
                let _ = GlobalUnlock(HGLOBAL(h.0));
                if SetClipboardData(CF_UNICODETEXT, HANDLE(h.0)).is_ok() {
                    ok = true; // 所有权已交给系统，不要再 free
                }
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// 剪贴板里若只有一个文件路径（CF_HDROP），取它。
pub fn clipboard_hdrop_first() -> Option<String> {
    const CF_HDROP: u32 = 15;
    unsafe {
        OpenClipboard(None).ok()?;
        let h = GetClipboardData(CF_HDROP).ok();
        let result = h.and_then(|h| {
            let ptr = GlobalLock(HGLOBAL(h.0));
            if ptr.is_null() {
                return None;
            }
            // CF_HDROP 结构：DROPFILES 头 + 双 NUL 结尾的文件列表
            #[repr(C)]
            struct DropFiles {
                p_files: u32,
                pt_x: i32,
                pt_y: i32,
                f_nc: i32,
                f_wide: i32,
            }
            let df = &*(ptr as *const DropFiles);
            let mut out = None;
            if df.f_wide != 0 {
                let base = (ptr as *const u8).add(df.p_files as usize) as *const u16;
                let mut len = 0usize;
                while *base.add(len) != 0 {
                    len += 1;
                }
                let s = from_wide(std::slice::from_raw_parts(base, len + 1));
                if !s.is_empty() {
                    out = Some(s);
                }
            }
            let _ = GlobalUnlock(HGLOBAL(h.0));
            out
        });
        let _ = CloseClipboard();
        result
    }
}

/// 读路径列表（供潜在的多选场景），保留以便后续扩展。
#[allow(dead_code)]
pub fn clipboard_paths() -> Vec<String> {
    clipboard_hdrop_first().into_iter().collect()
}


#[cfg(test)]
mod tests {
    use super::natural_cmp;
    use std::cmp::Ordering;

    #[test]
    fn natural_order_sorts_numbers_by_value() {
        let mut v = vec!["prd_user13.xlsx", "prd_user11.xlsx", "prd_user12.xlsx"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            vec!["prd_user11.xlsx", "prd_user12.xlsx", "prd_user13.xlsx"]
        );
    }

    #[test]
    fn natural_order_beats_lexicographic() {
        // 纯字典序会得到 a10 < a2，自然序必须相反
        assert_eq!(natural_cmp("a2", "a10"), Ordering::Less);
        assert_eq!(natural_cmp("a10", "a2"), Ordering::Greater);
    }

    #[test]
    fn natural_order_case_insensitive() {
        assert_eq!(natural_cmp("ABC", "abc"), Ordering::Equal);
    }

    #[test]
    fn natural_order_handles_prefix() {
        assert_eq!(natural_cmp("a", "ab"), Ordering::Less);
        assert_eq!(natural_cmp("ab", "a"), Ordering::Greater);
    }

    #[test]
    fn natural_order_leading_zeros() {
        assert_eq!(natural_cmp("file007", "file7"), Ordering::Equal);
    }




    #[test]
    fn arke_state_picks_active_pane_selection() {
        let raw = r#"{"v":1,"windows":[
            {"hwnd":"0x2","active":false,"tabs":[{"active":true,"panes":[
                {"active":true,"location":{"kind":"folder","path":"C:\\Other"},"selection":["C:\\Other\\x.txt"]}]}]},
            {"hwnd":"0x1","active":true,"tabs":[{"active":true,"panes":[
                {"active":false,"location":{"kind":"folder","path":"D:\\Work"},"selection":["D:\\Work\\old.txt"]},
                {"active":true,"location":{"kind":"folder","path":"D:\\Work"},"selection":["D:\\Work\\a.docx","D:\\Work\\b.txt"]}]}]}
        ]}"#;
        let (paths, ok) = super::parse_arke_state(raw);
        assert!(ok);
        assert_eq!(paths, vec!["D:\\Work\\a.docx", "D:\\Work\\b.txt"]);
    }

    #[test]
    fn arke_state_falls_back_to_first_non_empty() {
        let raw = r#"{"v":1,"windows":[{"active":true,"tabs":[{"active":true,"panes":[
            {"active":true,"location":{"kind":"home"},"selection":[]},
            {"active":false,"location":{"kind":"folder","path":"D:\\W"},"selection":["D:\\W\\f.txt"]}]}]}]}"#;
        let (paths, ok) = super::parse_arke_state(raw);
        assert!(ok);
        assert_eq!(paths, vec!["D:\\W\\f.txt"]);
    }

    #[test]
    fn arke_state_error_reply_yields_empty() {
        let raw = r#"{"v":1,"error":{"code":"unavailable","message":"nope"}}"#;
        let (paths, ok) = super::parse_arke_state(raw);
        assert!(!ok);
        assert!(paths.is_empty());
    }
}
