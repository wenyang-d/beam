//! 窗口与绘制：无边框圆角、黑白皮肤、可调透明度、GDI+ 自绘。
//!
//! 用 GDI+ 而非 Direct2D：内存目标 <15MB，绘制内容只是圆角矩形 + 文本 + 色块，
//! GDI+ 更轻。GDI+ API 通过 `windows` crate 的 `Win32_Graphics_GdiPlus` feature 直接绑定。

use std::mem::size_of;
use std::ptr::null_mut;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_1, VK_9, VK_BACK, VK_C, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{SetWindowTheme, EM_GETSEL, EM_SETCUEBANNER, EM_SETSEL};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::Graphics::GdiPlus::{
    FillModeAlternate, FontStyleBold, FontStyleRegular, GdiplusShutdown,
    GdiplusStartup, GdiplusStartupInput, GdiplusStartupOutput, GpBrush, GpFont, GpFontFamily,
    GpGraphics, GpPath, GpPen, GpSolidFill, GpStringFormat, RectF, SmoothingModeAntiAlias, Status, StringAlignment,
    StringFormatFlagsNoWrap, StringTrimmingEllipsisCharacter,
    TextRenderingHintClearTypeGridFit, UnitPixel, UnitPoint, GdipAddPathArc,
    GdipAddPathLine, GdipClosePathFigure, GdipCreateFont, GdipCreateFontFamilyFromName,
    GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill,
    GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont, GdipDeleteFontFamily,
    GdipDeleteGraphics, GdipDeletePath, GdipDeletePen, GdipDeleteStringFormat, GdipDrawPath,
    GdipDrawString, GdipFillPath, GdipFillRectangle, GdipSetSmoothingMode,
    GdipSetStringFormatAlign, GdipSetStringFormatTrimming, GdipSetTextRenderingHint,
    GdipSetClipRectI, GdipResetClip, CombineModeReplace,
};
/// GDI+ 的 `Ok` 常量被 glob 导入后与 `Result::Ok` 冲突，这里起个别名。
#[allow(non_upper_case_globals)]
const GdiplusStatusOk: Status = Status(0i32);
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::win::{pcwstr, to_wide};

// ───────────────────────── 主题 ─────────────────────────

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: COLORREF,
    pub fg: COLORREF,
    pub sub: COLORREF,
    pub sel_bg: COLORREF,
    pub sel_fg: COLORREF,
    pub border: COLORREF,
    pub accent: COLORREF,
    pub tag: COLORREF,
}

// COLORREF 是 0x00BBGGRR
pub const DARK: Palette = Palette {
    bg: COLORREF(0x0017_17_17),
    fg: COLORREF(0x00F5_F5_F5),
    sub: COLORREF(0x009A_9A_9A),
    sel_bg: COLORREF(0x002A_2A_2A),
    sel_fg: COLORREF(0x00FF_FF_FF),
    // 直角方案下边框只用来在深色桌面上区分窗口边界，不需要高对比度
    // （高对比会变成一圈显眼的「框线」，反而难看）。
    // 0x2E 与 bg(0x17) 差 23，刚好够分辨又不抢眼。
    border: COLORREF(0x002E_2E_2E),
    accent: COLORREF(0x00FF_8D_4C), // GDI+ 里显示为暖橙
    tag: COLORREF(0x006E_6E_6E),
};

pub const LIGHT: Palette = Palette {
    bg: COLORREF(0x00FF_FF_FF),
    fg: COLORREF(0x0011_11_11),
    sub: COLORREF(0x008A_8A_8A),
    sel_bg: COLORREF(0x00F0_F0_F0),
    sel_fg: COLORREF(0x0000_00_00),
    border: COLORREF(0x00E0_E0_E0),
    accent: COLORREF(0x00FF_6D_1A),
    tag: COLORREF(0x00A0_A0_A0),
};

pub fn palette(theme: &str) -> &'static Palette {
    if theme == "light" {
        &LIGHT
    } else {
        &DARK
    }
}

/// COLORREF → GDI+ ARGB
/// COLORREF（BGR）→ GDI+ 的 ARGB。
///
/// `COLORREF` 的内存布局是 `0x00BBGGRR`（低字节 R），
/// GDI+ 要的是 `0xAARRGGBB`（高字节 B）。这个转换必须成对使用，
/// 否则会出现「铺底用的是 A 色、抠色找的是 B 色」这种对不上的 bug。
fn argb(c: COLORREF, a: u32) -> u32 {
    let r = (c.0 & 0xFF) << 16;
    let g = c.0 & 0xFF00;
    let b = (c.0 >> 16) & 0xFF;
    (a << 24) | r | g | b
}

// ───────────────────────── 度量（逻辑像素 → 物理像素） ─────────────────────────

pub const PAD: i32 = 14;
pub const INPUT_H: i32 = 46;
pub const ROW_H: i32 = 34;
/// 选中行额外展开的高度（用来完整显示路径）
pub const SEL_EXTRA_H: i32 = 20;
pub const RADIUS: i32 = 8;
/// 底部拖动条高度（用于移动窗口，无视觉元素）
pub const DRAGBAR_H: i32 = 10;

#[derive(Clone, Copy)]
pub struct Metrics {
    pub scale: f32,
    pub width: i32,
    pub input_h: i32,
    pub row_h: i32,
    pub pad: i32,
    pub radius: i32,
    pub font: i32,
    pub font_sub: i32,
    pub font_tag: i32,
    /// 选中行额外高度
    pub sel_extra_h: i32,
    /// 底部拖动条高度
    pub dragbar_h: i32,
}

impl Metrics {
    pub fn new(cfg: &crate::config::Config, scale: f32) -> Self {
        let r = |v: i32| (v as f32 * scale).round() as i32;
        Self {
            scale,
            width: r(cfg.width),
            input_h: r(INPUT_H),
            row_h: r(ROW_H),
            pad: r(PAD),
            radius: r(RADIUS),
            font: r(cfg.font_size),
            font_sub: r((cfg.font_size - 2).max(8)),
            font_tag: r((cfg.font_size - 4).max(7)),
            sel_extra_h: r(SEL_EXTRA_H),
            dragbar_h: r(DRAGBAR_H),
        }
    }
}

// ───────────────────────── GDI+ 生命周期 ─────────────────────────

pub struct GdiplusGuard {
    token: usize,
}

impl GdiplusGuard {
    pub fn init() -> Self {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: BOOL(0),
            SuppressExternalCodecs: BOOL(0),
        };
        let mut output = GdiplusStartupOutput::default();
        let mut token: usize = 0;
        let st = unsafe { GdiplusStartup(&mut token, &input, &mut output) };
        assert!(st == GdiplusStatusOk, "GdiplusStartup 失败: {:?}", st);
        Self { token }
    }
}

impl Drop for GdiplusGuard {
    fn drop(&mut self) {
        unsafe {
            GdiplusShutdown(self.token);
        }
    }
}

/// 绘制资源：字体 + 字符串格式。进程级创建一次。
pub struct Assets {
    family: *mut GpFontFamily,
    main: *mut GpFont,
    sub: *mut GpFont,
    tag: *mut GpFont,
    input: *mut GpFont,
    fmt_left: *mut GpStringFormat,
    fmt_right: *mut GpStringFormat,
    /// 允许换行、不省略 —— 给选中行完整路径用
    fmt_wrap: *mut GpStringFormat,
}

impl Assets {
    unsafe fn new(m: &Metrics) -> Self {
        let name = to_wide("Microsoft YaHei UI");
        let mut family: *mut GpFontFamily = null_mut();
        let st = GdipCreateFontFamilyFromName(pcwstr(&name), null_mut(), &mut family);
        if st != GdiplusStatusOk || family.is_null() {
            let alt = to_wide("Segoe UI");
            let st2 = GdipCreateFontFamilyFromName(pcwstr(&alt), null_mut(), &mut family);
            assert!(st2 == GdiplusStatusOk, "无法创建字体家族");
        }
        // GDI+ 里传 Point 单位时，emSize 是「点」；像素 → 点需乘 72/96。
        let mk = |px: i32, bold: bool| -> *mut GpFont {
            let mut font: *mut GpFont = null_mut();
            let pt = px as f32 * 72.0 / 96.0;
            let style = if bold { FontStyleBold.0 } else { FontStyleRegular.0 };
            let _ = GdipCreateFont(family, pt, style, UnitPoint, &mut font);
            font
        };
        let mk_fmt = |align: i32| -> *mut GpStringFormat {
            let mut f: *mut GpStringFormat = null_mut();
            // NoWrap：避免长文本换行后被固定行高裁掉
            let _ = GdipCreateStringFormat(StringFormatFlagsNoWrap.0, 0u16, &mut f);
            if !f.is_null() {
                let _ = GdipSetStringFormatAlign(f, StringAlignment(align));
                let _ = GdipSetStringFormatTrimming(f, StringTrimmingEllipsisCharacter);
            }
            f
        };
        // 换行版：flags=0 表示允许自动换行，不设 trimming（不省略）
        let mk_wrap = || -> *mut GpStringFormat {
            let mut f: *mut GpStringFormat = null_mut();
            let _ = GdipCreateStringFormat(0, 0u16, &mut f);
            if !f.is_null() {
                let _ = GdipSetStringFormatAlign(f, StringAlignment(0)); // Near
            }
            f
        };
        Self {
            family,
            main: mk(m.font, false),
            sub: mk(m.font_sub, false),
            tag: mk(m.font_tag, false),
            input: mk(m.font + 2, false),
            fmt_left: mk_fmt(0),  // Near
            fmt_right: mk_fmt(2), // Far
            fmt_wrap: mk_wrap(),
        }
    }

    unsafe fn free(&self) {
        for f in [self.main, self.sub, self.tag, self.input] {
            if !f.is_null() {
                let _ = GdipDeleteFont(f);
            }
        }
        for f in [self.fmt_left, self.fmt_right, self.fmt_wrap] {
            if !f.is_null() {
                let _ = GdipDeleteStringFormat(f);
            }
        }
        if !self.family.is_null() {
            let _ = GdipDeleteFontFamily(self.family);
        }
    }

    fn font_main(&self) -> *const GpFont { self.main }
    fn font_sub(&self) -> *const GpFont { self.sub }
    fn font_tag(&self) -> *const GpFont { self.tag }
    fn font_input(&self) -> *const GpFont { self.input }
    fn fl(&self) -> *const GpStringFormat { self.fmt_left }
    fn fr(&self) -> *const GpStringFormat { self.fmt_right }
    fn fw(&self) -> *const GpStringFormat { self.fmt_wrap }
}

// ───────────────────────── 状态 ─────────────────────────

pub struct State {
    pub cfg: crate::config::Config,
    pub apps: crate::apps::AppIndex,
    pub input: String,
    /// 光标，按 UTF-16 code unit 计
    pub caret: usize,
    pub items: Vec<crate::model::Item>,
    pub sel: usize,
    /// 列表视口的第一行索引（滚动位置）
    pub scroll: usize,
    /// Everything 异步查询的世代号；回包 token 不匹配就丢弃
    pub everything_token: u64,
    /// 已从 Everything 加载多少条（下一页的 offset）
    pub ev_loaded: u32,
    /// Everything 报的总条数
    pub ev_total: u32,
    /// 是否已有一页在飞行中（防止滚到底连发多次请求）
    pub ev_loading: bool,
    pub visible: bool,
    pub toast: Option<String>,
    pub metrics: Metrics,
    pub scale: f32,
    pub assets: Option<Assets>,
    /// 本窗口句柄（供后台线程 PostMessage 用）
    pub hwnd: HWND,
    /// 原生 EDIT 子窗口。文本编辑（光标闪烁、选区、退格、输入法）全交给系统。
    pub edit: HWND,
    pub edit_font: HFONT,
}

