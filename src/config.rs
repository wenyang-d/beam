//! 配置：`%APPDATA%\Beam\config.json`，UTF-8，改完即存。

use crate::model::{Kind, Shortcut};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 唤起热键，例如 `ALT+SPACE`
    pub hotkey: String,
    /// `dark` / `light`
    pub theme: String,
    /// 0.3 ~ 1.0
    pub opacity: f32,
    /// 一页显示几行候选（窗口列表区高度按它算，多出来的靠滚动翻页）
    pub max_results: usize,
    /// 默认搜索引擎模板，`{q}` 为占位符
    pub default_search: String,
    /// 在鼠标所在屏幕弹出（false 时在主屏）
    pub open_at_cursor: bool,
    /// 资源管理器多选时的行为：
    ///   `first` 取第一个 / `last` 取最后一个 / `all` 全部（空格拼接）/ `none` 留空
    pub multi_select: String,
    /// 是否把开始菜单应用纳入结果
    pub show_apps: bool,
    /// 窗口宽度（逻辑像素）
    pub width: i32,
    /// 窗口宽度上限（用户拖动缩放的最大值）
    pub width_max: i32,
    /// 记住的窗口位置；None 表示按默认居中
    pub pos_x: Option<i32>,
    pub pos_y: Option<i32>,
    /// cmd 型快捷方式的工作目录
    pub cmd_workdir: String,
    /// Everything.exe 的完整路径。配置后候选列表会接入 Everything 搜索；
    /// 留空则不启用（也不去拉进程）。
    pub everything_path: String,
    /// 界面语言：`zh` / `en`。空字符串 = 未设置（启动时按系统语言定并落盘）。
    pub lang: String,
    /// 正文字号（逻辑像素）
    pub font_size: i32,
    pub shortcuts: Vec<Shortcut>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "ALT+SPACE".to_string(),
            theme: "dark".to_string(),
            opacity: 0.95,
            max_results: 10,
            default_search: "https://cn.bing.com/search?q={q}".to_string(),
            open_at_cursor: false,
            multi_select: "first".to_string(),
            show_apps: true,
            width: 520,
            width_max: 1600,
            pos_x: None,
            pos_y: None,
            cmd_workdir: String::new(),
            everything_path: String::new(),
            lang: String::new(),
            font_size: 14,
            shortcuts: Vec::new(),
        }
    }
}

