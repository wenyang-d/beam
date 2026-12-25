//! 纯逻辑层：快捷方式数据模型、`->` 语法解析、匹配与结果构建。
//! 这里不触碰任何 Win32 API，方便单独测试。

use crate::config::Config;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Run,
    Web,
    Search,
    /// 指向一个目录（用资源管理器打开）
    Dir,
    /// 在 cmd 中执行的命令行。目标用反引号包裹，例如 `` `python a.py {q}` ``
    Cmd,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Run => "run",
            Kind::Web => "web",
            Kind::Search => "search",
            Kind::Dir => "dir",
            Kind::Cmd => "cmd",
        }
    }

    pub fn tag(&self) -> &'static str {
        match self {
            Kind::Run => "RUN",
            Kind::Web => "WEB",
            Kind::Search => "SEARCH",
            Kind::Dir => "DIR",
            Kind::Cmd => "CMD",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s.to_ascii_lowercase().as_str() {
            "run" | "qrun" | "path" | "file" | "exe" | "ftp" => Some(Kind::Run),
            "web" | "qweb" | "url" => Some(Kind::Web),
            "search" | "qsearch" => Some(Kind::Search),
            "dir" | "folder" | "directory" => Some(Kind::Dir),
            "cmd" | "shell" | "run_cmd" | "sh" => Some(Kind::Cmd),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shortcut {
    pub key: String,
    #[serde(default = "default_kind")]
    pub kind: Kind,
    pub target: String,
    #[serde(default)]
    pub args: String,
}

fn default_kind() -> Kind {
    Kind::Run
}

/// 结果项被选中后要做的事。
#[derive(Clone, Debug)]
pub enum Action {
    /// 执行某个已定义的快捷方式（可带参数，参数会替换目标里的 {q}）
    ExecShortcut { key: String, param: Option<String> },
    /// 保存一条新的快捷方式定义
    Save { key: String, kind: Kind, target: String },
    /// 删除一条快捷方式
    Delete { key: String },
    /// 用默认搜索引擎搜索
    SearchWeb { template: String, q: String },
    /// 直接打开路径 / URL（例如路径补全、目录浏览）
    Open(String),
    /// 什么都不做（提示行）
    None,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
    pub tag: String,
    pub action: Action,
}

impl Item {
    fn new(title: impl Into<String>, subtitle: impl Into<String>, tag: impl Into<String>, action: Action) -> Self {
        Self { title: title.into(), subtitle: subtitle.into(), tag: tag.into(), action }
    }
}

/// 判断一个目标字符串更可能是「程序/路径」还是「网址」。
pub fn detect_kind(target: &str) -> Kind {
    let t = target.trim();
    // 反引号包裹 = cmd 指令，优先级最高（内部可以是任意内容）
    if is_cmd_literal(t) {
        return Kind::Cmd;
    }
    let lower = t.to_ascii_lowercase();
    if t.contains("{q}") {
        // 带查询占位符的一律当搜索模板
        if lower.starts_with("http") || lower.starts_with("www.") || looks_like_domain(&lower) {
            return Kind::Search;
        }
        return Kind::Search;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
        return Kind::Web;
    }
    if lower.starts_with("ftp://") {
        return Kind::Web;
    }
    if looks_like_domain(&lower) {
        return Kind::Web;
    }
    // 目录优先于「可执行文件」：必须在盘符判断之前，
    // 否则 C:\Windows 这类会被盘符规则提前判成 Run，永远到不了这里。
    if crate::fsutil::is_dir(t) {
        return Kind::Dir;
    }
    // 带盘符或反斜杠、或路径真实存在 → 程序/路径
    let bytes = t.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Kind::Run;
    }
    if t.contains('\\') || t.starts_with("\\\\") {
        return Kind::Run;
    }
    if crate::fsutil::path_exists(t) {
        return Kind::Run;
    }
    // 裸命令名（如 notepad.exe / calc）
    Kind::Run
}

/// 判断目标是否是反引号包裹的 cmd 指令（`` `...` ``）。
pub fn is_cmd_literal(target: &str) -> bool {
    let t = target.trim();
    t.len() >= 2 && t.starts_with('`') && t.ends_with('`')
}

/// 剥掉反引号，取出真正要执行的命令行。
pub fn strip_cmd_literal(target: &str) -> String {
    let t = target.trim();
    if is_cmd_literal(t) {
        t[1..t.len() - 1].trim().to_string()
    } else {
        t.to_string()
    }
}

/// 候选项指向的磁盘实体（真实存在的文件或目录）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entity {
    pub path: String,
    pub is_dir: bool,
}