impl State {
    pub fn new(cfg: crate::config::Config, apps: crate::apps::AppIndex, scale: f32) -> Self {
        let metrics = Metrics::new(&cfg, scale);
        Self {
            cfg,
            apps,
            input: String::new(),
            caret: 0,
            items: Vec::new(),
            sel: 0,
            scroll: 0,
            everything_token: 0,
            ev_loaded: 0,
            ev_total: 0,
            ev_loading: false,
            visible: false,
            toast: None,
            metrics,
            scale,
            assets: None,
            hwnd: HWND::default(),
            edit: HWND::default(),
            edit_font: HFONT::default(),
        }
    }

    pub fn refresh_items(&mut self) {
        self.items = crate::model::build_items(&self.cfg, &self.apps, &self.input);
        if self.sel >= self.items.len() {
            self.sel = self.items.len().saturating_sub(1);
        }
        self.ensure_sel_visible();
    }

    /// 一页显示多少行候选（窗口列表区高度按它算）。
    pub fn page_rows(&self) -> usize {
        self.cfg.max_results.max(1)
    }

    /// 列表区高度 = **视口内所有行的实际高度之和**。
    ///
    /// 曾经这里用的是「行数 × 行高 + 固定预留最坏情况（3 行路径）」。
    /// 但选中行路径常常只有一行，固定预留就会在列表底部留下两行空白
    /// （56px 预留 vs 20px 实际，差额 36px = 2 行）。
    ///
    /// 现在直接累加 `row_height`，和 `paint` / `row_top` 完全同一套口径，
    /// 不再有任何「预留」概念，自然也不会留白。
    /// 代价：选中行路径行数变化时窗口高度会变 —— 由调用方 `resize_for_content` 处理。
    pub fn list_height(&self) -> i32 {
        if self.items.is_empty() {
            return self.m().row_h;
        }
        let (from, to) = (self.scroll, self.scroll_end());
        if from >= to {
            return self.m().row_h;
        }
        (from..to).map(|i| self.row_height(i)).sum()
    }

    /// 视口末尾（不含）。
    pub fn scroll_end(&self) -> usize {
        (self.scroll + self.page_rows()).min(self.items.len())
    }

    /// 保证选中行落在视口内（选中驱动翻页）。
    pub fn ensure_sel_visible(&mut self) {
        if self.items.is_empty() {
            self.scroll = 0;
            return;
        }
        let page = self.page_rows();
        if self.sel < self.scroll {
            self.scroll = self.sel;
        }
        while self.sel >= self.scroll + page {
            self.scroll += 1;
        }
        let max_scroll = self.items.len().saturating_sub(page);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
    }

    /// 滚动 N 行（正数向下）。选中行不跟着动，除非被滚出视口。
    pub fn scroll_by(&mut self, delta: i32) {
        if self.items.len() <= self.page_rows() {
            self.scroll = 0;
            return;
        }
        let max_scroll = self.items.len().saturating_sub(self.page_rows()) as i32;
        let target = (self.scroll as i32 + delta).clamp(0, max_scroll) as usize;
        self.scroll = target;
        // 选中行被滚出视口时拉回来，避免看不到高亮
        if self.sel < self.scroll {
            self.sel = self.scroll;
        } else if self.sel >= self.scroll + self.page_rows() {
            self.sel = self.scroll + self.page_rows() - 1;
        }
    }

    /// 视口是否已滚到底（最后一行可见）。
    pub fn at_bottom(&self) -> bool {
        self.items.is_empty() || self.scroll + self.page_rows() >= self.items.len()
    }

    pub fn m(&self) -> &Metrics {
        &self.metrics
    }

    /// 第 i 行的高度：选中行多出一条路径行。
    /// 选中行路径换行后的行数（1..=3）。用确定性估算，布局阶段即可用，
    /// 不需要 HDC/Graphics，保证 resize 与 paint 得到同一个结果。
    pub fn path_lines(&self, i: usize) -> i32 {
        let Some(it) = self.items.get(i) else {
            return 1;
        };
        if i != self.sel || it.subtitle.is_empty() {
            return 1;
        }
        let m = self.m();
        let mid = m.pad + (12.0 * m.scale) as i32;
        let tag_w = (58.0 * m.scale) as i32;
        let content_w = (m.width - m.pad - tag_w - mid).max(40) as f32;

        // 路径以 ASCII 为主：CJK 按 2 倍宽算
        let avg = (m.font_sub as f32 * 0.55).max(4.0);
        let mut units = 0.0f32;
        for ch in it.subtitle.chars() {
            units += if (ch as u32) < 0x2E80 { 1.0 } else { 2.0 };
        }
        let per_line = (content_w / avg).max(4.0);
        ((units / per_line).ceil() as i32).clamp(1, 3)
    }

    pub fn row_height(&self, i: usize) -> i32 {
        let m = self.m();
        if i == self.sel {
            let lines = self.path_lines(i);
            // 第一行用 row_h，其余每行加一个子行高
            let line_h = m.font_sub + 6;
            m.row_h + m.sel_extra_h + (lines - 1).max(0) * line_h
        } else {
            m.row_h
        }
    }

    /// 第 i 行的顶部 y 坐标（相对客户区，已扣除滚动偏移）。行高随选中项变化，必须累加。
    pub fn row_top(&self, i: usize) -> i32 {
        let m = self.m();
        let mut y = m.input_h;
        for k in self.scroll..i.min(self.items.len()) {
            y += self.row_height(k);
        }
        y
    }

    pub fn total_height(&self) -> i32 {
        let m = self.m();
        if self.items.is_empty() {
            return m.input_h + m.row_h + m.pad + m.dragbar_h;
        }
        m.input_h + self.list_height() + m.pad + m.dragbar_h
    }
}

static mut STATE: Option<Box<State>> = None;
static mut EDIT_BRUSH: Option<HBRUSH> = None;

/// 程序化 SetWindowTextW 期间置位，避免 EDIT 抛出的 EN_CHANGE
/// 与调用方自己的刷新逻辑重复触发（这是搜索框「闪两下」的主因）。
static SUPPRESS_EN_CHANGE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// EDIT 背景刷（主题底色）。主题切换时重建。
fn edit_bg_brush() -> HBRUSH {
    unsafe {
        if EDIT_BRUSH.is_none() {
            let pal = palette(&state().cfg.theme);
            EDIT_BRUSH = Some(CreateSolidBrush(pal.bg));
        }
        EDIT_BRUSH.unwrap_or_default()
    }
}

/// 主题变了就让背景刷失效
fn invalidate_edit_brush() {
    unsafe {
        if let Some(b) = EDIT_BRUSH.take() {
            let _ = DeleteObject(b);
        }
    }
}
static mut ASSETS: Option<Box<Assets>> = None;

fn state() -> &'static mut State {
    unsafe { STATE.as_mut().expect("STATE 未初始化") }
}

fn assets() -> &'static Assets {
    unsafe { ASSETS.as_ref().expect("ASSETS 未初始化") }
}

// ───────────────────────── 对外访问器（供 app.rs 使用） ─────────────────────────

pub fn is_visible() -> bool {
    state().visible
}

pub fn current_config() -> crate::config::Config {
    state().cfg.clone()
}

pub fn current_input() -> String {
    let st = state();
    if st.edit.0.is_null() {
        return st.input.clone();
    }
    unsafe {
        let len = GetWindowTextLengthW(st.edit);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(st.edit, &mut buf);
        crate::win::from_wide(&buf[..n.max(0) as usize])
    }
}

pub fn set_input(s: &str) {
    let st = state();
    st.input = s.to_string();
    let wide = to_wide(s);
    unsafe {
        if !st.edit.0.is_null() {
            let _ = SendMessageW(
                st.edit,
                WM_SETREDRAW,
                WPARAM(0),
                LPARAM(0),
            );
            SUPPRESS_EN_CHANGE.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = SetWindowTextW(st.edit, pcwstr(&wide));
            SUPPRESS_EN_CHANGE.store(false, std::sync::atomic::Ordering::Relaxed);
            // 光标移到末尾
            let n = wide.len().saturating_sub(1) as usize;
            let _ = SendMessageW(
                st.edit,
                EM_SETSEL,
                WPARAM(n),
                LPARAM(n as isize),
            );
            let _ = SendMessageW(
                st.edit,
                WM_SETREDRAW,
                WPARAM(1),
                LPARAM(0),
            );
            let _ = InvalidateRect(st.edit, None, true);
        }
    }
    st.caret = st.input.encode_utf16().count();
}

pub fn selected_action() -> Option<crate::model::Action> {
    let st = state();
    st.items.get(st.sel).map(|it| it.action.clone())
}

/// 改「一页显示几行」，落盘并立即重算窗口高度。
pub fn set_max_results(hwnd: HWND, n: usize) {
    let mut cfg = crate::config::Config::load();
    cfg.max_results = n;
    cfg.normalize();
    cfg.save();
    unsafe {
        let st = state();
        st.cfg.max_results = cfg.max_results;
        st.ensure_sel_visible();
        if st.visible {
            resize_for_content(hwnd, true);
            invalidate(hwnd);
        }
    }
    set_toast(
        hwnd,
        crate::i18n::t(
            &format!("候选条数：{}", cfg.max_results),
            &format!("Result rows: {}", cfg.max_results),
        ),
    );
}

/// 切换主题：落盘 → 内存态同步 → 背景刷重建 → 整窗重绘。
///
/// 走 `reload_config` 那条链路不行：它会重建 metrics/结果列表，而主题只是配色。
pub fn set_theme(hwnd: HWND, theme: &str) {
    let theme = if theme == "light" { "light" } else { "dark" };
    let mut cfg = crate::config::Config::load();
    cfg.theme = theme.to_string();
    cfg.save();
    unsafe {
        let st = state();
        let changed = st.cfg.theme != cfg.theme;
        st.cfg.theme = cfg.theme.clone();
        if changed {
            invalidate_edit_brush();
            let _ = InvalidateRect(st.edit, None, true);
            invalidate(hwnd);
        }
    }
}

/// 设置整体透明度并落盘。
pub fn set_opacity(hwnd: HWND, opacity: f32) {
    let mut cfg = crate::config::Config::load();
    cfg.opacity = opacity;
    cfg.normalize();
    cfg.save();
    unsafe {
        state().cfg.opacity = cfg.opacity;
    }
    apply_layered_alpha(hwnd, cfg.opacity);
    invalidate(hwnd);
    set_toast(
        hwnd,
        crate::i18n::t(
            &format!("透明度：{}%", (cfg.opacity * 100.0).round() as i32),
            &format!("Opacity: {}%", (cfg.opacity * 100.0).round() as i32),
        ),
    );
}

/// 设置 Everything.exe 路径并落盘。路径非法（不存在/非 exe）直接拒绝。
pub fn set_everything_path(hwnd: HWND, path: &str) -> Result<String, String> {
    let p = path.trim();
    if !p.is_empty() {
        if !crate::fsutil::path_exists(p) {
            return Err(crate::i18n::t(
                &format!("文件不存在：{}", p),
                &format!("File not found: {}", p),
            )
            .to_string());
        }
        let lower = p.to_ascii_lowercase();
        if !lower.ends_with(".exe") {
            return Err(crate::i18n::t("请选择 Everything.exe", "Please pick Everything.exe").to_string());
        }
    }
    let mut cfg = crate::config::Config::load();
    cfg.everything_path = p.to_string();
    cfg.normalize();
    cfg.save();
    unsafe {
        state().cfg.everything_path = cfg.everything_path.clone();
    }
    if p.is_empty() {
        Ok(crate::i18n::t("已关闭 Everything 接入", "Everything integration disabled").to_string())
    } else {
        Ok(crate::i18n::t(
            &format!("Everything 已接入：{}", p),
            &format!("Everything connected: {}", p),
        )
        .to_string())
    }
}

