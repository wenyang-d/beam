//! Everything 搜索接入：走官方 IPC（`WM_COPYDATA` + 隐藏消息窗口）。
//!
//! 为什么用 IPC 而不是 `es.exe` 或 HTTP 服务：
//! - `es.exe` 不在官方安装包内，要用户额外下载；而且每敲一个字就是一个进程。
//! - HTTP 服务需要在 Everything 设置里手动开启并固定端口，配置易失效。
//! - IPC 只要求 Everything 在运行：找到 `EVERYTHING_TASKBAR_NOTIFICATION`
//!   隐藏窗口，`SendMessage(WM_COPYDATA)` 发查询，结果以 `WM_COPYDATA`
//!   回到我们自己的隐藏窗口。零额外依赖、无端口、无额外进程。
//!
//! 线程模型（关键）：`SendMessageW` 会**同步**等 Everything 处理，虽然期间会
//! 派发消息，但 Everything 忙的时候 UI 线程仍会被拖住。所以所有 IPC 都在一个
//! **专属工作线程**上做：该线程拥有自己的消息窗口与消息泵，结果通过
//! `PostMessage` 回 UI 线程。UI 线程只发查询、收结果，永不阻塞。
//!
//! 协议来源：Everything SDK `everything_ipc.h`。所有结构体都是 1 字节对齐
//! （`#pragma pack(1)`），这里全部手工按小端拼字节，不依赖 Rust 的内存布局。

use std::sync::mpsc::{Receiver, Sender};
use std::sync::OnceLock;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, PeekMessageW, PostMessageW,
    RegisterClassW, SendMessageW, TranslateMessage, MSG, PM_REMOVE, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_COPYDATA, WM_USER, WNDCLASSW,
};

use crate::win::{pcwstr, to_wide};

/// Everything 的查询入口隐藏窗口类名。
const EVERYTHING_WINDOW: windows::core::PCWSTR =
    windows::core::w!("EVERYTHING_TASKBAR_NOTIFICATION");
/// 工作线程里我们自己的接收窗口类名。
const BEAM_IPC_CLASS: windows::core::PCWSTR = windows::core::w!("BeamEverythingIpc");
/// `EVERYTHING_IPC_COPYDATAQUERYW`
const COPYDATA_QUERY_W: usize = 2;
/// 回包时 Everything 会把这个值塞进 `COPYDATASTRUCT.dwData`。
const REPLY_ID: u32 = 0xB0E7;
/// 每页向 Everything 要多少条（分页粒度）。
///
/// 用 IPC 的 `offset` 字段做增量分页：滚到底部再拉下一页，所以不必一次拿很多。
/// 200 条一页在 24860 条结果（`ext:png`）下约 124 页，足够「一直往下滚」。
const PAGE_SIZE: u32 = 200;
/// 工作线程 → UI 线程：查询结果就绪。
pub const WM_EVERYTHING_REPLY: u32 = WM_USER + 0x51;

/// 一条 Everything 结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// 完整路径（目录项会带尾部反斜杠，这里已规整掉）
    pub path: String,
    /// 文件名（用于展示标题）
    pub name: String,
    /// 是否目录
    pub is_dir: bool,
}

impl Hit {
    /// 展示用标题：文件名；拿不到就退回完整路径。
    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.path
        } else {
            &self.name
        }
    }
}

// ─────────────────────── 结果解析（纯函数，可单测） ───────────────────────

const LIST_HEADER: usize = 28; // 7 × DWORD
const ITEM_SIZE: usize = 12; // flags + filename_offset + path_offset

