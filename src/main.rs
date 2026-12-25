//! Beam — 极简 Windows 快捷启动器（参考 capslock-plus Qbar，无 AHK 依赖）。

#![allow(dead_code)]
// 关键：告诉链接器这是 GUI 程序，不分配控制台，避免任务栏多出一个控制台窗口。
#![windows_subsystem = "windows"]

mod app;
mod apps;
mod config;
mod fsutil;
mod i18n;
mod model;
mod pinyin;
mod win;

fn main() {
    app::main_entry();
}
