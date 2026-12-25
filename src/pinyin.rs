//! 拼音首字母：内置静态表，不引入第三方大库。

mod table {
    include!("pinyin_table.rs");
}

/// 返回字符串的拼音首字母串（非汉字原样保留并转小写）。
/// 例如 `百度` -> `bd`，`记事本` -> `jsb`。
pub fn initials(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut any_cjk = false;
    for ch in s.chars() {
        if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
            continue;
        }
        let cp = ch as u32;
        if cp < table::PINYIN_BASE {
            continue;
        }
        let idx = (cp - table::PINYIN_BASE) as usize;
        match table::PINYIN_TABLE.get(idx) {
            Some(&b) if b != 0 => {
                out.push(b as char);
                any_cjk = true;
            }
            _ => {}
        }
    }
    if any_cjk {
        Some(out)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_of_chinese() {
        assert_eq!(initials("百度").as_deref(), Some("bd"));
        assert_eq!(initials("记事本").as_deref(), Some("jsb"));
        assert_eq!(initials("文档").as_deref(), Some("wd"));
    }

    #[test]
    fn no_chinese_returns_none() {
        assert_eq!(initials("python"), None);
    }
}