/// 解析 `EVERYTHING_IPC_LISTW` 二进制块。
///
/// 布局（全部小端，1 字节对齐）：
/// ```text
/// 0..4   totfolders
/// 4..8   totfiles
/// 8..12  totitems
/// 12..16 numfolders
/// 16..20 numfiles
/// 20..24 numitems     ← 实际可用的条数
/// 24..28 offset
/// 28..    items[numitems]：flags(4) filename_offset(4) path_offset(4)
/// 之后是字符串区，用相对块首的字节偏移引用
/// ```
pub fn parse_list(buf: &[u8]) -> Vec<Hit> {
    if buf.len() < LIST_HEADER {
        return Vec::new();
    }
    let numitems = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]) as usize;
    // 防御：numitems 来自外部进程，不能直接拿去分配/索引
    let max_by_len = (buf.len() - LIST_HEADER) / ITEM_SIZE;
    let numitems = numitems.min(max_by_len);

    let mut out = Vec::with_capacity(numitems);
    for i in 0..numitems {
        let base = LIST_HEADER + i * ITEM_SIZE;
        let flags = u32::from_le_bytes([buf[base], buf[base + 1], buf[base + 2], buf[base + 3]]);
        let name_off = u32::from_le_bytes([
            buf[base + 4],
            buf[base + 5],
            buf[base + 6],
            buf[base + 7],
        ]) as usize;
        let path_off = u32::from_le_bytes([
            buf[base + 8],
            buf[base + 9],
            buf[base + 10],
            buf[base + 11],
        ]) as usize;

        let name = read_wide_at(buf, name_off).unwrap_or_default();
        let dir = read_wide_at(buf, path_off).unwrap_or_default();
        // Everything 的目录 path 带尾部反斜杠（`D:\`、`C:\a\`），
        // 全部去掉再拼，否则会出现 `D:\\Docs` 这种双斜杠。
        // 去掉后若是纯盘符（`D:`）或 UNC 根，靠下面的 push('\\') 补上分隔符。
        let dir_trimmed = dir.trim_end_matches('\\');
        let base = if dir_trimmed.is_empty() { dir.as_str() } else { dir_trimmed };
        let path = if base.is_empty() {
            name.clone()
        } else if name.is_empty() {
            base.to_string()
        } else if base.ends_with('\\') {
            format!("{}{}", base, name) // UNC 根 `\\server\share\` 已带分隔符
        } else if base.ends_with(':') {
            format!("{}\\{}", base, name) // 纯盘符 `D:` 要补 `\`
        } else {
            format!("{}\\{}", base, name)
        };
        if path.is_empty() {
            continue;
        }
        out.push(Hit {
            path,
            name,
            is_dir: flags & 1 != 0, // EVERYTHING_IPC_ITEMFLAG_FOLDER
        });
    }
    out
}

/// 读 `EVERYTHING_IPC_LISTW.totitems`（偏移 8..12），用于判断还有没有下一页。
pub fn parse_total(buf: &[u8]) -> u32 {
    if buf.len() < 12 {
        return 0;
    }
    u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]])
}

