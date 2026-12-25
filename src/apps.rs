//! 开始菜单应用索引：启动时扫一遍，全局内存缓存。

use std::path::PathBuf;

pub struct AppEntry {
    pub name: String,
    /// 指向目标（.lnk 时尽量解析出真实路径，解析不了就保留 lnk 路径）
    pub path: String,
}

pub struct AppIndex {
    pub entries: Vec<AppEntry>,
}

impl AppIndex {
    pub fn empty() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn build() -> Self {
        let mut entries = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for dir in start_menu_dirs() {
            walk(&dir, 0, &mut entries, &mut seen);
        }
        entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        entries.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
        Self { entries }
    }

    /// 按名称模糊搜索，返回前 `limit` 条。
    pub fn search<'a>(&'a self, query: &str, limit: usize) -> Vec<&'a AppEntry> {
        if query.is_empty() || limit == 0 {
            return Vec::new();
        }
        let q = query.to_ascii_lowercase();
        let py = crate::pinyin::initials(&q);
        let mut scored: Vec<(u32, &AppEntry)> = self
            .entries
            .iter()
            .filter_map(|e| {
                let name = e.name.to_ascii_lowercase();
                let sc = if name == q {
                    900
                } else if name.starts_with(&q) {
                    700
                } else if name.contains(&q) {
                    400
                } else if let Some(py) = &py {
                    if py.len() >= 2 && name.contains(py.as_str()) {
                        300
                    } else {
                        0
                    }
                } else {
                    0
                };
                if sc > 0 {
                    Some((sc, e))
                } else {
                    None
                }
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.len().cmp(&b.1.name.len())));
        scored.into_iter().take(limit).map(|(_, e)| e).collect()
    }
}

fn start_menu_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let programdata = std::env::var_os("ProgramData").map(PathBuf::from);
    if let Some(base) = appdata {
        out.push(base.join("Microsoft").join("Windows").join("Start Menu").join("Programs"));
    }
    if let Some(base) = programdata {
        out.push(base.join("Microsoft").join("Windows").join("Start Menu").join("Programs"));
    }
    out.into_iter().filter(|p| p.is_dir()).collect()
}

fn walk(dir: &PathBuf, depth: usize, out: &mut Vec<AppEntry>, seen: &mut std::collections::HashSet<String>) {
    if depth > 4 || out.len() > 4000 {
        return;
    }
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for entry in read.flatten() {
        let path = entry.path();
        let ftype = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ftype.is_dir() {
            walk(&path, depth + 1, out, seen);
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "lnk" && ext != "url" {
            continue;
        }
        // 跳过卸载、帮助等噪音
        let name = match path.file_stem() {
            Some(s) => s.to_string_lossy().to_string(),
            None => continue,
        };
        let lower = name.to_ascii_lowercase();
        if lower.contains("uninstall") || lower.contains("卸载") || lower.contains("readme")
            || lower.contains("帮助") || lower.contains("help") || lower.starts_with("http")
        {
            continue;
        }
        let key = lower.clone();
        if !seen.insert(key) {
            continue;
        }
        out.push(AppEntry { name, path: path.to_string_lossy().to_string() });
    }
}