/// 解析候选项指向的磁盘实体。
///
/// 只有「指向磁盘上真实存在的文件/目录」的候选项才有实体；
/// 网页、`Cmd` 指令、搜索兜底、`->` 保存/删除提示一律返回 `None`。
pub fn action_entity(cfg: &Config, action: &Action) -> Option<Entity> {
    match action {
        Action::Open(target) => entity_from_target(target),
        Action::ExecShortcut { key, param } => {
            let s = cfg.find(key)?;
            match s.kind {
                Kind::Web | Kind::Search | Kind::Cmd => None,
                Kind::Dir => entity_from_target(&s.target),
                Kind::Run => match param {
                    Some(p) if s.target.contains("{q}") => {
                        entity_from_target(&s.target.replace("{q}", p))
                    }
                    _ => entity_from_target(&s.target),
                },
            }
        }
        _ => None,
    }
}

/// 候选项是否是 `Cmd` 类型快捷方式（Shift+Enter / 右键对它等价于 Enter）。
pub fn is_cmd_action(cfg: &Config, action: &Action) -> bool {
    match action {
        Action::ExecShortcut { key, .. } => cfg
            .find(key)
            .map(|s| s.kind == Kind::Cmd)
            .unwrap_or(false),
        _ => false,
    }
}

fn entity_from_target(target: &str) -> Option<Entity> {
    let t = target.trim().trim_matches('"').trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("www.")
        || lower.starts_with("mailto:")
    {
        return None;
    }
    let expanded = crate::fsutil::expand_env(t);
    if !crate::fsutil::path_exists(&expanded) {
        return None;
    }
    Some(Entity {
        is_dir: crate::fsutil::is_dir(&expanded),
        path: expanded,
    })
}

