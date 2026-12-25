//! 极简多语言：中文 / 英文。
//!
//! 做法就是 `t("中文", "English")`：文案直接写在调用点，不做 key 表。
//! 当前语言存一个全局原子量，`init` 在启动时按配置（或系统语言）设定。
//!
//! ⚠️ 不改行为契约里的 `Kind` 名（`run` / `web` / `search` / `dir` / `cmd`）
//! 和候选项 `tag`（`RUN` / `WEB` / …）—— 它们是配置/契约的一部分，不随语言变。

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    /// 写进配置的值。
    pub fn as_config(&self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    /// 菜单里显示的名字（各用母语写，不随当前语言变）。
    pub fn label(&self) -> &'static str {
        match self {
            Lang::Zh => "中文",
            Lang::En => "English",
        }
    }
}

/// 0 = 中文（默认），1 = 英文。
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Lang::En
    } else {
        Lang::Zh
    }
}

pub fn set(lang: Lang) {
    CURRENT.store(
        match lang {
            Lang::Zh => 0,
            Lang::En => 1,
        },
        Ordering::Relaxed,
    );
}

/// 配置里的语言值 → `Lang`；空 / 未知返回 `None`（调用方回落到系统语言）。
pub fn from_config(v: &str) -> Option<Lang> {
    match v.trim().to_ascii_lowercase().as_str() {
        "zh" | "cn" | "zh-cn" | "chinese" => Some(Lang::Zh),
        "en" | "en-us" | "english" => Some(Lang::En),
        _ => None,
    }
}

/// 按当前语言取文案。
///
/// 参数是 `&str`（不是 `&'static str`），所以可以直接接 `&format!(...)`：
/// `t(&format!("已保存：{}", k), &format!("Saved: {}", k))`。
pub fn t<'a>(zh: &'a str, en: &'a str) -> &'a str {
    match current() {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

/// 解析初始语言：配置里有就用配置，否则用给定的系统语言。
/// 返回 `(语言, 是否需要在配置里落盘)`。
pub fn resolve(configured: &str, system: Lang) -> (Lang, bool) {
    match from_config(configured) {
        Some(l) => (l, false),
        None => (system, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_config_values() {
        assert_eq!(from_config("zh"), Some(Lang::Zh));
        assert_eq!(from_config(" EN "), Some(Lang::En));
        assert_eq!(from_config(""), None);
        assert_eq!(from_config("fr"), None);
    }

    #[test]
    fn resolve_falls_back_to_system_and_flags_persist() {
        assert_eq!(resolve("", Lang::En), (Lang::En, true));
        assert_eq!(resolve("fr", Lang::Zh), (Lang::Zh, true));
        assert_eq!(resolve("en", Lang::Zh), (Lang::En, false));
    }

    #[test]
    fn t_follows_current() {
        let old = current();
        set(Lang::Zh);
        assert_eq!(t("中文", "English"), "中文");
        set(Lang::En);
        assert_eq!(t("中文", "English"), "English");
        set(old);
    }
}