/// 从 `off` 处读一个以 NUL 结尾的 UTF-16LE 字符串。
fn read_wide_at(buf: &[u8], off: usize) -> Option<String> {
    if off == 0 || off >= buf.len() {
        return None;
    }
    let mut units: Vec<u16> = Vec::new();
    let mut p = off;
    while p + 1 < buf.len() {
        let u = u16::from_le_bytes([buf[p], buf[p + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        p += 2;
    }
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

/// `EVERYTHING_IPC_QUERYW` 头部长度：**只有 5 个 DWORD**。
///
/// ⚠️ 这里踩过一次大坑：多写一个 `request_flags` 字段会让 Everything 把
/// 字符串起始位置读早 4 字节 → 查询串变成空串 → **空串匹配全部索引**，
/// 返回一堆与关键词无关的条目。改这个常量前先对着 SDK 头文件数一遍。
const QUERY_HEADER: usize = 20;

/// 拼 `EVERYTHING_IPC_QUERYW` 报文（1 字节对齐：5 × DWORD + UTF-16 串 + NUL）。
fn build_query(reply_hwnd: HWND, q: &str, offset: u32, limit: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(QUERY_HEADER + q.len() * 2 + 2);
    // 注释说明：x64 上窗口句柄也只需存 32 位
    v.extend_from_slice(&((reply_hwnd.0 as usize as u32).to_le_bytes())); // reply_hwnd
    v.extend_from_slice(&REPLY_ID.to_le_bytes()); // reply_copydata_message
    v.extend_from_slice(&0u32.to_le_bytes()); // search_flags
    v.extend_from_slice(&offset.to_le_bytes()); // offset：分页起点
    v.extend_from_slice(&limit.to_le_bytes()); // max_results
    debug_assert_eq!(v.len(), QUERY_HEADER);
    for u in q.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v.extend_from_slice(&0u16.to_le_bytes());
    v
}

// ─────────────────────── 工作线程 ───────────────────────

/// 查询请求：把结果投回 `ui` 窗口，附带 `token` 用于丢弃过期回包。
struct Job {
    query: String,
    /// 分页起点：0 表示首页，之后按已加载条数递增。
    offset: u32,
    /// UI 线程的主窗口句柄。存 isize 而不是 HWND：
    /// HWND 内含裸指针，不实现 Send，跨线程传递要显式转成整数。
    ui: isize,
    token: u64,
    /// true = 追加到现有列表末尾；false = 替换（首页/输入变化）
    append: bool,
}

struct Worker {
    tx: Sender<Job>,
}

fn worker() -> &'static Worker {
    static W: OnceLock<Worker> = OnceLock::new();
    W.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("beam-everything".to_string())
            .spawn(move || worker_main(rx))
            .ok();
        Worker { tx }
    })
}

/// 工作线程主循环：建一次接收窗口，然后串行处理查询。
fn worker_main(rx: Receiver<Job>) {
    let Some(mine) = create_reply_window() else {
        crate::win::log_line("[everything] 无法创建 IPC 接收窗口，Everything 接入不可用");
        return;
    };
    SLOT.with(|s| *s.borrow_mut() = None);

    while let Ok(job) = rx.recv() {
        // 丢弃积压的旧请求：用户连打键盘时只查最后一次
        let mut job = job;
        while let Ok(newer) = rx.try_recv() {
            job = newer;
        }
        let ui = HWND(job.ui as *mut _);
        let reply = run_query(mine, &job);
        // 把结果所有权交给 UI 线程，由它用 WM_EVERYTHING_REPLY 取走。
        let boxed = Box::new(reply);
        let raw = Box::into_raw(boxed);
        unsafe {
            if PostMessageW(ui, WM_EVERYTHING_REPLY, WPARAM(raw as usize), LPARAM(0)).is_err()
            {
                // 投递失败：自己回收，避免泄漏
                drop(Box::from_raw(raw));
            }
        }
    }
}

/// 回给 UI 线程的载荷。指针由 UI 线程通过 `take_reply` 消费一次。
pub struct Reply {
    pub token: u64,
    pub hits: Vec<Hit>,
    /// 本批的起点，用于断言拼接顺序
    pub offset: u32,
    /// true = 追加；false = 替换
    pub append: bool,
    /// Everything 报的总条数（totitems），用于判断「还有没有下一页」
    pub total: u32,
}

/// 消费 `WM_EVERYTHING_REPLY` 的 wparam。调用方必须恰好调用一次。
///
/// # Safety
/// `raw` 必须是本模块 `PostMessageW` 投递的合法 `Box<Reply>` 指针。
pub unsafe fn take_reply(raw: usize) -> Option<Reply> {
    if raw == 0 {
        return None;
    }
    Some(*Box::from_raw(raw as *mut Reply))
}

/// 一次回包：结果列表 + Everything 报的总条数。
struct ListReply {
    hits: Vec<Hit>,
    total: u32,
}

thread_local! {
    /// `WM_COPYDATA` 回调把结果放这里，`run_query` 取走。
    static SLOT: std::cell::RefCell<Option<ListReply>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn ipc_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if cds.dwData == REPLY_ID as usize && !cds.lpData.is_null() && cds.cbData > 0 {
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let hits = parse_list(bytes);
            let total = parse_total(bytes);
            SLOT.with(|s| *s.borrow_mut() = Some(ListReply { hits, total }));
            return LRESULT(1); // 必须返回 TRUE，否则 Everything 认为投递失败
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// 在工作线程上创建一个只收消息的隐藏窗口（`HWND_MESSAGE`）。
fn create_reply_window() -> Option<HWND> {
    unsafe {
        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
        let hinst = HINSTANCE(hinst.0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(ipc_wnd_proc),
            hInstance: hinst,
            lpszClassName: BEAM_IPC_CLASS,
            ..Default::default()
        };
        // 已注册过时返回 0，不算错误
        let _ = RegisterClassW(&wc);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            BEAM_IPC_CLASS,
            windows::core::w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            // HWND_MESSAGE(-3)：消息专用窗口，不显示、不进任务栏
            HWND(-3i32 as *mut _),
            None,
            hinst,
            None,
        )
        .ok()?;
        Some(h)
    }
}

/// 把用户输入翻译成 Everything 查询串。
///
/// 历史包袱（每一条都是实测换来的，改动前先读）：
/// - 裸查 `py`：Everything 默认**全路径**匹配，`C:\...\Lib\__pycache__`
///   全被捞出来，真正的 `py.exe` 被挤出结果窗口。
/// - `file:py`：只匹配文件名，但仍是「包含」，`__about__.py` / `__init__.py`
///   之类占满结果，顺序还是 Everything 的字母序。
/// - `file:py*`：文件名**前缀**匹配，噪音全排除 —— 但对 `.pdf` 是灾难：
///   `.pdf` 是**后缀**，`file:.pdf*` 等于「文件名以 .pdf 开头」，必然 0 结果。
/// - ⚠️ `file:` 修饰符**只匹配文件、把文件夹全过滤掉**（实测 totfolders=0）。
///   用户在 Everything 里裸查 `beam` 能看到 24 个目录，Beam 里却一个都没有。
///   要「只匹配名称 + 含文件夹」得用 `nopath:`（实测 totfolders=24, totfiles=68，
///   且不含路径命中噪音）。
///
/// 所以按输入形状分流，不要无脑加 `*`、也不要用 `file:`：
/// - 形如 `.pdf`（以点开头的扩展名）→ `ext:pdf`
/// - 其余 → `nopath:<关键词>*`（名称前缀，文件夹也命中）
pub fn build_query_string(input: &str) -> Option<String> {
    let q = input.trim();
    if q.is_empty() || q.len() > 512 {
        return None;
    }
    // Everything 的修饰符本身以 `:` 分隔；用户已经在写 Everything 语法时原样放行，
    // 不要二次加工（例如 `ext:pdf`、`parent:D:\x` 这类高级用法）。
    if q.contains(':') {
        return Some(q.to_string());
    }
    // `.pdf` / `.tar` → 按扩展名查
    if let Some(ext) = q.strip_prefix('.') {
        let ext = ext.trim();
        if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Some(format!("ext:{}", ext));
        }
    }
    Some(format!("nopath:{}*", q))
}

/// 在工作线程上执行一次查询（允许阻塞，最多 600ms）。
fn run_query(mine: HWND, job: &Job) -> Reply {
    let mut reply = Reply {
        token: job.token,
        hits: Vec::new(),
        offset: job.offset,
        append: job.append,
        total: 0,
    };
    let Some(ev) = find_everything() else {
        return reply;
    };
    let Some(q) = build_query_string(&job.query) else {
        return reply;
    };
    let payload = build_query(mine, &q, job.offset, PAGE_SIZE);
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_QUERY_W,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut _,
    };

    SLOT.with(|s| *s.borrow_mut() = None);
    let ok = unsafe {
        SendMessageW(
            ev,
            WM_COPYDATA,
            WPARAM(mine.0 as usize),
            LPARAM(&cds as *const _ as isize),
        )
    };
    if ok.0 == 0 {
        crate::win::log_line("[everything] 查询被拒绝（Everything 版本过旧？）");
        return reply;
    }

    // 结果以消息形式回到本线程队列；抽干队列直到拿到或超时。
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
    loop {
        let got = SLOT.with(|s| s.borrow_mut().take());
        if let Some(list) = got {
            reply.hits = list.hits;
            reply.total = list.total;
            return reply;
        }
        if std::time::Instant::now() >= deadline {
            crate::win::log_line("[everything] 等待结果超时");
            return reply;
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, mine, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

// ─────────────────────── 对外接口 ───────────────────────

fn find_everything() -> Option<HWND> {
    unsafe { FindWindowW(EVERYTHING_WINDOW, None).ok() }
}

/// Everything 是否在运行（IPC 通道是否可用）。
pub fn is_running() -> bool {
    find_everything().is_some_and(|h| !h.0.is_null())
}

/// 异步发起一次查询。结果异步回到 `ui` 窗口的 `WM_EVERYTHING_REPLY`，
/// wparam 是 `Box<Reply>` 指针，用 `take_reply` 消费。
/// `token` 用来丢弃过期回包（用户又敲了字）。
pub fn query_async(ui: HWND, token: u64, q: &str) {
    query_page(ui, token, q, 0, false);
}

/// 拉一页结果。`offset=0` + `append=false` 是首页（替换列表）；
/// `offset>0` + `append=true` 是翻页（追加到末尾）。
pub fn query_page(ui: HWND, token: u64, q: &str, offset: u32, append: bool) {
    let q = q.trim();
    if q.is_empty() || q.len() > 512 || ui.0.is_null() {
        return;
    }
    let _ = worker().tx.send(Job {
        query: q.to_string(),
        offset,
        ui: ui.0 as isize,
        token,
        append,
    });
}

/// 「未运行就拉起」：按配置路径静默启动 Everything（它自带托盘化）。
pub fn launch(path: &str) -> Result<(), String> {
    let p = crate::fsutil::expand_env(path.trim());
    if !crate::fsutil::path_exists(&p) {
        return Err(format!("找不到 Everything：{}", p));
    }
    unsafe {
        use windows::core::w;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
        let target = to_wide(&p);
        let code = ShellExecuteW(HWND::default(), w!("open"), pcwstr(&target), None, None, SW_HIDE);
        if code.0 as isize > 32 {
            Ok(())
        } else {
            Err(format!("启动 Everything 失败（代码 {}）", code.0 as isize))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手工拼一个 LISTW 块：2 个文件 + 1 个目录，验证偏移解析与路径拼接。
    fn sample_list() -> Vec<u8> {
        let names = ["a.exe", "b.txt", "Docs"];
        let paths = ["C:\\Tools", "C:\\Tools", "D:\\"]; // 目录带尾反斜杠
        let items = names.len();
        let mut buf = vec![0u8; LIST_HEADER + items * ITEM_SIZE];

        // totfolders=1 totfiles=2 totitems=3 numfolders=1 numfiles=2 numitems=3 offset=0
        let hdr = [1u32, 2, 3, 1, 2, 3, 0];
        for (i, v) in hdr.iter().enumerate() {
            buf[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }

        // 字符串区紧跟在 item 数组之后
        let base_off = buf.len();
        let mut str_area: Vec<u8> = Vec::new();
        let mut push_str = |s: &str, area: &mut Vec<u8>| -> u32 {
            let off = (base_off + area.len()) as u32;
            for u in s.encode_utf16() {
                area.extend_from_slice(&u.to_le_bytes());
            }
            area.extend_from_slice(&0u16.to_le_bytes());
            off
        };

        let mut offsets = Vec::new();
        for i in 0..items {
            let no = push_str(names[i], &mut str_area);
            let po = push_str(paths[i], &mut str_area);
            offsets.push((no, po));
        }

        for i in 0..items {
            let b = LIST_HEADER + i * ITEM_SIZE;
            let flags: u32 = if i == 2 { 1 } else { 0 };
            buf[b..b + 4].copy_from_slice(&flags.to_le_bytes());
            buf[b + 4..b + 8].copy_from_slice(&offsets[i].0.to_le_bytes());
            buf[b + 8..b + 12].copy_from_slice(&offsets[i].1.to_le_bytes());
        }
        buf.extend_from_slice(&str_area);
        buf
    }

    #[test]
    fn parses_files_and_dirs() {
        let hits = parse_list(&sample_list());
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].path, "C:\\Tools\\a.exe");
        assert_eq!(hits[0].name, "a.exe");
        assert!(!hits[0].is_dir);
        // 目录：`D:\` 的尾反斜杠被规整，拼接不产生 `D:\\Docs`
        assert_eq!(hits[2].path, "D:\\Docs");
        assert!(hits[2].is_dir);
    }

    /// 截断/垃圾数据不能 panic（numitems 是外部可控值）。
    #[test]
    fn rejects_truncated_buffer() {
        assert!(parse_list(&[]).is_empty());
        assert!(parse_list(&[0u8; 10]).is_empty());
        let mut buf = vec![0u8; LIST_HEADER];
        // 谎报 10000 条，但缓冲区里一条都没有
        buf[20..24].copy_from_slice(&10000u32.to_le_bytes());
        assert!(parse_list(&buf).is_empty());
    }

    /// 偏移越界不得 panic。
    #[test]
    fn rejects_out_of_range_offsets() {
        let mut buf = vec![0u8; LIST_HEADER + ITEM_SIZE];
        buf[20..24].copy_from_slice(&1u32.to_le_bytes());
        buf[LIST_HEADER + 4..LIST_HEADER + 8].copy_from_slice(&999_999u32.to_le_bytes());
        buf[LIST_HEADER + 8..LIST_HEADER + 12].copy_from_slice(&999_999u32.to_le_bytes());
        assert!(parse_list(&buf).is_empty());
    }

    /// 报文头部是 5 个 DWORD + NUL 结尾的 UTF-16 查询串。
    /// 多一个 DWORD 就会让查询串整体错位 4 字节（曾经真的发生过）。
    #[test]
    fn builds_query_payload() {
        let v = build_query(HWND(std::ptr::null_mut()), "abc", 0, 50);
        assert_eq!(QUERY_HEADER, 20);
        assert_eq!(&v[0..4], &0u32.to_le_bytes()); // 空句柄
        assert_eq!(&v[4..8], &REPLY_ID.to_le_bytes());
        assert_eq!(&v[12..16], &0u32.to_le_bytes()); // offset
        assert_eq!(&v[16..20], &50u32.to_le_bytes()); // max_results
        // 查询串必须紧接在 20 字节头部之后
        assert_eq!(&v[20..26], &[b'a', 0, b'b', 0, b'c', 0]);
        assert_eq!(&v[26..28], &[0, 0]); // 终止符
    }

    /// 标题在文件名为空时退回路径。
    #[test]
    fn hit_title_falls_back_to_path() {
        let h = Hit {
            path: "C:\\x".into(),
            name: String::new(),
            is_dir: false,
        };
        assert_eq!(h.title(), "C:\\x");
    }
}

#[cfg(test)]
mod query_string_tests {
    use super::*;

    /// 普通关键词走**名称**前缀匹配（压制 __pycache__ 一类路径噪音），
    /// 且必须用 `nopath:` 而不是 `file:` —— 后者会把文件夹全过滤掉。
    #[test]
    fn plain_keyword_uses_name_prefix() {
        assert_eq!(build_query_string("py").unwrap(), "nopath:py*");
        assert_eq!(build_query_string("beam").unwrap(), "nopath:beam*");
    }

    /// 回归：查询串不得含 `file:` 修饰符（它会排除文件夹）。
    #[test]
    fn query_includes_folders() {
        for q in ["py", "beam", ".pdf", "."] {
            let s = build_query_string(q).unwrap();
            assert!(!s.contains("file:"), "{q} -> {s} 会把文件夹过滤掉");
        }
    }

    /// `.pdf` 这类以点开头的输入必须翻成 ext:，不能加 `*`。
    /// 曾经的 bug：`file:.pdf*` 意思是「文件名以 .pdf 开头」，必然 0 结果。
    #[test]
    fn dot_extension_uses_ext_modifier() {
        assert_eq!(build_query_string(".pdf").unwrap(), "ext:pdf");
        assert_eq!(build_query_string(".exe").unwrap(), "ext:exe");
        assert_eq!(build_query_string("  .md  ").unwrap(), "ext:md");
    }

    /// 用户已经在写 Everything 语法时原样放行，不二次加工。
    #[test]
    fn advanced_syntax_passthrough() {
        assert_eq!(build_query_string("ext:pdf").unwrap(), "ext:pdf");
        assert_eq!(
            build_query_string("parent:D:\\proj").unwrap(),
            "parent:D:\\proj"
        );
    }

    /// 空输入、过长输入返回 None。
    #[test]
    fn rejects_empty_and_too_long() {
        assert!(build_query_string("").is_none());
        assert!(build_query_string("   ").is_none());
        assert!(build_query_string(&"a".repeat(513)).is_none());
    }

    /// 孤立的 `.` 或含非字母数字的「扩展名」不当作 ext 处理。
    #[test]
    fn dot_without_extension_falls_back() {
        assert_eq!(build_query_string(".").unwrap(), "nopath:.*");
        assert_eq!(build_query_string(".a b").unwrap(), "nopath:.a b*");
    }
}

#[cfg(test)]
mod paging_tests {
    use super::*;

    /// 报文里的 offset 字段必须落在正确位置（字节 12..16）。
    #[test]
    fn query_carries_offset() {
        let v = build_query(HWND(std::ptr::null_mut()), "q", 400, 200);
        assert_eq!(&v[12..16], &400u32.to_le_bytes(), "offset 位置不对");
        assert_eq!(&v[16..20], &200u32.to_le_bytes(), "max_results 位置不对");
        // 查询串仍紧跟在 20 字节头部之后
        assert_eq!(&v[20..24], &[b'q', 0, 0, 0]);
    }

    /// totitems 在头部偏移 8..12，用于判断还有没有下一页。
    #[test]
    fn parse_total_reads_totitems() {
        let mut buf = vec![0u8; 28];
        buf[8..12].copy_from_slice(&24860u32.to_le_bytes());
        assert_eq!(parse_total(&buf), 24860);
        // 截断缓冲不得 panic
        assert_eq!(parse_total(&[]), 0);
        assert_eq!(parse_total(&[0u8; 4]), 0);
    }

    /// PAGE_SIZE 是分页粒度，必须 > 0 且不太大（响应体走 WM_COPYDATA）。
    #[test]
    fn page_size_is_sane() {
        assert!(PAGE_SIZE > 0 && PAGE_SIZE <= 1000, "PAGE_SIZE={}", PAGE_SIZE);
    }
}