fn looks_like_domain(lower: &str) -> bool {
    const TLDS: [&str; 14] = [
        ".com", ".net", ".org", ".cn", ".io", ".dev", ".edu", ".gov", ".co", ".me", ".info", ".xyz",
        ".top", ".app",
    ];
    if lower.contains(' ') {
        return false;
    }
    if !lower.contains('.') {
        return false;
    }
    // 形如 a.b 且没有反斜杠/盘符
    if lower.contains('\\') || lower.contains('/') {
        return false;
    }
    TLDS.iter().any(|t| lower.contains(t)) || lower.split('.').count() >= 2 && lower
        .rsplit('.')
        .next()
        .map(|s| s.len() >= 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
        .unwrap_or(false)
}

/// 解析 `key -> target` / `key ->web target` / `key ->`（删除）。
pub struct Definition {
    pub key: String,
    pub forced: Option<Kind>,
    pub target: String,
    pub is_delete: bool,
}

pub fn parse_definition(input: &str) -> Option<Definition> {
    let trimmed = input.trim();
    let arrow_at = trimmed.find("->")?;
    let key = trimmed[..arrow_at].trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    let after = trimmed[arrow_at + 2..].trim_start();
    // `->` 后紧跟的类型强制标记，必须与目标之间有空白
    let (forced, target) = match after.find(char::is_whitespace) {
        Some(sp) => {
            let head = &after[..sp];
            match Kind::parse(head) {
                Some(k) => (Some(k), after[sp..].trim()),
                None => (None, after),
            }
        }
        None => match Kind::parse(after) {
            Some(k) => (Some(k), ""),
            None => (None, after),
        },
    };
    // 修正：`key ->run x` 中 after.find(whitespace) 得到 "run"，目标为 "x"
    let target = target.to_string();
    let is_delete = target.is_empty();
    Some(Definition { key: key.to_string(), forced, target, is_delete })
}

/// 计算匹配分数：分数高者优先；0 表示不匹配。
pub fn score(query: &str, key: &str) -> u32 {
    if query.is_empty() {
        return 1;
    }
    let q = query.to_ascii_lowercase();
    let k = key.to_ascii_lowercase();
    if k == q {
        return 1000;
    }
    if k.starts_with(&q) {
        return 700 - (k.len().saturating_sub(q.len()) as u32).min(100);
    }
    if k.contains(&q) {
        return 400;
    }
    // 拼音首字母（仅当快捷键含中文时生效）
    if let Some(ini) = crate::pinyin::initials(&k) {
        if ini.starts_with(&q) {
            return 600;
        }
        if ini.contains(&q) {
            return 300;
        }
    }
    0
}

pub fn is_search_template(s: &Shortcut) -> bool {
    matches!(s.kind, Kind::Web | Kind::Search) && s.target.contains("{q}")
}

/// 候选总数上限。
/// 显示多少行由 `cfg.max_results` 决定（窗口高度），超出的靠滚动翻页看；
/// 这里只是防止模糊匹配把上千条全堆进内存。
pub const MAX_CANDIDATES: usize = 200;

/// 根据输入构建候选列表。
pub fn build_items(cfg: &Config, apps: &crate::apps::AppIndex, input: &str) -> Vec<Item> {
    let raw = input.trim();
    let max = MAX_CANDIDATES;

    // 1) 定义 / 删除
    if let Some(def) = parse_definition(raw) {
        if def.is_delete {
            let exists = cfg.find(&def.key).is_some();
            let mut items = Vec::new();
            if exists {
                items.push(Item::new(
                    crate::i18n::t(
                        &format!("删除快捷方式  {}", def.key),
                        &format!("Delete shortcut  {}", def.key),
                    ),
                    crate::i18n::t("回车确认删除", "Press Enter to delete"),
                    "DEL",
                    Action::Delete { key: def.key },
                ));
            } else {
                items.push(Item::new(
                    crate::i18n::t(
                        &format!("没有找到快捷方式  {}", def.key),
                        &format!("Shortcut not found  {}", def.key),
                    ),
                    crate::i18n::t("输入 key -> 目标  来新建", "Type  key -> target  to create"),
                    "",
                    Action::None,
                ));
            }
            return items;
        }
        let kind = def.forced.unwrap_or_else(|| detect_kind(&def.target));
        let exists = cfg.find(&def.key).is_some();
        let verb = if exists {
            crate::i18n::t("更新快捷方式", "Update shortcut")
        } else {
            crate::i18n::t("新建快捷方式", "New shortcut")
        };
        let mut items = vec![Item::new(
            format!("{}  {}  →  {}", verb, def.key, def.target),
            crate::i18n::t(
                &format!("类型 {}   回车保存", kind.as_str()),
                &format!("Type {}   Enter to save", kind.as_str()),
            ),
            "SAVE",
            Action::Save { key: def.key, kind, target: def.target },
        )];
        // 同时把匹配到的现有条目也列出来，方便对照
        items.truncate(max);
        return items;
    }

    let mut items: Vec<Item> = Vec::new();

    // 2) 拆出「命令 + 参数」
    let (cmd, param) = match raw.split_once(char::is_whitespace) {
        Some((c, p)) => (c, p.trim()),
        None => (raw, ""),
    };

    if !cmd.is_empty() {
        if let Some(s) = cfg.find(cmd) {
            let item = match s.kind {
                Kind::Run if is_search_template(s) => {
                    // run 型带 {q}：把参数替换进去
                    let target = s.target.replace("{q}", param);
                    Item::new(
                        crate::i18n::t(&format!("运行  {}", s.key), &format!("Run  {}", s.key)),
                        target.clone(),
                        "RUN",
                        Action::Open(target),
                    )
                }
                Kind::Dir => Item::new(
                    crate::i18n::t(
                        &format!("打开目录  {}", s.key),
                        &format!("Open folder  {}", s.key),
                    ),
                    s.target.clone(),
                    "DIR",
                    Action::Open(s.target.clone()),
                ),
                Kind::Cmd => {
                    let shown = strip_cmd_literal(&s.target);
                    let sub = if param.is_empty() {
                        shown.clone()
                    } else {
                        format!("{}  [{}]", shown, param)
                    };
                    Item::new(
                        crate::i18n::t(
                            &format!("执行  {}", s.key),
                            &format!("Run cmd  {}", s.key),
                        ),
                        sub,
                        "CMD",
                        Action::ExecShortcut {
                            key: s.key.clone(),
                            param: if param.is_empty() {
                                None
                            } else {
                                Some(param.to_string())
                            },
                        },
                    )
                }
                Kind::Run => {
                    let mut sub = s.target.clone();
                    if !param.is_empty() {
                        sub = format!("{}  {}", sub, param);
                    }
                    Item::new(
                        crate::i18n::t(&format!("运行  {}", s.key), &format!("Run  {}", s.key)),
                        sub,
                        "RUN",
                        Action::ExecShortcut {
                            key: s.key.clone(),
                            param: if param.is_empty() { None } else { Some(param.to_string()) },
                        },
                    )
                }
                Kind::Web | Kind::Search if s.target.contains("{q}") => {
                    let q = param.to_string();
                    Item::new(
                        crate::i18n::t(
                            &format!("搜索  {}  {}", s.key, q),
                            &format!("Search  {}  {}", s.key, q),
                        ),
                        s.target.replace("{q}", &q),
                        "SEARCH",
                        Action::ExecShortcut {
                            key: s.key.clone(),
                            param: Some(q),
                        },
                    )
                }
                Kind::Web | Kind::Search => Item::new(
                    crate::i18n::t(&format!("打开  {}", s.key), &format!("Open  {}", s.key)),
                    s.target.clone(),
                    "WEB",
                    Action::Open(s.target.clone()),
                ),
            };
            items.push(item);
            // 精确命中后仍然补充其它模糊匹配，便于手误切换
        }
    }

    // 3) 模糊匹配
    let mut scored: Vec<(u32, &Shortcut)> = cfg
        .shortcuts
        .iter()
        .filter(|s| !(!cmd.is_empty() && s.key.eq_ignore_ascii_case(cmd)))
        .filter_map(|s| {
            let sc = score(cmd, &s.key);
            if sc > 0 { Some((sc, s)) } else { None }
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.key.len().cmp(&b.1.key.len())));

    for (_, s) in scored {
        if items.len() >= max {
            break;
        }
        items.push(Item::new(
            s.key.clone(),
            s.target.clone(),
            s.kind.tag(),
            Action::ExecShortcut { key: s.key.clone(), param: None },
        ));
    }

    // 4) 开始菜单应用
    if !cmd.is_empty() && items.len() < max {
        for app in apps.search(cmd, max - items.len()) {
            items.push(Item::new(
                app.name.clone(),
                app.path.clone(),
                "APP",
                Action::Open(app.path.clone()),
            ));
        }
    }

    // 5) 默认搜索兜底
    if !raw.is_empty() && items.len() < max && !cfg.default_search.is_empty() {
        items.push(Item::new(
            crate::i18n::t(&format!("搜索  {}", raw), &format!("Search  {}", raw)),
            cfg.default_search.replace("{q}", raw),
            "WEB",
            Action::SearchWeb { template: cfg.default_search.clone(), q: raw.to_string() },
        ));
    }

    if items.is_empty() && raw.is_empty() {
        // 空输入时列出全部快捷方式
        let mut sorted: Vec<&Shortcut> = cfg.shortcuts.iter().collect();
        sorted.sort_by(|a, b| a.key.cmp(&b.key));
        for s in sorted.into_iter().take(max) {
            items.push(Item::new(
                s.key.clone(),
                s.target.clone(),
                s.kind.tag(),
                Action::ExecShortcut { key: s.key.clone(), param: None },
            ));
        }
        if items.is_empty() {
            items.push(Item::new(
                crate::i18n::t("输入关键字，例如  py", "Type a keyword, e.g.  py"),
                crate::i18n::t(
                    "用  key -> 目标  新建快捷方式",
                    "Use  key -> target  to create a shortcut",
                ),
                "",
                Action::None,
            ));
        }
    }

    items.truncate(max);
    items
}

/// Everything 结果的相关度评分（相对关键词）。
///
/// Everything 按全路径匹配，`py` 会命中 `...\Lib\__pycache__` 这类噪音。
/// 启动器场景关心的是**文件名**，所以按文件名匹配质量排序：
/// 完全相等 > 前缀 > 包含 > 仅路径包含。
pub fn everything_score(query: &str, hit: &crate::win::everything::Hit) -> u32 {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return 0;
    }
    // 比较时忽略扩展名：用户敲 `py` 想找 `py.exe`，
    // 敲 `python` 想找 `python.exe`，不该因为 `.exe` 后缀掉档。
    let name = hit.name.to_ascii_lowercase();
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
    let base = if name == q || stem == q {
        1000
    } else if stem.starts_with(&q) || name.starts_with(&q) {
        800
    } else if name.contains(&q) {
        600
    } else if hit.path.to_ascii_lowercase().contains(&q) {
        200 // 仅路径命中：保留但排最后
    } else {
        0
    };
    // 目录小幅降权：用户搜关键词时更常找的是文件。
    // `__pycache__` 这类目录名常常「包含」关键词，不压一压会淹没真实命中。
    if hit.is_dir {
        base * 3 / 4
    } else {
        base
    }
}

