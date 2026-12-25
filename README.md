# Beam

Windows 上的极简键盘启动器，对标 capslock-plus 的 Qbar，**不依赖 AutoHotkey**。

- 单文件 exe，免安装，idle 内存目标 < 15MB
- `Alt+Space` 唤起无边框搜索框
- `key -> 目标` 一句话定义快捷方式，回车即存
- 唤起时自动抓上下文（资源管理器选中的文件 / 其它程序选中的文字）

## 快速开始

```bash
export PATH="/c/Program Files/Rust stable GNU 1.96/bin:/c/Program Files/Rust stable GNU 1.96/lib/rustlib/x86_64-pc-windows-gnu/bin/self-contained:$PATH"
cargo build --release --target x86_64-pc-windows-gnu

./target/x86_64-pc-windows-gnu/release/beam.exe
```

`Alt+Space` 唤起，然后：

| 输入 | 效果 |
|---|---|
| `py -> C:\Windows\System32\notepad.exe` | 保存快捷方式 `py` |
| `py` ⏎ | 启动记事本 |
| `bd ->web https://www.baidu.com/s?wd={q}` | 保存搜索模板 |
| `bd 你好` ⏎ | 浏览器搜索「你好」 |
| `py ->` ⏎ | 删除 `py` |

配置文件：`%APPDATA%\Beam\config.json`（手改后托盘右键「重载配置」）。
日志：`%APPDATA%\Beam\beam.log`。

## 状态

**可构建、可运行。**

| 项 | 实测结果 |
|---|---|
| 构建 | `cargo build --release --target x86_64-pc-windows-gnu` 通过（GNU 工具链自带链接器，零额外依赖） |
| 体积 | `beam.exe` ≈ **459 KB**（strip + LTO + opt-level="s"） |
| 内存 | Private ≈ **6.5 MB**，WorkingSet ≈ 26 MB（含共享系统 DLL） |
| 单测 | **13 个全过**（`->` 语法、类型推断、候选构建、匹配排序、URL 编码） |
| 启动 | 日志正常、`config.json` 自动生成、开始菜单索引 121 条 |

