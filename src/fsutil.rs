//! 文件系统小工具。

use std::path::{Path, PathBuf};

pub fn path_exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).exists()
}

pub fn is_dir(p: &str) -> bool {
    !p.is_empty() && Path::new(p).is_dir()
}

/// 展开 `%VAR%` 形式的环境变量。
pub fn expand_env(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 列出目录下第一层子项，目录名带 `\` 后缀。
pub fn children(dir: &str, limit: usize) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return out,
    };
    for entry in read.flatten() {
        if out.len() >= limit {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        out.push((name, is_dir));
    }
    out.sort_by(|a, b| match (a.1, b.1) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
    });
    out
}

/// 把路径按 Windows 习惯做补全：把 `~` 后的部分补成第一个匹配项。
/// `input` 形如 `D:\a\b\par`，返回 `D:\a\b\partial_match` 。
pub fn complete_path(input: &str) -> Option<String> {
    if input.is_empty() {
        return None;
    }
    let (dir, prefix) = split_dir_prefix(input)?;
    let mut best: Option<String> = None;
    for (name, is_dir) in children(&dir, 2000) {
        if !name.to_lowercase().starts_with(&prefix.to_lowercase()) {
            continue;
        }
        let mut full = if dir.ends_with('\\') {
            format!("{}{}", dir, name)
        } else {
            format!("{}\\{}", dir, name)
        };
        if is_dir && !full.ends_with('\\') {
            full.push('\\');
        }
        if best.is_none() || full.len() < best.as_ref().unwrap().len() {
            best = Some(full);
        }
    }
    best
}

pub fn split_dir_prefix(input: &str) -> Option<(String, String)> {
    if input.ends_with('\\') || input.ends_with('/') {
        return Some((input.replace('/', "\\"), String::new()));
    }
    let idx = input.rfind(|c| c == '\\' || c == '/')?;
    let dir = input[..idx + 1].replace('/', "\\");
    let prefix = input[idx + 1..].to_string();
    Some((dir, prefix))
}

/// 目标所在目录，用于 ShellExecute 的工作目录。
pub fn parent_dir(target: &str) -> Option<PathBuf> {
    let p = Path::new(target);
    if p.is_dir() {
        return Some(p.to_path_buf());
    }
    p.parent().map(|v| v.to_path_buf())
}