/// 把 Everything 搜索结果追加到候选末尾。
///
/// **优先级最低**：必须在 `build_items` 之后调用，这样 `->` 定义/删除、
/// 快捷方式精确命中、模糊匹配、开始菜单应用、默认搜索兜底全都排在它前面。
/// 去重：路径已出现在现有候选的副标题里就跳过（避免和快捷方式重复）。
pub fn append_everything(items: &mut Vec<Item>, hits: Vec<crate::win::everything::Hit>) {
    for h in hits {
        // 路径与现有候选重复就跳过（例如快捷方式已经指向同一个文件）。
        // 只跟非 FILE/EDIR 项比：Everything 自己在分页时不会重复返回同一路径。
        let dup = items
            .iter()
            .any(|it| it.tag != "FILE" && it.tag != "EDIR" && it.subtitle.eq_ignore_ascii_case(&h.path));
        if dup {
            continue;
        }
        items.push(Item::new(
            h.title().to_string(),
            h.path.clone(),
            if h.is_dir { "EDIR" } else { "FILE" },
            Action::Open(h.path.clone()),
        ));
    }
}

/// 百分号编码 UTF-8，用于把查询串塞进 URL。
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        let c = *b;
        let keep = c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(c as char);
        } else {
            out.push('%');
            out.push(char::from_digit((c >> 4) as u32, 16).unwrap().to_ascii_uppercase());
            out.push(char::from_digit((c & 0xF) as u32, 16).unwrap().to_ascii_uppercase());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_definition() {
        let d = parse_definition("py -> D:\\tools\\python.exe").unwrap();
        assert_eq!(d.key, "py");
        assert_eq!(d.forced, None);
        assert_eq!(d.target, "D:\\tools\\python.exe");
        assert!(!d.is_delete);
    }

    #[test]
    fn parses_forced_kind() {
        let d = parse_definition("bd ->web https://www.baidu.com/s?wd={q}").unwrap();
        assert_eq!(d.forced, Some(Kind::Web));
        assert_eq!(d.target, "https://www.baidu.com/s?wd={q}");
    }

    #[test]
    fn parses_delete() {
        let d = parse_definition("py ->").unwrap();
        assert!(d.is_delete);
    }

    #[test]
    fn detects_kinds() {
        assert_eq!(detect_kind("https://x.com"), Kind::Web);
        assert_eq!(detect_kind("www.baidu.com"), Kind::Web);
        assert_eq!(detect_kind("D:\\a\\b.exe"), Kind::Run);
        assert_eq!(detect_kind("https://x.com/s?q={q}"), Kind::Search);
    }
}

