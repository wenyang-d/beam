//! 应用图标：把 SVG 栅格化出的 ICO 编进 exe，运行时造 HICON。
//!
//! **为什么不用 build.rs + .rc**：
//! `windres` 不在本项目的构建链里（gnu target 的 self-contained 目录没有它），
//! 引入 embed-resource / winres 又会多一个构建期依赖。而图标只是几条 Win32 调用
//! 的事：`include_bytes!` 编进二进制 → 解析 ICO 目录 → `CreateIconFromResourceEx`
//! 造出 HICON。仍然是单文件、零 DLL、零构建依赖。
//!
//! ## 两套图标（不是一张图的两个尺寸）
//!
//! | 常量 | 图 | 用在哪 |
//! |---|---|---|
//! | [`MARK`] | 蓝黑圆角方块 + `->` | 窗口类图标（任务栏 / Alt-Tab）—— 品牌标记 |
//! | [`TRAY`] | 只要 `->`，透明底 | 系统托盘 —— 托盘惯例是纯字形，方块会浪费整个 16px 槽位 |
//!
//! 生产链：`tools/gen_icon_svg.py`（矢量主稿）→ `tools/rasterize_icon.py`
//! （headless Chrome 按真实像素逐档渲染）→ `assets/beam-{mark,tray}.ico`。
//!
//! ⚠️ ICO 里 <=64px 的帧必须是 **BMP/DIB** 编码：`CreateIconFromResourceEx`
//! 对 PNG 帧在部分系统上返回 NULL（只有 Explorer 读文件图标时支持 PNG 帧）。
//! 见 `tools/ico_writer.py`，并有一条单测守着。

use windows::Win32::UI::WindowsAndMessaging::{CreateIconFromResourceEx, HICON, LR_DEFAULTCOLOR};

/// 品牌标记：蓝黑圆角方块 + `->`。窗口类 / 任务栏 / Alt-Tab。
const MARK: &[u8] = include_bytes!("../../assets/beam-mark.ico");
/// 托盘字形：透明底 + `->`。
const TRAY: &[u8] = include_bytes!("../../assets/beam-tray.ico");

/// 取品牌标记图标（窗口类用）。
pub fn mark(want: u32) -> Option<HICON> {
    load_from(MARK, want)
}

/// 取托盘图标（系统托盘用）。
pub fn tray(want: u32) -> Option<HICON> {
    load_from(TRAY, want)
}

/// 从指定 ICO 里挑一帧造 HICON。
///
/// `want` 是希望的边长（像素）。没找到就退回目录里最接近的那帧 ——
/// 系统会自己缩放到需要的大小，总比没有图标好。
fn load_from(ico: &'static [u8], want: u32) -> Option<HICON> {
    let frame = pick_frame(ico, want)?;
    unsafe {
        CreateIconFromResourceEx(
            frame,               // 单帧图像数据（含 BITMAPINFOHEADER）
            true,                // fIcon
            0x0003_0000,         // dwVer = 0x00030000
            want as i32,
            want as i32,
            LR_DEFAULTCOLOR,
        )
        .ok()
    }
}

/// 解析 ICO 目录，返回最合适那帧的原始字节。
///
/// ICO 结构：ICONDIR(6B) + ICONDIRENTRY[count](16B each) + 图像数据。
/// 每项 `bWidth/0 表示 256`，`dwBytesInRes` 是数据长度，`dwImageOffset` 是偏移。
fn pick_frame(ico: &'static [u8], want: u32) -> Option<&'static [u8]> {
    let b = ico;
    if b.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([b[4], b[5]]) as usize;

    let mut best: Option<(i64, usize, usize)> = None; // (偏离度, 偏移, 长度)
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > b.len() {
            return None;
        }
        let w = if b[off] == 0 { 256u32 } else { b[off] as u32 };
        let len = u32::from_le_bytes([b[off + 8], b[off + 9], b[off + 10], b[off + 11]]) as usize;
        let data_off =
            u32::from_le_bytes([b[off + 12], b[off + 13], b[off + 14], b[off + 15]]) as usize;
        if data_off + len > b.len() {
            return None;
        }
        // 偏好「刚好够大」的帧：偏小扣分更重（放大会糊）
        let score = if w >= want {
            (w - want) as i64
        } else {
            (want - w) as i64 * 4
        };
        if best.map_or(true, |(s, _, _)| score < s) {
            best = Some((score, data_off, len));
        }
    }
    let (_, off, len) = best?;
    Some(&b[off..off + len])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两套内嵌 ICO 都要能被解析出帧。
    #[test]
    fn both_icos_have_parseable_frames() {
        for (name, bytes) in [("mark", MARK), ("tray", TRAY)] {
            assert!(bytes.len() > 1024, "{} 图标太小，可能没被 include 进去", name);
            assert!(pick_frame(bytes, 16).is_some(), "{} 解析不出 16px 帧", name);
            assert!(pick_frame(bytes, 256).is_some(), "{} 解析不出 256px 帧", name);
        }
    }

    /// 挑帧要挑「够用且不浪费」的：16 请求不该拿到 256 的数据。
    #[test]
    fn pick_frame_prefers_close_size() {
        let f16 = pick_frame(TRAY, 16).unwrap();
        let f256 = pick_frame(TRAY, 256).unwrap();
        assert!(
            f16.len() < f256.len(),
            "16px 帧应比 256px 帧小（拿到 {} vs {}）",
            f16.len(),
            f256.len()
        );
    }

    /// 帧数据以 BITMAPINFOHEADER 开头（biSize=40），不是 PNG 签名。
    /// 这条守住 `CreateIconFromResourceEx` 能用的前提。
    #[test]
    fn small_frames_are_dib_not_png() {
        for (name, bytes) in [("mark", MARK), ("tray", TRAY)] {
            let f = pick_frame(bytes, 32).unwrap();
            assert_eq!(
                u32::from_le_bytes([f[0], f[1], f[2], f[3]]),
                40,
                "{} 的 32px 帧必须是 DIB（biSize=40），PNG 帧托盘图标会创建失败",
                name
            );
        }
    }

    /// 真调一次 Win32：两套图标在各常用尺寸都能造出 HICON。
    /// 这是「图标真能用」的唯一硬证据（上面几条只验证字节格式）。
    #[test]
    fn creates_real_hicons() {
        for px in [16, 24, 32, 48] {
            for (name, h) in [("mark", mark(px)), ("tray", tray(px))] {
                assert!(h.is_some(), "{} 在 {}px 造 HICON 失败", name, px);
                if let Some(h) = h {
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(h);
                    }
                }
            }
        }
    }
}
