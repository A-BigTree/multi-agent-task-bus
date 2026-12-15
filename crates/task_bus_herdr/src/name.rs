//! 终端名字的消毒：总线拿到的名字是自由文本，打进 `hc run --name` 之前
//! 要变成 `hc` 能接受、也不会和终端号混淆的形状。

/// 把自由文本的名字消毒成一个安全的终端名字：转小写；`a-z`、`0-9`、
/// `-`、`_`、`.` 保留，其余字符连续的算一个、折成 `-`；剥掉开头不是
/// 字母数字的字符；截到 32 个字符。空了、或者长得像终端号（免得名字
/// 和终端号撞车），给 `None`。
pub fn terminal_name(name: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(name.len());
    // 上一段连续的「别的字符」折成一个 `-` 了没有。
    let mut folding = false;
    for ch in name.to_lowercase().chars() {
        if matches!(ch, 'a'..='z' | '0'..='9' | '-' | '_' | '.') {
            cleaned.push(ch);
            folding = false;
        } else if !folding {
            cleaned.push('-');
            folding = true;
        }
    }
    // 开头不是字母数字的字符（包括折出来的 `-`）剥掉。
    let stripped = cleaned.trim_start_matches(|ch: char| !ch.is_ascii_alphanumeric());
    // 截到 32 个字符。
    let trimmed: String = stripped.chars().take(32).collect();
    if trimmed.is_empty() || looks_like_address(&trimmed) {
        None
    } else {
        Some(trimmed)
    }
}

/// 长得像终端号：`t` 加一位 1–9，后面全是终端号的字母表。herdr 的终端
/// 号 alphabet 是 `0-9bcdfghjkmnpqrstvwxyz`（没有 a e i l o u），正是
/// 为了和普通单词区分。
fn looks_like_address(name: &str) -> bool {
    let mut chars = name.chars();
    if chars.next() != Some('t') || !matches!(chars.next(), Some('1'..='9')) {
        return false;
    }
    chars.all(|ch| {
        matches!(
            ch,
            '0'..='9' | 'b'..='d' | 'f'..='h' | 'j'..='k' | 'm'..='n' | 'p'..='t' | 'v'..='z'
        )
    })
}

#[cfg(test)]
mod tests {
    use super::terminal_name;

    #[test]
    fn terminal_names_are_lowercased_trimmed_and_never_shaped_like_an_address() {
        assert_eq!(terminal_name("reviewer").as_deref(), Some("reviewer"));
        assert_eq!(terminal_name("MF GLM").as_deref(), Some("mf-glm"));
        assert_eq!(
            terminal_name(&format!("{}x", "a".repeat(40)))
                .unwrap()
                .len(),
            32
        );
        for bad in ["审阅者", "t8q", "--", ""] {
            assert_eq!(terminal_name(bad), None, "{bad}");
        }
    }
}