#[cfg(test)]
mod build_tests {
    use super::*;
    use crate::apps::AppIndex;
    use crate::config::Config;

    fn cfg_with(items: &[(&str, Kind, &str)]) -> Config {
        let mut cfg = Config::default();
        for (k, kind, t) in items {
            cfg.shortcuts.push(Shortcut {
                key: (*k).to_string(),
                kind: *kind,
                target: (*t).to_string(),
                args: String::new(),
            });
        }
        cfg
    }

    /// `->` 定义输入必须产出 Save 候选。
    #[test]
    fn definition_produces_save_item() {
        let cfg = Config::default();
        let apps = AppIndex::empty();
        let items = build_items(&cfg, &apps, "py -> D:\\tools\\python.exe");
        assert_eq!(items.len(), 1);
        match &items[0].action {
            Action::Save { key, kind, target } => {
                assert_eq!(key, "py");
                assert_eq!(*kind, Kind::Run);
                assert_eq!(target, "D:\\tools\\python.exe");
            }
            other => panic!("期望 Save，实际 {:?}", other),
        }
        assert_eq!(items[0].tag, "SAVE");
    }

    /// 空目标 → 已存在则给 Delete，不存在则给提示行。
    #[test]
    fn delete_only_when_exists() {
        let apps = AppIndex::empty();
        let cfg = cfg_with(&[("py", Kind::Run, "notepad.exe")]);
        let items = build_items(&cfg, &apps, "py ->");
        assert!(matches!(items[0].action, Action::Delete { .. }));

        let empty = Config::default();
        let items = build_items(&empty, &apps, "nope ->");
        assert!(matches!(items[0].action, Action::None));
    }

    /// 关键字 + 参数 → 搜索模板把 {q} 替换掉。
    #[test]
    fn search_template_interpolates_param() {
        let apps = AppIndex::empty();
        let cfg = cfg_with(&[("bd", Kind::Web, "https://x.com/s?wd={q}")]);
        let items = build_items(&cfg, &apps, "bd 你好");
        let shots: Vec<&Action> = items.iter().map(|i| &i.action).collect();
        assert!(
            shots.iter().any(|a| matches!(
                a,
                Action::ExecShortcut { key, param: Some(p) } if key == "bd" && p == "你好"
            )),
            "未生成带参数的执行项: {:?}",
            shots
        );
    }

    /// 精确 key 命中排在模糊匹配之前。
    #[test]
    fn exact_key_ranks_first() {
        let apps = AppIndex::empty();
        let cfg = cfg_with(&[
            ("python", Kind::Run, "python.exe"),
            ("py", Kind::Run, "py.exe"),
        ]);
        let items = build_items(&cfg, &apps, "py");
        // 标题文案随语言变（i18n 全局态可能被并行测试改）
        assert_eq!(items[0].title, crate::i18n::t("运行  py", "Run  py"));
    }