/// 切换界面语言：落盘 → 全局语言 → 重设提示语/托盘文案 → 重建候选。
pub fn set_language(hwnd: HWND, lang: crate::i18n::Lang) {
    let mut cfg = crate::config::Config::load();
    cfg.lang = lang.as_config().to_string();
    cfg.save();
    crate::i18n::set(lang);
    unsafe {
        let st = state();
        st.cfg.lang = cfg.lang.clone();
        apply_cue_banner(st.edit);
        apply_tray_tip(hwnd);
        // 候选项里的文案（占位提示、动词）也随语言变
        st.refresh_items();
    }
    invalidate(hwnd);
    let msg = crate::i18n::t("语言已切换：中文", "Language: English");
    set_toast(hwnd, msg);
    crate::win::log_line(&format!("[lang] {}", lang.as_config()));
}

/// 重载配置但保留输入内容（保存/删除后刷新列表用）。
pub fn reload_keep_input(hwnd: HWND) {
    let keep = state().input.clone();
    reload_config(hwnd);
    set_input(&keep);
    resize_for_content(hwnd, true);
    invalidate(hwnd);
}

// ───────────────────────── 自定义消息 ─────────────────────────

pub const WM_HOTKEY_MSG: u32 = 0x0312;
pub const WM_TRAY: u32 = WM_APP + 2;
pub const WM_SHOW_QUERY: u32 = WM_APP + 3;
pub const WM_RELOAD: u32 = WM_APP + 4;
pub const WM_APPLY_CFG: u32 = WM_APP + 5;
pub const WM_PREFILL: u32 = WM_APP + 6;

pub const ID_TRAY: u32 = 1;
/// EDIT 子控件 ID（WM_COMMAND 靠它区分）
pub const EDIT_ID: u32 = 100;
/// EN_CHANGE 通知码
const EN_CHANGE: u32 = 0x0300;
const TIMER_TOAST: usize = 0xB1;

/// 客户端区拖动状态。
/// 点下时记起点；移动超过阈值就 SendMessage(WM_NCLBUTTONDOWN, HTCAPTION) 交给系统拖动；
/// 未超阈值则在抬起时按普通点击处理（选中/执行候选）。
static DRAG_ORIGIN: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);
static DRAG_TRIGGERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// 左键是否仍处于按下状态（用于拖动/缩放的后续 mousemove 判断）。
/// 不能依赖 GetCapture()==hwnd：EDIT 会抢占 capture。
static DRAG_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// 超过这个距离（像素）才认为是拖动而非点击
const DRAG_THRESHOLD: i32 = 5;

/// 自行实现的边缘缩放状态：0=无, 1=拖左边, 2=拖右边
static RESIZE_MODE: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
/// 按下时的屏幕坐标 x
static RESIZE_START_X: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
/// 按下时的窗口 rect（left/top/right/bottom）
static RESIZE_START_L: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
static RESIZE_START_R: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
/// 边缘热区宽度
const RESIZE_EDGE: i32 = 5;

/// 托盘点击去抖：返回 true 表示允许本次点击。
/// 用静态 Instant + 原子标志，避免连点造成状态机错乱。
fn tray_click_allowed() -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST_MS: AtomicU64 = AtomicU64::new(0);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev = LAST_MS.swap(now, std::sync::atomic::Ordering::Relaxed);
    now.saturating_sub(prev) > 400
}

// ───────────────────────── 窗口 ─────────────────────────

/// 创建原生单行 EDIT 控件：光标闪烁、选区、退格、Ctrl+A、输入法全部由系统处理。
unsafe fn create_edit(hwnd: HWND, hmod: HMODULE, m: &Metrics, cfg: &crate::config::Config) -> HWND {
    let w = m.width - m.pad * 2;
    let h = m.font + 14;
    let y = m.input_h / 2 - h / 2;
    let edit = match CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        w!(""),
        // ES_LEFT | ES_AUTOHSCROLL：单行左对齐、长文本水平滚动
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | (ES_LEFT | ES_AUTOHSCROLL) as u32),
        m.pad,
        y,
        w,
        h,
        hwnd,
        HMENU(EDIT_ID as usize as *mut _),
        hmod,
        None,
    ) {
        Ok(e) => e,
        Err(_) => return HWND::default(),
    };

    // EDIT 只认 GDI 的 HFONT（GDI+ 字体用不了）
    let font = create_gdi_font(cfg.font_size, m.scale);
    if !font.0.is_null() {
        let _ = SendMessageW(edit, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    }

    // 去掉主题边框（让它融进自绘背景）
    let _ = SetWindowTheme(edit, w!(""), w!(""));

    // 子控件的按键不会冒泡到父窗口，必须子类化才能截获 ↑↓/Enter/Esc/Tab
    let _ = SetWindowSubclass(
        edit,
        Some(edit_subclass_proc),
        EDIT_SUBCLASS_ID,
        0,
    );

    apply_cue_banner(edit);

    edit
}

/// 设置输入框提示语（随语言变）。
unsafe fn apply_cue_banner(edit: HWND) {
    if edit.0.is_null() {
        return;
    }
    let cue = to_wide(crate::i18n::t(
        "输入关键字，或用  key -> 目标  新建",
        "Type to search, or  key -> target  to create",
    ));
    let _ = SendMessageW(
        edit,
        EM_SETCUEBANNER,
        WPARAM(1),
        LPARAM(cue.as_ptr() as isize),
    );
}

/// 造一个 GDI 字体（EDIT 控件只认 HFONT）。
unsafe fn create_gdi_font(px: i32, scale: f32) -> HFONT {
    let height = -((px as f32 * scale).round() as i32);
    let face = to_wide("Microsoft YaHei UI");
    CreateFontW(
        height,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        pcwstr(&face),
    )
}

/// EDIT 子类化 ID
const EDIT_SUBCLASS_ID: usize = 0xBEA2;

/// EDIT 的按键截获：方向键/回车/Esc/Tab 给父窗口处理，
/// 其余（←→ Home End Backspace Delete 输入法）原样转回控件。
unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // 输入行也要能拖动/缩放：把鼠标消息转发给父窗口。
    // 转发后仍交给 EDIT 自己处理（保留点击定位光标等原生行为）。
    // 父窗口不依赖 GetCapture 判断，而是用 DRAG_ACTIVE 标志 —— 因为
    // EDIT 自己会 SetCapture，父窗口拿不到 capture。
    // 抬起也必须转发：EDIT 持有 capture 时，LBUTTONUP 只发给 EDIT，
    // 父窗口收不到就会让 DRAG_ACTIVE 永远为 true。
    if umsg == WM_LBUTTONDOWN || umsg == WM_MOUSEMOVE || umsg == WM_LBUTTONUP {
        if let Ok(parent) = GetParent(hwnd) {
            // 抬起：先让父窗口收尾（落盘几何），再交给 EDIT 做默认处理
            if umsg == WM_LBUTTONUP {
                SendMessageW(parent, umsg, wparam, lparam);
                return DefSubclassProc(hwnd, umsg, wparam, lparam);
            }
            SendMessageW(parent, umsg, wparam, lparam);
        }
    }

    if umsg == WM_MOUSEWHEEL {
        // 滚轮：光标没动，坐标是屏幕坐标，父窗口不靠它命中，直接透传即可
        if let Ok(parent) = GetParent(hwnd) {
            SendMessageW(parent, umsg, wparam, lparam);
        }
        return LRESULT(0);
    }

    if umsg == WM_RBUTTONUP {
        // 右键：打开到选中候选项所在目录（与 Shift+Enter 同义）
        if let Ok(parent) = GetParent(hwnd) {
            SendMessageW(parent, umsg, wparam, lparam);
        }
        return LRESULT(0);
    }

    if umsg == WM_KEYDOWN {
        let vk = wparam.0 as u32;
        // Ctrl+C：输入框里已选中文本 → 让 EDIT 自己复制；没选中 → 交给父窗口
        // 复制「候选项指向的实体路径」。
        let ctrl_c = vk == VK_C.0 as u32 && GetKeyState(VK_CONTROL.0 as i32) < 0;
        let handled = (ctrl_c && !edit_has_selection(hwnd))
            || vk == VK_RETURN.0 as u32
            || vk == VK_ESCAPE.0 as u32
            || vk == VK_DOWN.0 as u32
            || vk == VK_UP.0 as u32
            || vk == VK_TAB.0 as u32
            || vk == VK_PRIOR.0 as u32
            || vk == VK_NEXT.0 as u32;
        if handled {
            if let Ok(parent) = GetParent(hwnd) {
                return SendMessageW(parent, WM_KEYDOWN, wparam, lparam);
            }
            return LRESULT(0);
        }
    }
    DefSubclassProc(hwnd, umsg, wparam, lparam)
}

/// EDIT 里是否有选中文本（拿去判断 Ctrl+C 该走原生复制还是复制路径）。
unsafe fn edit_has_selection(edit: HWND) -> bool {
    let mut start: u32 = 0;
    let mut end: u32 = 0;
    SendMessageW(
        edit,
        EM_GETSEL,
        WPARAM(&mut start as *mut u32 as usize),
        LPARAM(&mut end as *mut u32 as isize),
    );
    start != end
}

pub struct Window {
    pub hwnd: HWND,
}

impl Window {
    pub fn new(cfg: crate::config::Config, apps: crate::apps::AppIndex) -> Self {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

            let hmod = GetModuleHandleW(None).unwrap();
            let cls = w!("BeamMainWindow");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                // ⚠️ 不要加 CS_HREDRAW / CS_VREDRAW：
                // 它们会让 Windows 在窗口尺寸变化时**强制整窗擦除后重绘**，
                // 而这个窗口每次输入都可能变高度（候选行数变化）——
                // 系统擦除 + 我们自己的重绘叠加，就是输入时闪烁的主因之一。
                // 重绘时机完全由我们自己用 invalidate() 控制。
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hmod.into(),
                hCursor: LoadCursorW(None, IDC_IBEAM).unwrap(),
                // 窗口类图标（Alt-Tab / 任务栏用）。拿不到就留 0，系统给默认图标。
                hIcon: crate::win::icon::mark(32).unwrap_or_default(),
                hIconSm: crate::win::icon::mark(16).unwrap_or_default(),
                lpszClassName: cls,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                panic!("RegisterClassExW 失败: {:?}", GetLastError());
            }