impl Config {
    pub fn dir() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("Beam")
    }

    pub fn path() -> PathBuf {
        Self::dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut cfg = match std::fs::read(&path) {
            Ok(bytes) => {
                // 容忍 UTF-8 BOM
                let text = String::from_utf8_lossy(&bytes);
                let text = text.trim_start_matches('\u{feff}');
                serde_json::from_str::<Config>(text).unwrap_or_else(|e| {
                    crate::win::log_line(&format!("config.json 解析失败（{}），使用默认配置", e));
                    Config::default()
                })
            }
            Err(_) => {
                let cfg = Config::default();
                cfg.save();
                cfg
            }
        };
        cfg.normalize();
        cfg
    }

    pub fn normalize(&mut self) {
        self.opacity = self.opacity.clamp(0.3, 1.0);
        self.max_results = self.max_results.clamp(1, 40);
        self.width_max = self.width_max.clamp(520, 3000);
        self.width = self.width.clamp(320, self.width_max);
        self.font_size = self.font_size.clamp(10, 28);
        self.everything_path = self.everything_path.trim().to_string();
        // 语言只认 zh / en；其他值归零，启动时回落到系统语言
        self.lang = match crate::i18n::from_config(&self.lang) {
            Some(l) => l.as_config().to_string(),
            None => String::new(),
        };
        if self.theme != "light" {
            self.theme = "dark".to_string();
        }
        if self.hotkey.trim().is_empty() {
            self.hotkey = "ALT+SPACE".to_string();
        }
        if !matches!(self.multi_select.as_str(), "first" | "last" | "all" | "none" | "empty") {
            self.multi_select = "first".to_string();
        }
    }

    pub fn save(&self) {
        let dir = Self::dir();
        let _ = std::fs::create_dir_all(&dir);
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                let path = Self::path();
                if let Err(e) = std::fs::write(&path, text) {
                    crate::win::log_line(&format!("写入 {} 失败: {}", path.display(), e));
                }
            }
            Err(e) => crate::win::log_line(&format!("序列化配置失败: {}", e)),
        }
    }

    /// 最小宽度（物理像素）
    pub fn width_min_px(&self, scale: f32) -> i32 {
        (320.0 * scale).round() as i32
    }

    /// 最大宽度（物理像素）
    pub fn width_max_px(&self, scale: f32) -> i32 {
        (self.width_max as f32 * scale).round() as i32
    }

    pub fn find(&self, key: &str) -> Option<&Shortcut> {
        self.shortcuts
            .iter()
            .find(|s| s.key.eq_ignore_ascii_case(key.trim()))
    }

    pub fn upsert(&mut self, key: &str, kind: Kind, target: &str) {
        let key = key.trim();
        if let Some(s) = self.shortcuts.iter_mut().find(|s| s.key.eq_ignore_ascii_case(key)) {
            s.kind = kind;
            s.target = target.to_string();
        } else {
            self.shortcuts.push(Shortcut {
                key: key.to_string(),
                kind,
                target: target.to_string(),
                args: String::new(),
            });
        }
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.shortcuts.len();
        self.shortcuts.retain(|s| !s.key.eq_ignore_ascii_case(key.trim()));
        before != self.shortcuts.len()
    }

    /// 读取磁盘配置 → 改 → 落盘（避免与内存态不一致）。
    fn mutate<F: FnOnce(&mut Self) -> bool>(f: F) -> Result<(), String> {
        let mut cfg = Self::load();
        if !f(&mut cfg) {
            return Err(crate::i18n::t("没有变化", "No changes").to_string());
        }
        cfg.save();
        Ok(())
    }

    pub fn save_shortcut(sc: &crate::model::Shortcut) -> Result<(), String> {
        let key = sc.key.clone();
        let kind = sc.kind;
        let target = sc.target.clone();
        Self::mutate(move |cfg| {
            cfg.upsert(&key, kind, &target);
            true
        })
    }

    /// 只更新窗口几何信息（位置/宽度），其它字段以磁盘为准。
    pub fn save_geometry(x: i32, y: i32, width: i32) {
        let mut cfg = Self::load();
        cfg.pos_x = Some(x);
        cfg.pos_y = Some(y);
        cfg.width = width;
        cfg.save();
    }

    pub fn delete_shortcut(key: &str) -> Result<(), String> {
        let key = key.to_string();
        Self::mutate(move |cfg| cfg.remove(&key))
    }

    /// 导出到指定文件（纯 JSON，不含日志等旁路数据）。
    pub fn export_to(path: &std::path::Path) -> Result<(), String> {
        let cfg = Self::load();
        let text = serde_json::to_string_pretty(&cfg)
            .map_err(|e| crate::i18n::t(&format!("序列化失败：{}", e), &format!("Serialize failed: {}", e)).to_string())?;
        std::fs::write(path, text).map_err(|e| {
            crate::i18n::t(
                &format!("写入 {} 失败：{}", path.display(), e),
                &format!("Write {} failed: {}", path.display(), e),
            )
            .to_string()
        })
    }

    /// 从文件导入并落盘。
    /// 解析失败直接报错不动原配置；成功后返回导入了多少条快捷方式。
    pub fn import_from(path: &std::path::Path) -> Result<usize, String> {
        let bytes = std::fs::read(path).map_err(|e| {
            crate::i18n::t(&format!("读取失败：{}", e), &format!("Read failed: {}", e)).to_string()
        })?;
        let text = String::from_utf8_lossy(&bytes);
        let mut cfg = Self::from_json(&text)?;
        cfg.normalize();
        let n = cfg.shortcuts.len();
        cfg.save();
        Ok(n)
    }

    /// 把外部 JSON 文本解析成配置（容忍 BOM，缺失字段走默认值）。
    /// 不碰磁盘，便于单测。
    pub fn from_json(text: &str) -> Result<Config, String> {
        let text = text.trim_start_matches('\u{feff}');
        serde_json::from_str::<Config>(text).map_err(|e| {
            crate::i18n::t(
                &format!("不是合法的配置 JSON：{}", e),
                &format!("Not a valid config JSON: {}", e),
            )
            .to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 导出 → 导入往返内容一致（快捷方式逐条比对）。
    #[test]
    fn json_roundtrip_preserves_shortcuts() {
        let mut cfg = Config::default();
        cfg.max_results = 12;
        cfg.upsert("py", Kind::Run, "C:\\Python\\python.exe");
        cfg.upsert("bd", Kind::Search, "https://x.com/s?wd={q}");
        let text = serde_json::to_string_pretty(&cfg).unwrap();

        let mut back = Config::from_json(&text).expect("应能解析回来");
        back.normalize();
        assert_eq!(back.max_results, 12);
        assert_eq!(back.shortcuts.len(), 2);
        assert_eq!(back.find("bd").unwrap().target, "https://x.com/s?wd={q}");
        assert_eq!(back.find("bd").unwrap().kind, Kind::Search);
    }

    /// 带 BOM 的文件也能导入（记事本另存常见）。
    #[test]
    fn from_json_tolerates_bom() {
        let text = "\u{feff}{\"hotkey\":\"ALT+Q\"}";
        let cfg = Config::from_json(text).expect("BOM 不应导致解析失败");
        assert_eq!(cfg.hotkey, "ALT+Q");
    }

    /// 缺失字段走默认值，不会因为老版本配置少字段就整体失败。
    #[test]
    fn from_json_fills_missing_fields() {
        let cfg = Config::from_json("{\"shortcuts\":[{\"key\":\"a\",\"target\":\"b.exe\"}]}")
            .expect("应容忍缺失字段");
        assert_eq!(cfg.theme, "dark");
        assert_eq!(cfg.shortcuts.len(), 1);
        assert_eq!(cfg.shortcuts[0].kind, Kind::Run); // serde default
    }

    /// 非 JSON / 结构不符必须报错，不能静默覆盖原配置。
    #[test]
    fn from_json_rejects_garbage() {
        assert!(Config::from_json("not json").is_err());
        assert!(Config::from_json("{\"shortcuts\":\"oops\"}").is_err());
    }

    /// 越界值被钳制，导入脏数据不会把窗口撑爆。
    #[test]
    fn normalize_clamps_imported_values() {
        let mut cfg = Config::from_json(
            "{\"max_results\":9999,\"opacity\":5.0,\"font_size\":1,\"theme\":\"neon\"}",
        )
        .unwrap();
        cfg.normalize();
        assert_eq!(cfg.max_results, 40);
        assert_eq!(cfg.opacity, 1.0);
        assert_eq!(cfg.font_size, 10);
        assert_eq!(cfg.theme, "dark");
    }

    /// 真实文件往返：export_to 写盘 → import_from 读回，会改 APPDATA，
    /// 所以测试里先备份原文件、结束再还原。
    #[test]
    fn export_import_roundtrip_on_disk() {
        let original = Config::path();
        let backup = std::fs::read(&original).ok();

        let mut cfg = Config::load();
        cfg.max_results = 15;
        cfg.upsert("zz_test_key", Kind::Web, "https://example.com");
        cfg.save();

        let tmp = std::env::temp_dir().join("beam_export_test.json");
        Config::export_to(&tmp).expect("导出应成功");
        assert!(tmp.exists(), "导出文件未生成");

        Config::delete_shortcut("zz_test_key").ok();
        let n = Config::import_from(&tmp).expect("导入应成功");
        assert!(n >= 1);
        let back = Config::load();
        assert_eq!(back.max_results, 15);
        assert!(back.find("zz_test_key").is_some(), "导入后快捷方式丢失");
        let _ = std::fs::remove_file(&tmp);

        match backup {
            Some(bytes) => {
                let _ = std::fs::write(&original, bytes);
            }
            None => {
                let _ = std::fs::remove_file(&original);
            }
        }
    }
}