    /// 输入非空且没有其它命中时，末尾补默认搜索兜底。
    #[test]
    fn falls_back_to_default_search() {
        let apps = AppIndex::empty();
        let cfg = Config::default();
        let items = build_items(&cfg, &apps, "zzzz不存在的词");
        assert!(
            items
                .iter()
                .any(|i| matches!(&i.action, Action::SearchWeb { q, .. } if q == "zzzz不存在的词")),
            "缺少默认搜索兜底"
        );
    }

    /// `max_results` 只管一页显几行，不再截断候选（多出来的靠滚动翻页），
    /// 总条数由 `MAX_CANDIDATES` 兜底。
    #[test]
    fn max_results_no_longer_truncates_candidates() {
        let apps = AppIndex::empty();
        let mut cfg = Config::default();
        cfg.max_results = 3;
        for i in 0..20 {
            cfg.shortcuts.push(Shortcut {
                key: format!("k{}", i),
                kind: Kind::Run,
                target: "x.exe".to_string(),
                args: String::new(),
            });
        }
        let items = build_items(&cfg, &apps, "k");
        assert!(items.len() > cfg.max_results, "候选被页行数截断了：{}", items.len());
        assert!(items.len() <= MAX_CANDIDATES, "候选总数超过硬上限");
    }

    /// 推导：候选上限远大于常见的页行数，滚动才有意义。
    #[test]
    fn candidate_cap_exceeds_any_page() {
        let mut cfg = Config::default();
        cfg.max_results = 40;
        cfg.normalize();
        assert!(MAX_CANDIDATES >= cfg.max_results * 2);
    }

    /// URL 编码只保留安全字符。
    #[test]
    fn url_encode_escapes_non_ascii() {
        assert_eq!(url_encode("a b"), "a%20b");
        assert_eq!(url_encode("你"), "%E4%BD%A0");
        assert_eq!(url_encode("a-b_c.d~e"), "a-b_c.d~e");
    }
}

#[cfg(test)]
mod dir_tests {
    use super::*;

    /// 真实存在的目录必须判成 Dir —— 盘符规则不能抢先。
    #[test]
    fn existing_dir_detected_as_dir() {
        let dir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        assert_eq!(detect_kind(&dir), Kind::Dir, "{} 应被识别为目录", dir);
    }

    /// 不存在的盘符路径仍应判成 Run（不能因为 is_dir 失败就误判）。
    #[test]
    fn nonexistent_drive_path_is_run() {
        assert_eq!(detect_kind("Z:\\nope\\nope.exe"), Kind::Run);
    }

    /// `->dir` 强制标记可解析。
    #[test]
    fn forced_dir_tag_parses() {
        let d = parse_definition("docs ->dir D:\\docs").unwrap();
        assert_eq!(d.forced, Some(Kind::Dir));
        assert_eq!(d.target, "D:\\docs");
    }

    /// folder 同义词归 Dir，不再归 Run。
    #[test]
    fn folder_tag_maps_to_dir() {
        assert_eq!(Kind::parse("folder"), Some(Kind::Dir));
        assert_eq!(Kind::parse("dir"), Some(Kind::Dir));
    }
}

#[cfg(test)]
mod cmd_tests {
    use super::*;

    /// 反引号包裹的一律识别为 Cmd，且优先于其它推断。
    #[test]
    fn backtick_is_cmd() {
        assert_eq!(detect_kind("`python a.py`"), Kind::Cmd);
        // 即使里面是路径也不能判成 Run
        assert_eq!(detect_kind("`D:\\tools\\x.exe`"), Kind::Cmd);
    }

    /// 反引号被正确剥离。
    #[test]
    fn strip_backticks() {
        assert_eq!(
            strip_cmd_literal("`python a.py {q}`"),
            "python a.py {q}"
        );
        // 非反引号内容原样返回
        assert_eq!(strip_cmd_literal("notepad.exe"), "notepad.exe");
    }

    /// 带 {q} 的 cmd 模板能带参数执行。
    #[test]
    fn cmd_with_placeholder_becomes_exec() {
        let mut cfg = Config::default();
        cfg.shortcuts.push(Shortcut {
            key: "fill".to_string(),
            kind: Kind::Cmd,
            target: "`python f.py {q}`".to_string(),
            args: String::new(),
        });
        let items = build_items(&cfg, &crate::apps::AppIndex::empty(), "fill 张三");
        let has = items.iter().any(|i| {
            matches!(&i.action,
                Action::ExecShortcut { key, param: Some(p) }
                if key == "fill" && p == "张三")
        });
        assert!(has, "未生成带参数的 CMD 执行项");
        assert!(items.iter().any(|i| i.tag == "CMD"));
    }