            let title = to_wide("Beam");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                cls,
                pcwstr(&title),
                // 不用 WS_THICKFRAME：它会带来一条系统边框，和 LAYERED + 圆角冲突。
                // 缩放改由我们自己实现（见 WM_LBUTTONDOWN / WM_MOUSEMOVE）。
                WINDOW_STYLE(WS_POPUP.0 | WS_CLIPCHILDREN.0),
                0,
                0,
                600,
                100,
                None,
                None,
                hmod,
                None,
            )
            .expect("CreateWindowExW 失败");

            let scale = dpi_scale(hwnd);
            STATE = Some(Box::new(State::new(cfg, apps, scale)));
            ASSETS = Some(Box::new(Assets::new(state().m())));

            // 原生 EDIT 控件承担全部文本编辑交互
            let edit = create_edit(hwnd, hmod, state().m(), &state().cfg);
            {
                let st = state();
                st.hwnd = hwnd;
                st.edit = edit;
                st.edit_font = create_gdi_font(st.cfg.font_size, st.scale);
            }

            apply_layered_alpha(hwnd, state().cfg.opacity);
            apply_round_region(hwnd);
            add_tray_icon(hwnd);

            // 初始就注册热键
            let hk = state().cfg.hotkey.clone();
            if !crate::win::hotkey::register(hwnd, &hk) {
                crate::win::log_line(&format!("热键 {} 注册失败", hk));
            }

            Window { hwnd }
        }
    }

    /// 进入消息循环（不返回，除非退出）。
    pub fn run(&self) {
        unsafe {
            loop {
                let mut msg = MSG::default();
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// 判断保存的位置是否仍落在某个显示器工作区内（拔掉副屏后不至于跑到屏幕外）。
fn pos_visible(x: i32, y: i32, w: i32, h: i32) -> bool {
    unsafe {
        let mon = MonitorFromRect(
            &RECT { left: x, top: y, right: x + w, bottom: y + h },
            MONITOR_DEFAULTTONULL,
        );
        !mon.0.is_null()
    }
}

fn dpi_scale(hwnd: HWND) -> f32 {
    unsafe {
        match GetDpiForWindow(hwnd) {
            0 => 1.0,
            d => d as f32 / 96.0,
        }
    }
}

/// 用 LWA_COLORKEY 让背景色透明（实现真圆角：角落透出桌面），
/// 内容区仍不透明。透明度由「不透明」保证可读，用户若要整体半透明则用
/// opacity<1.0 时改走 LWA_ALPHA（会带轻微发虚）。
/// 设置窗口的分层属性：色键抠圆角 + 整体透明度。
///
/// **必须同时带 `LWA_COLORKEY | LWA_ALPHA`**，这是圆角清晰度的关键。
///
/// 之前是二选一：
/// - `opacity >= 0.999` → 只 `LWA_COLORKEY`，圆角正常但没半透明
/// - `opacity <  0.999` → 只 `LWA_ALPHA`，**色键失效**，圆角外那片色键色
///   （近黑 0x00010203）没法抠成透明，只能靠 `SetWindowRgn` 的 1-bit 掩码裁掉
///   → 边缘呈硬阶梯锯齿 + 暗边（用户反馈「圆角不清晰」的真正原因）
///
/// 两个 flag 同时用后：
/// - 圆角**外**的色键色 → 完全透明，由 GDI+ 的抗锯齿边缘自然过渡，无锯齿
/// - 圆角**内**的内容   → 整体按 opacity 混合，半透明保留
///
/// 注意：`crKey` 必须和 `paint_to` 里 `theme_keycolor()` 铺的底色一致。
pub fn apply_layered_alpha(hwnd: HWND, opacity: f32) {
    unsafe {
        let key = state().cfg.key_colorref();
        let a = (opacity.clamp(0.3, 1.0) * 255.0).round() as u8;
        let _ = SetLayeredWindowAttributes(hwnd, key, a, LWA_COLORKEY | LWA_ALPHA);
    }
}

/// 不再裁剪窗口区域 —— 保留为 no-op，等调用点逐步清理。
///
/// **为什么废弃**：`SetWindowRgn` 用的是 1-bit 掩码，圆角边缘必然是硬阶梯锯齿，
/// 完全没有抗锯齿能力。圆角透明已改由色键（`LWA_COLORKEY`）实现，
/// GDI+ 画的抗锯齿边缘能直接生效，视觉上平滑得多。
///
/// 历史教训：区域裁剪还会带来一个坑 —— 窗口变大时新扩出的部分落在旧 region
/// 之外被裁掉（见 PROGRESS.md 里缩放相关的复盘）。现在不需要了。
fn apply_round_region(_hwnd: HWND) {}


// ───────────────────────── 托盘 ─────────────────────────

unsafe fn add_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID_TRAY,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: tray_hicon(hwnd),
        ..Default::default()
    };
    let tip = to_wide(crate::i18n::t("Beam — Alt+Space 唤起", "Beam — Alt+Space to open"));
    for (i, c) in tip.iter().enumerate().take(nid.szTip.len() - 1) {
        nid.szTip[i] = *c;
    }
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

/// 只刷新托盘提示语（切语言时用）。
unsafe fn apply_tray_tip(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID_TRAY,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    let tip = to_wide(crate::i18n::t("Beam — Alt+Space 唤起", "Beam — Alt+Space to open"));
    for (i, c) in tip.iter().enumerate().take(nid.szTip.len() - 1) {
        nid.szTip[i] = *c;
    }
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

/// 托盘图标：用自家 `->` 字形（按 DPI 取合适帧），拿不到才退回系统默认。
///
/// ICO 里 16/24/32 帧是**分别渲染**的（见 `tools/rasterize_icon.py`：
/// 16/24 用 24 档 master，32+ 用 256 档），所以这里按实际像素尺寸请求，
/// 而不是固定要 32 让系统缩小 —— 小尺寸的线宽和 gap 是按像素调过的。
unsafe fn tray_hicon(hwnd: HWND) -> HICON {
    let dpi = GetDpiForWindow(hwnd);
    let px = if dpi == 0 { 16 } else { (16 * dpi / 96).max(16) };
    crate::win::icon::tray(px)
        .or_else(|| crate::win::icon::tray(32))
        .unwrap_or_else(|| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID_TRAY,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

// ───────────────────────── 显示 / 隐藏 ─────────────────────────

/// 通过自定义消息唤起，`prefill` 由调用方堆分配到 wparam。
pub fn request_show(hwnd: HWND, prefill: Option<String>) {
    let wp = match prefill {
        Some(s) => WPARAM(Box::into_raw(Box::new(s)) as usize),
        None => WPARAM(0),
    };
    unsafe {
        let _ = PostMessageW(hwnd, WM_SHOW_QUERY, wp, LPARAM(0));
    }
}

pub fn show(hwnd: HWND, prefill: Option<String>) {
    unsafe {
        let st = state();
        st.input = prefill.unwrap_or_default();
        st.caret = st.input.encode_utf16().count();
        st.toast = None;
        st.refresh_items();
        st.sel = 0;
        st.scroll = 0;

        let height = st.total_height();
        let width = st.m().width;

        // 定位：工作区居中，垂直 30%
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(mon, &mut mi);
        let wa = mi.rcWork;
        // 记住的位置优先；还要保证它仍落在某个可见工作区内
        let (x, y) = match (st.cfg.pos_x, st.cfg.pos_y) {
            (Some(px), Some(py)) if pos_visible(px, py, width, height) => (px, py),
            _ => {
                let x = wa.left + ((wa.right - wa.left) - width) / 2;
                let y = wa.top + (((wa.bottom - wa.top) - height) as f32 * 0.28) as i32;
                (x, y)
            }
        };

        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOREDRAW,
        );
        apply_round_region(hwnd);
        // 输入框内容以 EDIT 控件为准，先同步过去
        let prefill_text = st.input.clone();
        let _ = SetForegroundWindow(hwnd);
        {
            let st = state();
            if !st.edit.0.is_null() {
                let wide = to_wide(&prefill_text);
                // 抑制 EN_CHANGE：候选列表在 show() 之前已由 refresh_items 算好，
                // 这里再触发一次会造成「算两遍 + 画两遍」，那正是闪烁的来源。
                SUPPRESS_EN_CHANGE.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = SetWindowTextW(st.edit, pcwstr(&wide));
                SUPPRESS_EN_CHANGE.store(false, std::sync::atomic::Ordering::Relaxed);
                let n = wide.len().saturating_sub(1);
                let _ = SendMessageW(st.edit, EM_SETSEL, WPARAM(n), LPARAM(n as isize));
                let _ = SetFocus(st.edit); // 焦点给 EDIT，键盘事件自然走系统编辑逻辑
            } else {
                let _ = SetFocus(hwnd);
            }
        }
        state().visible = true;
        invalidate(hwnd);
        // 唤起时输入框可能有预填内容（选中文本/文件路径），也要走一次搜索
        kick_everything_query(hwnd);
    }
}

/// 后台线程调用：若窗口可见且输入框为空，则填入文本。
/// 通过 PostMessage 把字符串肥堆指针传给 UI 线程，避免跨线程碰窗口句柄。
pub fn post_prefill(text: String) {
    unsafe {
        let st = state();
        let hwnd = st.hwnd;
        // 窗口已销毁就别投递了，否则 Box 会泄漏
        if hwnd.0.is_null() {
            return;
        }
        // 窗口当前不可见也允许投递：WM_PREFILL 处理时会再判断一次是否该填。
        // 这样即使用户在后台线程取上下文期间把窗口关掉，指针也会被正常释放。
        let raw = Box::into_raw(Box::new(text));
        register_prefill_ptr(raw as usize);
        if PostMessageW(hwnd, WM_PREFILL, WPARAM(raw as usize), LPARAM(0)).is_err() {
            // 投递失败：自己回收，避免泄漏
            if claim_prefill_ptr(raw as usize) {
                let _ = Box::from_raw(raw);
            }
        }
    }
}

/// 待处理的 prefill 指针集合（防止重复消费 → double free）。
fn prefill_registry() -> &'static std::sync::Mutex<std::collections::HashSet<usize>> {
    static REG: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<usize>>> =
        std::sync::OnceLock::new();
    REG.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn register_prefill_ptr(p: usize) {
    if let Ok(mut g) = prefill_registry().lock() {
        g.insert(p);
    }
}

/// 认领一个 prefill 指针：只有第一次返回 true，后续重复调用返回 false。
fn claim_prefill_ptr(p: usize) -> bool {
    match prefill_registry().lock() {
        Ok(mut g) => g.remove(&p),
        Err(_) => false,
    }
}

pub fn hide(hwnd: HWND) {
    unsafe {
        state().visible = false;
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
}

/// 调整窗口尺寸贴合内容。
///
/// `allow_resize=false` 时**只在变高时调整、变矮保持不变** ——
/// 用于「Everything 查询在飞行中」的过渡态：本地候选暂时很少，
/// 若此时缩窗，等结果回来又要涨回去，一缩一涨就是闪烁。
fn resize_for_content(hwnd: HWND, allow_resize: bool) {
    unsafe {
        let st = state();
        let height = st.total_height();
        let width = st.m().width;
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() {
            // 尺寸没变就别动窗口。
            // 每次输入都会调到这里，而多数时候候选行数没变（高度不变）——
            // 无条件 SetWindowPos 会让窗口管理器做一次无意义的尺寸协商，
            // 输入时表现为轻微抖动/闪烁。
            let cur_w = rc.right - rc.left;
            let cur_h = rc.bottom - rc.top;
            if cur_w == width && cur_h == height {
                layout_edit();
                return;
            }
            // 过渡态：只允许变高，不允许变矮（避免缩一下再涨回来）
            if !allow_resize && height < cur_h {
                layout_edit();
                return;
            }
            // SWP_NOREDRAW：尺寸变化不立即重绘，统一由调用方的 invalidate 画一次
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rc.left,
                rc.top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
            );
            apply_round_region(hwnd);
            layout_edit();
        }
    }
}

/// 按当前 metrics 摆正 EDIT 控件。
fn layout_edit() {
    unsafe {
        let st = state();
        if st.edit.0.is_null() {
            return;
        }
        let m = *st.m();
        let w = m.width - m.pad * 2;
        let h = m.font + 14;
        let y = m.input_h / 2 - h / 2;
        let _ = SetWindowPos(
            st.edit,
            HWND_TOP,
            m.pad,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// 改全局热键：先试注册新的，成功才写盘；失败则保留旧的。
pub fn set_hotkey(hwnd: HWND, spec: &str) -> Result<(), String> {
    let spec = spec.trim().to_string();
    if spec.is_empty() {
        return Err(crate::i18n::t("快捷键不能为空", "Hotkey cannot be empty").to_string());
    }
    // 先验证能被解析
    if crate::win::hotkey::parse(&spec).is_none() {
        return Err(crate::i18n::t(
            &format!("无法识别的快捷键：{}", spec),
            &format!("Unknown hotkey: {}", spec),
        )
        .to_string());
    }
    unsafe {
        crate::win::hotkey::unregister(hwnd);
        if !crate::win::hotkey::register(hwnd, &spec) {
            // 回滚到原热键
            let old = state().cfg.hotkey.clone();
            if !crate::win::hotkey::register(hwnd, &old) {
                crate::win::log_line(&format!("回滚热键也失败：{}", old));
            }
            return Err(crate::i18n::t(
                &format!("{} 可能被其它程序占用", spec),
                &format!("{} may be taken by another program", spec),
            )
            .to_string());
        }
        // 注册成功 → 写配置
        let mut cfg = crate::config::Config::load();
        cfg.hotkey = spec.clone();
        cfg.save();
        state().cfg.hotkey = spec;
    }
    Ok(())
}

pub fn reload_config(hwnd: HWND) {
    unsafe {
        let cfg = crate::config::Config::load();
        let scale = state().scale;
        let st = state();
        let hk_changed = st.cfg.hotkey != cfg.hotkey;
        let theme_changed = st.cfg.theme != cfg.theme;
        let opacity_changed = st.cfg.opacity != cfg.opacity;
        let lang_changed = st.cfg.lang != cfg.lang;
        st.cfg = cfg;
        st.metrics = Metrics::new(&st.cfg, scale);
        if lang_changed {
            // 配置文件里改了语言 → 全局语言跟着变，提示语/托盘文案重设
            let lang = crate::i18n::from_config(&st.cfg.lang)
                .unwrap_or_else(crate::win::system_lang);
            crate::i18n::set(lang);
            apply_cue_banner(st.edit);
            apply_tray_tip(hwnd);
        }
        st.refresh_items();
        if hk_changed {
            crate::win::hotkey::unregister(hwnd);
            crate::win::hotkey::register(hwnd, &st.cfg.hotkey);
        }
        if opacity_changed || theme_changed {
            apply_layered_alpha(hwnd, st.cfg.opacity);
        }
        if theme_changed {
            invalidate_edit_brush();
            let _ = InvalidateRect(st.edit, None, true);
        }
        if st.visible {
            resize_for_content(hwnd, true);
            invalidate(hwnd);
        }
    }
}

// ───────────────────────── 消息处理 ─────────────────────────

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY_MSG => {
            crate::app::on_hotkey(hwnd);
            LRESULT(0)
        }
        WM_SHOW_QUERY => {
            let text = if wparam.0 != 0 {
                Some(*unsafe { Box::from_raw(wparam.0 as *mut String) })
            } else {
                None
            };
            show(hwnd, text);
            LRESULT(0)
        }
        WM_PREFILL => {
            if wparam.0 == 0 {
                return LRESULT(0);
            }
            // 指针由 post_prefill 用 Box::into_raw 传入，这里必须恰好还原一次。
            // 为防重复消费导致 double-free，用 slot 机制记录「已消费」的指针。
            let ptr = wparam.0 as *mut String;
            if !claim_prefill_ptr(ptr as usize) {
                // 这个指针已经被处理过（重复投递），直接丢弃
                return LRESULT(0);
            }
            let t = *Box::from_raw(ptr);
            if current_input().is_empty() {
                set_input(&t);
                // set_input 已抑制 EN_CHANGE，这里统一刷新一次即可
                after_input_change(hwnd);
            }
            LRESULT(0)
        }
        WM_RELOAD => {
            reload_config(hwnd);
            LRESULT(0)
        }
        // Everything 异步结果回来了：token 匹配才追加，否则是过期回包直接丢
        m if m == crate::win::everything::WM_EVERYTHING_REPLY => {
            let reply = unsafe { crate::win::everything::take_reply(wparam.0) };
            if let Some(reply) = reply {
                let st = state();
                // token 不匹配 = 用户又敲了字，这批是过期回包，直接丢
                if reply.token == st.everything_token {
                    st.ev_loading = false;
                    apply_everything_reply(st, reply);
                    st.ensure_sel_visible();
                    resize_for_content(hwnd, true);
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_TRAY => {
            match lparam.0 as u32 {
                // 只处理 LBUTTONUP。原来连 DBLCLK 一起处理，双击会连触发
                // 3 次（up + dblclk + up），导致窗口反复开关、后台线程乱窜。
                WM_LBUTTONUP_U32 => {
                    // 去抖：400ms 内的重复点击直接忽略
                    if !tray_click_allowed() {
                        return LRESULT(0);
                    }
                    crate::app::on_hotkey(hwnd);
                }
                WM_RBUTTONUP_U32 => {
                    crate::app::show_tray_menu(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            unsafe {
                paint(hwnd, hdc);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        // EDIT 控件的背景/文字走主题色（否则深色皮肤下是白底黑字）
        WM_CTLCOLOREDIT => {
            let pal = palette(&state().cfg.theme);
            let hdc = HDC(wparam.0 as *mut _);
            let _ = SetBkColor(hdc, pal.bg);
            let _ = SetTextColor(hdc, pal.fg);
            LRESULT(edit_bg_brush().0 as isize)
        }
        // 文本编辑全部交给 EDIT 控件；我们只在它内容变化时刷新候选列表
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == EDIT_ID && code == EN_CHANGE {
                // 程序化改文本时不重复刷新，由调用方统一刷新一次
                if !SUPPRESS_EN_CHANGE.load(std::sync::atomic::Ordering::Relaxed) {
                    after_input_change(hwnd);
                }
            }
            LRESULT(0)
        }
        // EDIT 子的回车/Esc 不会冒泡到父窗口，靠 WM_KEYDOWN 拦截
        WM_KEYDOWN => unsafe { on_keydown(hwnd, wparam.0 as u32) },
        WM_LBUTTONDOWN => {
            unsafe {
                let cx = (lparam.0 & 0xFFFF) as i16 as i32;
                let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                // 判断是否落在左右边缘 → 进入缩放模式。
                // 用 GetCursorPos 拿屏幕坐标，与窗口 rect 同一基准；
                // 用客户区坐标 cx 和窗口 rect 比较会因边框/位置偏移而误判。
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);

                let mut mode = 0;
                if pt.x <= rc.left + RESIZE_EDGE {
                    mode = 1; // 左边缘
                } else if pt.x >= rc.right - RESIZE_EDGE {
                    mode = 2; // 右边缘
                }

                if mode != 0 {
                    RESIZE_MODE.store(mode, std::sync::atomic::Ordering::Relaxed);
                    RESIZE_START_X.store(pt.x, std::sync::atomic::Ordering::Relaxed);
                    RESIZE_START_L.store(rc.left, std::sync::atomic::Ordering::Relaxed);
                    RESIZE_START_R.store(rc.right, std::sync::atomic::Ordering::Relaxed);
                    DRAG_TRIGGERED.store(true, std::sync::atomic::Ordering::Relaxed); // 缩放结束不当作点击
                    DRAG_ACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
                    let _ = SetCapture(hwnd);
                    return LRESULT(0);
                }

                DRAG_ORIGIN.store(((cx as isize) << 16) | (cy as isize & 0xFFFF), std::sync::atomic::Ordering::Relaxed);
                DRAG_TRIGGERED.store(false, std::sync::atomic::Ordering::Relaxed);
                RESIZE_MODE.store(0, std::sync::atomic::Ordering::Relaxed);
                DRAG_ACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            unsafe {
                // 缩放模式：按屏幕坐标差值改宽度
                let rmode = RESIZE_MODE.load(std::sync::atomic::Ordering::Relaxed);
                if rmode != 0 && DRAG_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let dx = pt.x - RESIZE_START_X.load(std::sync::atomic::Ordering::Relaxed);
                    let start_l = RESIZE_START_L.load(std::sync::atomic::Ordering::Relaxed);
                    let start_r = RESIZE_START_R.load(std::sync::atomic::Ordering::Relaxed);

                    let st = state();
                    let scale = st.scale.max(0.1);
                    let min_px = st.cfg.width_min_px(scale);
                    let max_px = st.cfg.width_max_px(scale);

                    let (new_l, new_r) = if rmode == 1 {
                        // 拖左边：right 固定，left 跟着走
                        let mut l = start_l + dx;
                        if start_r - l < min_px {
                            l = start_r - min_px;
                        }
                        if start_r - l > max_px {
                            l = start_r - max_px;
                        }
                        (l, start_r)
                    } else {
                        // 拖右边：left 固定
                        let mut r = start_r + dx;
                        if r - start_l < min_px {
                            r = start_l + min_px;
                        }
                        if r - start_l > max_px {
                            r = start_l + max_px;
                        }
                        (start_l, r)
                    };

                    // ⚠️ 关键：SetWindowRgn 设的圆角区域会**裁剪窗口**。
                    // 窗口变大时，新扩出的部分落在旧 region 之外被裁掉，
                    // 所以「缩小时看起来正常、变大时要松手才见效」。
                    // 缩放期间先摘掉 region，松手后再装回圆角。
                    let _ = SetWindowRgn(hwnd, None, false);

                    let mut rc = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rc);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        new_l,
                        rc.top,
                        new_r - new_l,
                        rc.bottom - rc.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );

                    // 实时重排 EDIT 并重画，避免文字溢出
                    let mut ncfg = st.cfg.clone();
                    ncfg.width = (((new_r - new_l) as f32) / scale).round() as i32;
                    st.metrics = Metrics::new(&ncfg, scale);
                    layout_edit();
                    let _ = UpdateWindow(hwnd);
                    invalidate(hwnd);
                    return LRESULT(0);
                }

                if DRAG_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
                    && !DRAG_TRIGGERED.load(std::sync::atomic::Ordering::Relaxed)
                {
                    let ox = ((DRAG_ORIGIN.load(std::sync::atomic::Ordering::Relaxed) >> 16) & 0xFFFF) as i16 as i32;
                    let oy = (DRAG_ORIGIN.load(std::sync::atomic::Ordering::Relaxed) & 0xFFFF) as i16 as i32;
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    if (x - ox).abs() > DRAG_THRESHOLD || (y - oy).abs() > DRAG_THRESHOLD {
                        DRAG_TRIGGERED.store(true, std::sync::atomic::Ordering::Relaxed);
                        let _ = ReleaseCapture();
                        // 交给系统做窗口拖动
                        let _ = SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            WPARAM(HTCAPTION as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            unsafe {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // 一格滚轮 = 120；按 3 行/格
                let lines = -(delta / 120) * 3;
                if lines != 0 {
                    state().scroll_by(lines);
                    // 滚到底就按需拉下一页（Everything 分页）
                    if state().at_bottom() {
                        maybe_load_more_everything(hwnd);
                    }
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => unsafe { on_lbutton_up(hwnd, lparam) },
        WM_RBUTTONUP => {
            crate::app::open_selected_dir(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 as u16) == WA_INACTIVE as u16 && state().visible {
                hide(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TOAST {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_TOAST);
                    state().toast = None;
                }
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        // 全部返回 HTCLIENT：拖动与缩放都由我们自己在
        // WM_LBUTTONDOWN / WM_MOUSEMOVE 里实现。
        // 之前在这里返回 HTLEFT/HTRIGHT 会让系统接管鼠标，
        // 导致我们收不到 WM_LBUTTONDOWN，自实现的缩放永远不执行。
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),

        // 鼠标移到左右边缘时显示缩放光标，提升可发现性
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                unsafe {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let mut rc = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rc);
                    let near_left = pt.x <= rc.left + RESIZE_EDGE;
                    let near_right = pt.x >= rc.right - RESIZE_EDGE;
                    if near_left || near_right {
                        if let Ok(cur) = LoadCursorW(None, IDC_SIZEWE) {
                            let _ = SetCursor(cur);
                            return LRESULT(1);
                        }
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DPICHANGED => unsafe {
            let rect = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let scale = dpi_scale(hwnd);
            state().scale = scale;
            // 字体位图随 scale 重建代价高；这里仅重算 metrics，字体沿用（视觉上略小/略大，可接受）
            state().metrics = Metrics::new(&state().cfg.clone(), scale);
            resize_for_content(hwnd, true);
            invalidate(hwnd);
            LRESULT(0)
        },
        // 拖动或缩放结束：记住位置与宽度
        WM_EXITSIZEMOVE => {
            unsafe {
                let mut rc = RECT::default();
                if GetWindowRect(hwnd, &mut rc).is_ok() {
                    let st = state();
                    let scale = st.scale.max(0.1);
                    // 宽度存逻辑像素，换屏/换 DPI 后仍合理
                    let mut logical_w = ((rc.right - rc.left) as f32 / scale).round() as i32;
                    logical_w = logical_w.clamp(320, st.cfg.width_max);

                    st.cfg.pos_x = Some(rc.left);
                    st.cfg.pos_y = Some(rc.top);
                    st.cfg.width = logical_w;
                    crate::config::Config::save_geometry(rc.left, rc.top, logical_w);

                    // 用新宽度重算 metrics，再**按内容重设窗口尺寸**，
                    // 保证拖动改宽后高度仍与内容匹配、EDIT 也重新对齐。
                    st.metrics = Metrics::new(&st.cfg.clone(), scale);
                    let height = st.total_height();
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        rc.left,
                        rc.top,
                        st.metrics.width,
                        height,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
                    );
                    layout_edit();
                    apply_round_region(hwnd);
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                remove_tray_icon(hwnd);
                crate::win::hotkey::unregister(hwnd);
                {
                    let st = state();
                    if !st.edit_font.0.is_null() {
                        let _ = DeleteObject(st.edit_font);
                    }
                }
                invalidate_edit_brush();
                if let Some(a) = ASSETS.as_ref() {
                    a.free();
                }
                ASSETS = None;
                STATE = None;
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// WindowsAndMessaging 未直接暴露 WM_*BUTTONUP 为 u32 常量（它们是 usize），这里对齐
const WM_LBUTTONUP_U32: u32 = 0x0202;
const WM_LBUTTONDBLCLK_U32: u32 = 0x0203;
const WM_RBUTTONUP_U32: u32 = 0x0205;

unsafe fn on_keydown(hwnd: HWND, vk: u32) -> LRESULT {
    // 只有 EDIT 有焦点时才处理输入相关按键
    let focus = GetFocus();
    let st = state();
    let edit_focused = !st.edit.0.is_null() && focus == st.edit;

    if edit_focused {
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        match vk {
            k if k == VK_RETURN.0 as u32 => {
                // Shift+Enter：打开到所在目录；否则执行选中项
                if shift {
                    crate::app::open_selected_dir(hwnd);
                } else {
                    crate::app::activate_selected(hwnd);
                }
                return LRESULT(0);
            }
            k if ctrl && k == VK_C.0 as u32 => {
                crate::app::copy_selected_path(hwnd);
                return LRESULT(0);
            }
            k if k == VK_ESCAPE.0 as u32 => {
                hide(hwnd);
                return LRESULT(0);
            }
            k if k == VK_DOWN.0 as u32 => {
                let st = state();
                if !st.items.is_empty() {
                    let last = st.sel + 1 >= st.items.len();
                    // 已经在最后一条还想往下 → 交给 Everything 拉下一页
                    if last {
                        maybe_load_more_everything(hwnd);
                    } else {
                        st.sel += 1;
                        st.ensure_sel_visible();
                        invalidate(hwnd);
                    }
                }
                return LRESULT(0);
            }
            k if k == VK_UP.0 as u32 => {
                let st = state();
                if !st.items.is_empty() {
                    st.sel = if st.sel == 0 { st.items.len() - 1 } else { st.sel - 1 };
                    st.ensure_sel_visible();
                    invalidate(hwnd);
                }
                return LRESULT(0);
            }
            k if k == VK_PRIOR.0 as u32 => {
                let st = state();
                if !st.items.is_empty() {
                    let page = st.page_rows().max(1);
                    st.sel = st.sel.saturating_sub(page);
                    st.ensure_sel_visible();
                    invalidate(hwnd);
                }
                return LRESULT(0);
            }
            k if k == VK_NEXT.0 as u32 => {
                let st = state();
                if !st.items.is_empty() {
                    let page = st.page_rows().max(1);
                    st.sel = (st.sel + page).min(st.items.len() - 1);
                    st.ensure_sel_visible();
                    if st.at_bottom() {
                        maybe_load_more_everything(hwnd);
                    }
                    invalidate(hwnd);
                }
                return LRESULT(0);
            }
            k if k == VK_TAB.0 as u32 => {
                crate::app::complete_path(hwnd);
                return LRESULT(0);
            }
            _ => {}
        }
        // ← → Home End Backspace Delete 全部让 EDIT 自己处理
        return DefWindowProcW(hwnd, WM_KEYDOWN, WPARAM(vk as usize), LPARAM(0));
    }

    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
    match vk {
        k if k == VK_ESCAPE.0 as u32 => {
            hide(hwnd);
            LRESULT(0)
        }
        k if k == VK_RETURN.0 as u32 => {
            if shift {
                crate::app::open_selected_dir(hwnd);
            } else {
                crate::app::activate_selected(hwnd);
            }
            LRESULT(0)
        }
        k if ctrl && k == VK_C.0 as u32 => {
            crate::app::copy_selected_path(hwnd);
            LRESULT(0)
        }
        k if k == VK_DOWN.0 as u32 => {
            let st = state();
            if !st.items.is_empty() {
                st.sel = (st.sel + 1) % st.items.len();
                st.ensure_sel_visible();
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        k if k == VK_UP.0 as u32 => {
            let st = state();
            if !st.items.is_empty() {
                st.sel = if st.sel == 0 {
                    st.items.len() - 1
                } else {
                    st.sel - 1
                };
                st.ensure_sel_visible();
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        k if k == VK_PRIOR.0 as u32 => {
            let st = state();
            if !st.items.is_empty() {
                let page = st.page_rows().max(1);
                st.sel = st.sel.saturating_sub(page);
                st.ensure_sel_visible();
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        k if k == VK_NEXT.0 as u32 => {
            let st = state();
            if !st.items.is_empty() {
                let page = st.page_rows().max(1);
                st.sel = (st.sel + page).min(st.items.len() - 1);
                st.ensure_sel_visible();
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        k if k == VK_LEFT.0 as u32 => {
            let st = state();
            let idx = utf16_to_char_index(&st.input, st.caret);
            let new = if ctrl {
                prev_word(&st.input, idx)
            } else {
                if idx > 0 { idx - 1 } else { 0 }
            };
            st.caret = st.input.encode_utf16().take(new).count();
            invalidate(hwnd);
            LRESULT(0)
        }
        k if k == VK_RIGHT.0 as u32 => {
            let st = state();
            let idx = utf16_to_char_index(&st.input, st.caret);
            let new = if ctrl {
                next_word(&st.input, idx)
            } else {
                if idx < st.input.chars().count() { idx + 1 } else { idx }
            };
            st.caret = st.input.encode_utf16().take(new).count();
            invalidate(hwnd);
            LRESULT(0)
        }
        k if k == VK_HOME.0 as u32 => {
            state().caret = 0;
            invalidate(hwnd);
            LRESULT(0)
        }
        k if k == VK_END.0 as u32 => {
            let st = state();
            st.caret = st.input.encode_utf16().count();
            invalidate(hwnd);
            LRESULT(0)
        }
        k if k == VK_BACK.0 as u32 => {
            backspace();
            after_input_change(hwnd);
            LRESULT(0)
        }
        k if ctrl && k >= VK_1.0 as u32 && k <= VK_9.0 as u32 => {
            let n = (k - VK_1.0 as u32) as usize;
            let st = state();
            // Ctrl+N 选的是「当前视口第 N 行」，与视觉一致
            let idx = st.scroll + n;
            if idx < st.items.len() {
                st.sel = idx;
                crate::app::activate_selected(hwnd);
            }
            LRESULT(0)
        }
        _ => LRESULT(0),
    }
}

unsafe fn on_lbutton_up(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let was_drag = DRAG_TRIGGERED.swap(false, std::sync::atomic::Ordering::Relaxed);
    let was_resize = RESIZE_MODE.swap(0, std::sync::atomic::Ordering::Relaxed) != 0;
    DRAG_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
    let _ = ReleaseCapture();
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    let st = state();
    let m = *st.m();

    if was_resize {
        // 缩放结束：保存宽度，并按内容校正高度
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() {
            let st = state();
            let scale = st.scale.max(0.1);
            let logical_w = (((rc.right - rc.left) as f32) / scale).round() as i32;
            st.cfg.width = logical_w;
            st.cfg.pos_x = Some(rc.left);
            st.cfg.pos_y = Some(rc.top);
            crate::config::Config::save_geometry(rc.left, rc.top, logical_w);
            resize_for_content(hwnd, true);
            apply_round_region(hwnd); // 缩放结束，装回圆角
            invalidate(hwnd);
        }
        return LRESULT(0);
    }

    // 发生过拖动：本次抬起不当作点击
    if was_drag {
        return LRESULT(0);
    }

    if y <= m.input_h {
        // 点在输入行：把焦点还给 EDIT
        if !st.edit.0.is_null() {
            let _ = SetFocus(st.edit);
        }
        return LRESULT(0);
    }

    // 行高随选中项变化，必须逐行累加找到命中行（只在视口内）
    let mut top = m.input_h;
    let mut hit: Option<usize> = None;
    let end = st.scroll_end();
    for i in st.scroll..end {
        let h = st.row_height(i);
        if y >= top && y < top + h {
            hit = Some(i);
            break;
        }
        top += h;
    }

    if let Some(idx) = hit {
        let st = state();
        st.sel = idx;
        st.ensure_sel_visible();
        // 行高变化后窗口高度不变（页高固定），只需重绘
        invalidate(hwnd);
        crate::app::activate_selected(hwnd);
    }
    LRESULT(0)
}

fn backspace() {
    let st = state();
    let mut chars: Vec<char> = st.input.chars().collect();
    let idx = utf16_to_char_index(&st.input, st.caret);
    if idx > 0 {
        chars.remove(idx - 1);
        st.input = chars.into_iter().collect();
        st.caret = st.input.encode_utf16().take(idx - 1).count();
    }
}

fn after_input_change(hwnd: HWND) {
    // 文本源头是 EDIT 控件，读回来再算候选
    let text = current_input();
    unsafe {
        let st = state();
        st.input = text;
        st.toast = None;
        st.refresh_items();
        st.sel = 0;
        st.scroll = 0;
    }
    // ⚠️ 顺序关键：先发 Everything 查询，再决定要不要缩窗口。
    //
    // 之前的顺序是 resize → invalidate → kick_query，导致每敲一个字：
    //   ① 本地候选只有几条 → 窗口缩到 5 行（260px）
    //   ② Everything 结果回来 200 条 → 窗口涨回 10 行（430px）
    // 一缩一涨肉眼可见 = 用户说的「输入时闪烁」。
    //
    // 现在：先发查询；若查询已在飞行中，就**暂不缩窗**，等结果回来统一调整。
    let pending = kick_everything_query(hwnd);
    resize_for_content(hwnd, !pending);
    invalidate(hwnd);
}

/// 把一批 Everything 结果并进候选列表。
///
/// - 首页（`append=false`）：先砍掉上一轮的 Everything 尾巴，从头拼
/// - 翻页（`append=true`）：直接追加
///
/// **不再本地重排**：Everything 自己就是结果视图，Beam 再排一遍会和用户
/// 在 Everything 里看到的顺序不一致（用户实测反馈过）。分页本身要求的也是
/// 严格按 Everything 的顺序拼接，否则 `offset` 无意义。
fn apply_everything_reply(st: &mut State, reply: crate::win::everything::Reply) {
    if !reply.append {
        // 首页：移除上一轮追加的 FILE/EDIR 尾巴
        st.items.retain(|it| it.tag != "FILE" && it.tag != "EDIR");
        st.ev_loaded = 0;
        st.ev_total = 0;
    }
    st.ev_total = reply.total;
    let n = reply.hits.len();
    st.ev_loaded += n as u32;
    crate::model::append_everything(&mut st.items, reply.hits);
    crate::win::log_line(&format!(
        "[everything] offset={} append={} 本批 {} 条，已加载 {}/{}",
        reply.offset, reply.append, n, st.ev_loaded, st.ev_total
    ));
}

/// 还有下一页且没在加载中时，按需拉下一页。
fn maybe_load_more_everything(hwnd: HWND) {
    unsafe {
        let st = state();
        if st.cfg.everything_path.trim().is_empty() || st.ev_loading {
            return;
        }
        if st.ev_loaded == 0 || st.ev_loaded >= st.ev_total {
            return;
        }
        st.ev_loading = true;
        let q = st.input.trim().to_string();
        let offset = st.ev_loaded;
        let token = st.everything_token;
        crate::win::everything::query_page(hwnd, token, &q, offset, true);
    }
}

/// 输入变化后异步问 Everything。
///
/// 只有「配置了路径 + 不是 `key -> 目标` 定义语法」时才查 —— 定义语法下
/// 用户是在写配置，不该混入文件搜索结果。
/// 发起 Everything 查询。返回 true 表示「有查询在飞行中」，
/// 调用方据此决定要不要先按住窗口高度（避免缩一下再涨回来）。
fn kick_everything_query(hwnd: HWND) -> bool {
    unsafe {
        let st = state();
        if st.cfg.everything_path.trim().is_empty() {
            return false;
        }
        let q = st.input.trim().to_string();
        if q.is_empty() || crate::model::parse_definition(&q).is_some() {
            return false;
        }
        st.everything_token = st.everything_token.wrapping_add(1);
        let token = st.everything_token;

        // 没在运行就先拉起来，并在后台等它就绪后自动补一次本次查询。
        // 这样用户不用为了「热机」再敲一个字符。
        if !crate::win::everything::is_running() {
            let path = st.cfg.everything_path.clone();
            let ui = hwnd.0 as isize;
            std::thread::spawn(move || {
                if let Err(e) = crate::win::everything::launch(&path) {
                    crate::win::log_line(&format!("[everything] 拉起失败：{}", e));
                    return;
                }
                // 最多等 3s 让 Everything 建好隐藏窗口
                for _ in 0..60 {
                    if crate::win::everything::is_running() {
                        // 拉起是新进程，重新查一次（token 仍用旧的，
                        // 若期间用户又输入过会被新 token 覆盖 → 自然丢弃）
                        crate::win::everything::query_async(
                            HWND(ui as *mut _),
                            token,
                            &q,
                        );
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                crate::win::log_line("[everything] 拉起后仍不可用");
            });
            return true;
        }
        crate::win::everything::query_async(hwnd, token, &q);
        true
    }
}

fn utf16_to_char_index(s: &str, caret_utf16: usize) -> usize {
    let mut units = 0usize;
    for (i, c) in s.char_indices() {
        if units >= caret_utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    s.chars().count()
}

fn prev_word(s: &str, idx: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut i = idx.min(chars.len());
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    while i > 0 && !chars[i - 1].is_whitespace() {
        i -= 1;
    }
    i
}

fn next_word(s: &str, idx: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = idx.min(n);
    while i < n && chars[i].is_whitespace() {
        i += 1;
    }
    while i < n && !chars[i].is_whitespace() {
        i += 1;
    }
    i
}

// ───────────────────────── 绘制 ─────────────────────────

/// 离屏缓冲：避免把「画到一半」的中间状态暴露到屏幕上。
///
/// 之前直接把窗口 DC 交给 GDI+：一次绘制里先铺圆角背景、再逐行填选中色块、
/// 再逐行写字，每一步都立刻可见。输入时列表内容变、滚动时整屏位移，
/// 中间态肉眼可见 = 就是用户说的「一闪一闪」。
///
/// 现在先画到内存位图，最后 `BitBlt` 一次性贴上去，屏幕只会看到完成态。
struct BackBuffer {
    mem_dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    w: i32,
    h: i32,
}

impl BackBuffer {
    unsafe fn acquire(hdc: HDC, w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.0.is_null() {
            return None;
        }
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        if bmp.0.is_null() {
            let _ = DeleteDC(mem_dc);
            return None;
        }
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        Some(Self { mem_dc, bmp, old_bmp, w, h })
    }

    unsafe fn release(self) {
        let _ = SelectObject(self.mem_dc, self.old_bmp);
        let _ = DeleteObject(HGDIOBJ(self.bmp.0));
        let _ = DeleteDC(self.mem_dc);
    }
}

/// 双缓冲绘制入口：`WM_PAINT` 必须走这里。
unsafe fn paint(hwnd: HWND, hdc: HDC) {

    let mut rc = RECT::default();
    if GetClientRect(hwnd, &mut rc).is_err() {
        return;
    }
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    let Some(buf) = BackBuffer::acquire(hdc, w, h) else {
        // 内存位图创建失败（内存不足等）：退回直画，至少不会白屏
        paint_to(hwnd, hdc);
        return;
    };
    paint_to(hwnd, buf.mem_dc);
    let _ = BitBlt(hdc, 0, 0, buf.w, buf.h, buf.mem_dc, 0, 0, SRCCOPY);
    buf.release();
}

/// 把整个界面画到 `hdc` 上。
///
/// ⚠️ 不要直接把它接到窗口 DC 上 —— 中间状态（先背景、再逐行色块、再文字）
/// 会依次显示，输入/滚动时就能看到闪烁。走 `paint()` 的双缓冲路径。
unsafe fn paint_to(hwnd: HWND, hdc: HDC) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(hdc, &mut g) != GdiplusStatusOk || g.is_null() {
        return;
    }
    let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let _ = GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);

    let pal = palette(&state().cfg.theme);
    let m = *state().m();
    let a = assets();

    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;

    // 整块铺色键色，再由 LWA_COLORKEY 抠成透明。
    let key = state().cfg.theme_keycolor();
    fill_rect(g, key, 0.0, 0.0, w, h);

    // ── 直角矩形 ──
    //
    // 为什么放弃圆角：`LWA_COLORKEY` 只抠「像素值完全等于色键色」的点。
    // GDI+ 抗锯齿会在圆角边缘生成「背景色→色键色」的混合像素，
    // 这些中间值既不等于色键色、也不等于背景色，**永远抠不干净**，
    // 结果就是圆角处一圈暗色阶梯锯齿（试过调半径/边框/双 flag，都无效）。
    //
    // 直角没有这个问题：矩形边界就是像素边界，矩形外全是纯色键色，
    // 抠得干干净净，屏幕上不存在「锯齿」这个概念。
    //
    // 若将来要圆角，只有两条路能真正做到抗锯齿：
    //   ① UpdateLayeredWindow 逐像素 alpha（但与原生 EDIT 子控件不兼容）
    //   ② DwmSetWindowAttribute(DWMWA_WINDOW_CORNER_PREFERENCE)（Win11 系统圆角）
    fill_rect(g, argb(pal.bg, 255), 0.0, 0.0, w, h);
    // 1px 边框：直角下不需要它定义形状，只用于深色桌面上区分窗口边界，故用低对比度
    fill_rect(g, argb(pal.border, 255), 0.0, 0.0, w, 1.0);
    fill_rect(g, argb(pal.border, 255), 0.0, h - 1.0, w, 1.0);
    fill_rect(g, argb(pal.border, 255), 0.0, 0.0, 1.0, h);
    fill_rect(g, argb(pal.border, 255), w - 1.0, 0.0, 1.0, h);

    // 输入行由原生 EDIT 控件自绘，这里不再画文字/光标（否则会出现两份）。

    // 结果列表
    let list_top = m.input_h;
    let (scroll_from, items_len) = {
        let st = state();
        (st.scroll, st.scroll_end())
    };
    // 列表区裁剪：滚动时行不会画到输入行/底部之外
    let list_h = state().list_height();
    let _ = GdipSetClipRectI(g, 0, list_top, w as i32 + 2, list_h + 1, CombineModeReplace);
    for i in scroll_from..items_len {
        let st = state();
        let y = st.row_top(i);
        let rh = st.row_height(i);
        let (title, subtitle, tag, selected) = {
            let it = &st.items[i];
            (it.title.clone(), it.subtitle.clone(), it.tag.clone(), i == st.sel)
        };
        drop(st);

        if selected {
            fill_rect(g, argb(pal.sel_bg, 255), 1.0, y as f32, w - 2.0, rh as f32);
            fill_rect(
                g,
                argb(pal.accent, 255),
                1.0,
                (y + rh / 4) as f32,
                3.0,
                (rh / 2) as f32,
            );
        }
        let fg = if selected { argb(pal.sel_fg, 255) } else { argb(pal.fg, 255) };
        let mid = m.pad + (12.0 * m.scale) as i32;
        let tag_w = (58.0 * m.scale) as i32;
        // 右侧留给类型标签，标题与副标题都在这个范围内排版，互不重叠
        let content_right = w - m.pad as f32 - tag_w as f32;
        let content_w = (content_right - mid as f32).max(40.0);

        // ── 第一行：标题 ──
        // 未选中且有副标题时，标题必须给右侧路径让出空间，
        // 否则长标题会画到路径上去（这就是之前「重叠」的真正原因）。
        let gap = (8.0 * m.scale).max(6.0);
        let sub_avail = if !selected && !subtitle.is_empty() {
            (content_w * 0.45).max(60.0)
        } else {
            0.0
        };
        let title_w = (content_w - sub_avail - if sub_avail > 0.0 { gap } else { 0.0 }).max(40.0);

        let tr = RectF {
            X: mid as f32,
            Y: (y + (m.row_h - m.font) / 2 - 1) as f32,
            Width: title_w,
            Height: (m.font + 8) as f32,
        };
        draw_text(g, &title, a.font_main(), &tr, a.fl(), fg);

        // ── 第二块：路径 ──
        if !subtitle.is_empty() {
            if selected {
                // 选中：路径换行完整显示（最多 3 行，超长再省略）
                let pr = RectF {
                    X: mid as f32,
                    Y: (y + m.row_h - 2) as f32,
                    Width: content_w,
                    Height: (rh - m.row_h + 2) as f32,
                };
                draw_text(g, &subtitle, a.font_sub(), &pr, a.fw(), argb(pal.sub, 255));
            } else {
                // 未选中：路径缩成一行右对齐，宽度就是上面给标题让出后的那段
                let avail = sub_avail;
                let sr = RectF {
                    X: content_right - avail,
                    Y: (y + (m.row_h - m.font_sub) / 2 - 1) as f32,
                    Width: avail,
                    Height: (m.font_sub + 6) as f32,
                };
                draw_text(
                    g,
                    &elide_middle(&subtitle, 60),
                    a.font_sub(),
                    &sr,
                    a.fr(),
                    argb(pal.sub, 255),
                );
            }
        }

        if !tag.is_empty() {
            let tagr = RectF {
                X: w - m.pad as f32 - tag_w as f32,
                Y: (y + m.row_h / 2 - m.font_tag / 2 - 1) as f32,
                Width: tag_w as f32,
                Height: (m.font_tag + 8) as f32,
            };
            draw_text(g, &tag, a.font_tag(), &tagr, a.fr(), argb(pal.tag, 255));
        }
    }

    let _ = GdipResetClip(g);

    // 滚动指示：列表右侧一条细轨道 + 滑块（只在内容超过一页时出现）
    {
        let st = state();
        let total = st.items.len();
        let page = st.page_rows();
        if total > page && page > 0 {
            let track_x = w - (3.0 * m.scale).max(2.0) - 1.0;
            let track_y = list_top as f32 + 2.0;
            let track_h = list_h as f32 - 4.0;
            let bar_w = (3.0 * m.scale).max(2.0);
            fill_rect(g, argb(pal.border, 120), track_x, track_y, bar_w, track_h);
            let ratio = page as f32 / total as f32;
            let thumb_h = (track_h * ratio).max(16.0);
            let max_scroll = total - page;
            let prog = if max_scroll == 0 {
                0.0
            } else {
                st.scroll as f32 / max_scroll as f32
            };
            let thumb_y = track_y + (track_h - thumb_h) * prog;
            fill_rect(g, argb(pal.tag, 200), track_x, thumb_y, bar_w, thumb_h);
        }
    }

    // toast
    if let Some(msg) = state().toast.clone() {
        let tr = RectF {
            X: m.pad as f32,
            Y: (h - m.font_sub as f32 - 8.0).max(list_top as f32),
            Width: w - m.pad as f32 * 2.0,
            Height: (m.font_sub + 8) as f32,
        };
        draw_text(g, &msg, a.font_sub(), &tr, a.fr(), argb(pal.accent, 255));
    }

    let _ = GdipDeleteGraphics(g);
}

unsafe fn fill_rect(g: *mut GpGraphics, color: u32, x: f32, y: f32, w: f32, h: f32) {
    let mut brush: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(color, &mut brush) != GdiplusStatusOk || brush.is_null() {
        return;
    }
    let _ = GdipFillRectangle(g, brush as *mut GpBrush, x, y, w, h);
    let _ = GdipDeleteBrush(brush as *mut GpBrush);
}

unsafe fn round_rect(
    g: *mut GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: Option<u32>,
    stroke: Option<(u32, f32)>,
) {
    let mut path: *mut GpPath = null_mut();
    if GdipCreatePath(FillModeAlternate, &mut path) != GdiplusStatusOk || path.is_null() {
        return;
    }
    add_round_rect_path(path, x, y, w, h, r);

    if let Some(c) = fill {
        let mut brush: *mut GpSolidFill = null_mut();
        if GdipCreateSolidFill(c, &mut brush) == GdiplusStatusOk && !brush.is_null() {
            let _ = GdipFillPath(g, brush as *mut GpBrush, path);
            let _ = GdipDeleteBrush(brush as *mut GpBrush);
        }
    }
    if let Some((c, t)) = stroke {
        let mut pen: *mut GpPen = null_mut();
        if GdipCreatePen1(c, t, UnitPixel, &mut pen) == GdiplusStatusOk && !pen.is_null() {
            let _ = GdipDrawPath(g, pen, path);
            let _ = GdipDeletePen(pen);
        }
    }
    let _ = GdipDeletePath(path);
}

/// 四条直线 + 四段圆弧手工拼圆角，不依赖版本间差异较大的 AddPathRoundRectangle。
unsafe fn add_round_rect_path(path: *mut GpPath, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let d = r * 2.0;
    let _ = GdipAddPathLine(path, x + r, y, x + w - r, y);
    let _ = GdipAddPathArc(path, x + w - d, y, d, d, -90.0, 90.0);
    let _ = GdipAddPathLine(path, x + w, y + r, x + w, y + h - r);
    let _ = GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    let _ = GdipAddPathLine(path, x + w - r, y + h, x + r, y + h);
    let _ = GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
    let _ = GdipAddPathLine(path, x, y + h - r, x, y + r);
    let _ = GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    let _ = GdipClosePathFigure(path);
}

unsafe fn draw_text(
    g: *mut GpGraphics,
    text: &str,
    font: *const GpFont,
    rect: &RectF,
    fmt: *const GpStringFormat,
    color: u32,
) {
    if text.is_empty() || font.is_null() {
        return;
    }
    let wtext = to_wide(text);
    let mut brush: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(color, &mut brush) != GdiplusStatusOk || brush.is_null() {
        return;
    }
    let _ = GdipDrawString(
        g,
        pcwstr(&wtext),
        (wtext.len() - 1) as i32,
        font,
        rect,
        fmt,
        brush as *const GpBrush,
    );
    let _ = GdipDeleteBrush(brush as *mut GpBrush);
}

/// 设置 toast 并 1.2 秒后清除。
pub fn set_toast(hwnd: HWND, msg: impl Into<String>) {
    unsafe {
        state().toast = Some(msg.into());
        let _ = SetTimer(hwnd, TIMER_TOAST, 1200, None);
        invalidate(hwnd);
    }
}

/// 路径专用省略：优先保留末尾文件名，从中间截。
/// 上限放宽到 120，普通路径基本能完整显示。
pub fn elide_path(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    let head = (max - 3) / 3;
    let tail = max - 3 - head;
    let mut out = String::new();
    out.extend(chars[..head].iter());
    out.push_str("...");
    out.extend(chars[chars.len() - tail..].iter());
    out
}

/// 中间省略路径显示。
pub fn elide_middle(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    let head = (max - 3) / 2;
    let tail = max - 3 - head;
    let mut out = String::new();
    out.extend(chars[..head].iter());
    out.push_str("...");
    out.extend(chars[chars.len() - tail..].iter());
    out
}

// State 的 cfg 提供色键
pub trait ThemeKey {
    fn theme_keycolor(&self) -> u32;
    fn key_colorref(&self) -> COLORREF;
}
impl ThemeKey for crate::config::Config {
    /// 圆角外的色键色，返回 **GDI+ 的 ARGB**（供 `fill_rect` 铺底）。
    ///
    /// ⚠️ alpha 必须是 255。曾经返回 `0x0001_02_03`，高字节是 0 →
    /// GDI+ 认为是「完全透明」，铺底等于没画，离屏位图留的是初始黑色。
    /// 同时 `COLORREF(0x0001_02_03)` 是 BGR 排列 = RGB(3,2,1)，
    /// 与 ARGB 的解读不一致 → 色键抠不到任何像素 → 角落保持纯黑。
    /// 深色桌面上那个黑方块就让圆角看起来像直角。
    ///
    /// 现在固定 `0xFF01_02_03`（不透明，近黑蓝），并配 `key_colorref()` 使用。
    fn theme_keycolor(&self) -> u32 {
        0xFF01_02_03
    }

    /// 与 `theme_keycolor()` 同色的 `COLORREF`，供 `SetLayeredWindowAttributes` 用。
    ///
    /// `SetLayeredWindowAttributes` 只比对 RGB 三个字节（忽略 alpha），
    /// 所以这里必须给 BGR 排列的 `0x00030201`，才能和 ARGB `0xFF010203` 对上。
    fn key_colorref(&self) -> COLORREF {
        COLORREF(0x0003_02_01)
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    fn st_with(n: usize, page: usize) -> State {
        let mut cfg = crate::config::Config::default();
        cfg.max_results = page;
        let mut st = State::new(cfg, crate::apps::AppIndex::empty(), 1.0);
        for i in 0..n {
            st.items.push(crate::model::Item {
                title: format!("item{}", i),
                // 短路径：只占一行，不会触发选中行展开
                subtitle: format!("C:\\{}", i),
                tag: "RUN".to_string(),
                action: crate::model::Action::None,
            });
        }
        st
    }

    /// 回归：列表底部不得留白。
    ///
    /// 曾经 `list_height` = 行数 × 行高 + 固定预留最坏情况(3 行路径)，
    /// 但选中行路径常常只有 1 行 → 底部多出 2 行空白（36px）。
    /// 现在必须是「视口内各行实际高度之和」。
    #[test]
    fn list_height_equals_sum_of_row_heights() {
        let st = st_with(10, 10);
        let expect: i32 = (0..st.items.len()).map(|i| st.row_height(i)).sum();
        assert_eq!(st.list_height(), expect, "列表高度与实际行高之和不一致（会留白）");
    }

    /// 具体数值：1 行输入区 + 10 行（选中行多 20px）+ pad + dragbar。
    #[test]
    fn full_page_height_has_no_extra_blank() {
        let st = st_with(10, 10);
        let m = *st.m();
        let expect = m.input_h + st.list_height() + m.pad + m.dragbar_h;
        assert_eq!(st.total_height(), expect);
        // 选中行(展开) + 9 个普通行，不应再额外多出两行
        let rows_sum = st.row_height(0) + 9 * m.row_h;
        assert_eq!(st.list_height(), rows_sum);
    }

    /// 候选数少于页行数时，高度只包住实际行数，不撑满整页。
    #[test]
    fn shrinks_when_fewer_items_than_page() {
        let few = st_with(3, 10);
        let full = st_with(10, 10);
        assert!(few.list_height() < full.list_height());
    }

    /// 长路径触发多行展开时，高度要跟着长，保证路径不被裁掉。
    #[test]
    fn grows_with_multi_line_path() {
        let mut st = st_with(5, 10);
        // 造一个超长路径让 path_lines 达到上限
        st.items[0].subtitle = "C:\\".to_string() + &"verylongsegment\\".repeat(30);
        assert!(st.path_lines(0) > 1, "测试前提：长路径应占多行");
        let short = st_with(5, 10);
        assert!(
            st.list_height() > short.list_height(),
            "长路径未撑高列表，路径会被裁掉"
        );
    }

    /// 空列表也要有最小高度，不能塌成 0。
    #[test]
    fn empty_list_has_min_height() {
        let st = st_with(0, 10);
        assert!(st.list_height() > 0);
    }

    /// 回归：不能让「候选从多到少」导致窗口反复涨缩。
    ///
    /// 曾经每敲一个字都会经历「本地候选少 → 窗口缩 → Everything 结果回来 → 窗口涨」，
    /// 一缩一涨肉眼可见就是输入闪烁。修法是查询在飞行中时只允许变高、不许变矮。
    /// 这里锁定前提：少量候选与满页候选的高度确实差很多（所以必须抑制中间态）。
    #[test]
    fn shrink_is_large_enough_to_be_visible() {
        let few = st_with(1, 10);
        let full = st_with(10, 10);
        let delta = full.list_height() - few.list_height();
        // 差一屏以上，肉眼必然可见 —— 所以过渡态必须抑制
        assert!(
            delta > 200,
            "少量候选与满页高度差只有 {}px，与「输入闪烁」的现象不符",
            delta
        );
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    /// 色键色必须是**不透明**的 ARGB（alpha=255）。
    ///
    /// 曾经返回 `0x00010203`，高字节 0 → GDI+ 认为完全透明，
    /// 铺底等于没画，离屏位图留初始黑色 → 角落成黑块 → 圆角看起来像直角。
    #[test]
    fn key_color_is_opaque_argb() {
        let cfg = crate::config::Config::default();
        let argb_val = cfg.theme_keycolor();
        assert_eq!(
            argb_val >> 24,
            0xFF,
            "色键色 alpha 必须 255，实际 0x{:02X}",
            argb_val >> 24
        );
    }

    /// `theme_keycolor()`(ARGB) 与 `key_colorref()`(BGR) 必须描述同一个颜色。
    ///
    /// 两者对不上时：铺底画的是 A 色，`SetLayeredWindowAttributes` 抠的是 B 色，
    /// 结果一个像素都抠不掉，透明失效。
    #[test]
    fn key_colorref_matches_argb() {
        let cfg = crate::config::Config::default();
        let a = cfg.theme_keycolor();
        let c = cfg.key_colorref();
        // ARGB → 取 RGB 三字节；COLORREF 的布局是 0x00BBGGRR
        let argb_r = ((a >> 16) & 0xFF) as u8;
        let argb_g = ((a >> 8) & 0xFF) as u8;
        let argb_b = (a & 0xFF) as u8;
        let cref_r = (c.0 & 0xFF) as u8;
        let cref_g = ((c.0 >> 8) & 0xFF) as u8;
        let cref_b = ((c.0 >> 16) & 0xFF) as u8;
        assert_eq!(
            (argb_r, argb_g, argb_b),
            (cref_r, cref_g, cref_b),
            "色键的 ARGB 与 COLORREF 描述的颜色不一致"
        );
    }

    /// 边框对比度：直角方案下**不需要高对比**，但也不能完全看不见。
    ///
    /// 圆角方案曾要求 `border - bg >= 40`（靠边框轮廓「显出」圆角）。
    /// 但高对比边框在直角下会变成一圈显眼的框线，用户反馈「多了一圈直角框线」。
    /// 现在只要「能分辨出窗口边界」即可，取一个小正值区间。
    #[test]
    fn border_hint_is_subtle_but_present() {
        let bg = (DARK.bg.0 & 0xFF) as i32;
        let border = (DARK.border.0 & 0xFF) as i32;
        let delta = border - bg;
        assert!(delta > 0, "边框不应与背景同色（会看不出窗口边界）");
        assert!(
            delta <= 40,
            "边框对比度 {} 过高，直角下会变成显眼的框线",
            delta
        );
    }
}