    /// `->cmd` 强制标记。
    #[test]
    fn forced_cmd_tag() {
        let d = parse_definition("x ->cmd `dir`").unwrap();
        assert_eq!(d.forced, Some(Kind::Cmd));
        assert_eq!(d.target, "`dir`");
    }

    /// 反引号里的内容不会被误判成 web。
    #[test]
    fn cmd_not_confused_with_web() {
        assert_eq!(detect_kind("`curl https://x.com`"), Kind::Cmd);
    }
}

#[cfg(test)]
mod everything_priority_tests {
    use super::*;
    use crate::apps::AppIndex;
    use crate::config::Config;
    use crate::win::everything::Hit;

    fn hit(path: &str, is_dir: bool) -> Hit {
        let name = path.rsplit('\\').next().unwrap_or(path).to_string();
        Hit { path: path.to_string(), name, is_dir }
    }

    /// Everything 结果必须排在快捷方式之后，不能抢到第一位。
    #[test]
    fn everything_appended_after_shortcuts() {
        let mut cfg = Config::default();
        cfg.upsert("py", Kind::Run, "python.exe");
        let mut items = build_items(&cfg, &AppIndex::empty(), "py");
        let first_before = items[0].title.clone();

        append_everything(&mut items, vec![hit("C:\\x\\py.exe", false)]);
        assert_eq!(items[0].title, first_before, "Everything 抢走了首位");
        assert_eq!(items.last().unwrap().subtitle, "C:\\x\\py.exe");
        assert_eq!(items.last().unwrap().tag, "FILE");
    }

    /// 目录结果打 EDIR 标签。
    #[test]
    fn dir_hits_tagged_edir() {
        let mut items = Vec::new();
        append_everything(&mut items, vec![hit("C:\\Windows", true)]);
        assert_eq!(items[0].tag, "EDIR");
    }

    /// 与已有候选路径完全相同的文件不重复出现。
    #[test]
    fn duplicate_path_skipped() {
        let mut items = vec![Item::new("py", "C:\\x\\py.exe", "RUN", Action::None)];
        append_everything(&mut items, vec![hit("C:\\x\\py.exe", false)]);
        assert_eq!(items.len(), 1, "重复路径没被去重");
    }

    /// 空结果无操作。
    #[test]
    fn empty_hits_is_noop() {
        let mut items = Vec::new();
        append_everything(&mut items, Vec::new());
        assert!(items.is_empty());
    }

    /// `key -> 目标` 定义语法下，候选只应有保存项（Everything 追加由 UI 层跳过）。
    #[test]
    fn definition_input_has_no_noise() {
        let cfg = Config::default();
        let items = build_items(&cfg, &AppIndex::empty(), "zz -> D:\\x.exe");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].tag, "SAVE");
        // UI 层的 guard：定义语法不发 Everything 查询
        assert!(parse_definition("zz -> D:\\x.exe").is_some());
    }
}

#[cfg(test)]
mod everything_rank_tests {
    use super::*;
    use crate::win::everything::Hit;

    fn h(path: &str) -> Hit {
        Hit {
            name: path.rsplit('\\').next().unwrap_or(path).to_string(),
            path: path.to_string(),
            is_dir: false,
        }
    }

    #[test]
    fn scores_filename_over_path() {
        let exact = h("C:\\a\\py");
        let prefix = h("C:\\a\\python.exe");
        let contains = h("C:\\a\\mypy.exe");
        let only_path = h("C:\\py_stuff\\readme.md");
        let se = everything_score("py", &exact);
        let sp = everything_score("py", &prefix);
        let sc = everything_score("py", &contains);
        let sl = everything_score("py", &only_path);
        assert!(se > sp, "exact({}) 应高于 prefix({})", se, sp);
        assert!(sp > sc, "prefix({}) 应高于 contains({})", sp, sc);
        assert!(sc > sl, "contains({}) 应高于仅路径({})", sc, sl);
        assert!(sl > 0);
    }

    /// 文件名完全不命中、路径也不命中的，分数为 0（会被排到最后而不是被丢弃）。
    #[test]
    fn unmatched_scores_zero() {
        assert_eq!(everything_score("py", &h("C:\\a\\readme.md")), 0);
    }

    /// **保序**：append_everything 不得重排。
    ///
    /// 排序权归 Everything（用户在 Everything 里看到什么顺序，Beam 就什么顺序）。
    /// 之前本地重排过，导致 `ext:png` 这类查询里 score 全 0、退化成按名字长度排，
    /// 与 Everything 视图不一致 —— 已移除。
    #[test]
    fn preserves_everything_order() {
        let mut items = Vec::new();
        let hits = vec![
            h("C:\\a\\zzz.png"),
            h("C:\\b\\aaa.png"),
            h("C:\\c\\mmm.png"),
        ];
        append_everything(&mut items, hits);
        let got: Vec<&str> = items.iter().map(|i| i.subtitle.as_str()).collect();
        assert_eq!(
            got,
            vec!["C:\\a\\zzz.png", "C:\\b\\aaa.png", "C:\\c\\mmm.png"],
            "append_everything 重排了结果"
        );
    }

    /// 英文语言下的候选项文案。
    #[test]
    fn items_follow_language() {
        use crate::apps::AppIndex;
        use crate::i18n::{set, Lang};
        let old = crate::i18n::current();
        let mut cfg = Config::default();
        cfg.shortcuts.push(Shortcut {
            key: "py".to_string(),
            kind: Kind::Run,
            target: "C:\\Windows\\notepad.exe".to_string(),
            args: String::new(),
        });
        set(Lang::En);
        let items = build_items(&cfg, &AppIndex::empty(), "");
        assert_eq!(items[0].title, "py", "快捷方式条目本身不翻译");
        let empty_cfg = Config::default();
        let hint = build_items(&empty_cfg, &AppIndex::empty(), "");
        assert_eq!(hint[0].title, "Type a keyword, e.g.  py");
        let run = build_items(&cfg, &AppIndex::empty(), "py");
        assert_eq!(run[0].title, "Run  py");
        set(old);
    }

    #[test]
    fn empty_query_scores_zero() {
        assert_eq!(everything_score("", &h("C:\\a")), 0);
    }

    /// Ctrl+C / Shift+Enter 只看「指向真实磁盘实体」的候选项。
    #[test]
    fn entity_resolution() {
        let dir = std::env::temp_dir();
        let file = dir.join("beam-entity-test.txt");
        std::fs::write(&file, "x").unwrap();
        let file_s = file.to_string_lossy().to_string();
        let dir_s = dir.to_string_lossy().to_string();

        // 目录实体
        let e = action_entity(&Config::default(), &Action::Open(dir_s.clone())).unwrap();
        assert!(e.is_dir);
        // 文件实体
        let e = action_entity(&Config::default(), &Action::Open(file_s.clone())).unwrap();
        assert!(!e.is_dir);
        assert_eq!(e.path, file_s);
        // 带引号的路径也能识别
        let quoted = format!("\"{}\"", file_s);
        assert_eq!(
            action_entity(&Config::default(), &Action::Open(quoted)).unwrap().path,
            file_s
        );

        // 非实体：网址 / 不存在的路径 / 搜索 / 保存提示
        let cfg = {
            let mut cfg = Config::default();
            for (k, kind, t) in [
                ("web", Kind::Web, "https://example.com"),
                ("cmd", Kind::Cmd, "`echo {q}`"),
                ("missing", Kind::Run, "C:\\__beam_not_exists__\\a.exe"),
                ("dir", Kind::Dir, dir_s.as_str()),
                ("run", Kind::Run, file_s.as_str()),
            ] {
                cfg.shortcuts.push(Shortcut {
                    key: k.to_string(),
                    kind,
                    target: t.to_string(),
                    args: String::new(),
                });
            }
            cfg
        };
        assert!(action_entity(&cfg, &Action::Open("https://example.com".into())).is_none());
        assert!(action_entity(&cfg, &Action::Open("C:\\__beam_not_exists__".into())).is_none());
        assert!(action_entity(
            &cfg,
            &Action::SearchWeb { template: "t".into(), q: "q".into() }
        )
        .is_none());
        assert!(action_entity(&cfg, &Action::None).is_none());
        assert!(action_entity(
            &cfg,
            &Action::ExecShortcut { key: "web".into(), param: None }
        )
        .is_none());
        assert!(action_entity(
            &cfg,
            &Action::ExecShortcut { key: "cmd".into(), param: Some("x".into()) }
        )
        .is_none());
        // 快捷方式指向的实体
        assert!(action_entity(
            &cfg,
            &Action::ExecShortcut { key: "dir".into(), param: None }
        )
        .unwrap()
        .is_dir);
        assert_eq!(
            action_entity(
                &cfg,
                &Action::ExecShortcut { key: "run".into(), param: None }
            )
            .unwrap()
            .path,
            file_s
        );

        // Cmd 快捷方式 → Shift+Enter 行为等同于 Enter
        assert!(is_cmd_action(
            &cfg,
            &Action::ExecShortcut { key: "cmd".into(), param: None }
        ));
        assert!(!is_cmd_action(
            &cfg,
            &Action::ExecShortcut { key: "run".into(), param: None }
        ));

        let _ = std::fs::remove_file(&file);
    }
}
