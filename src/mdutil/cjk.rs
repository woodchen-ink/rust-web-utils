//! 中文软换行: 两侧都是东亚宽字符时段内换行不输出, 对应 goldmark `extension.CJK` 的
//! `EastAsianLineBreaksSimple` (Pandoc `east_asian_line_breaks`)

use comrak::nodes::{AstNode, NodeCode, NodeValue};

/// 软换行前一个字符与后一个字符都是东亚宽字符
pub(super) fn joins_without_space<'a>(soft_break: &'a AstNode<'a>) -> bool {
    let prev = soft_break.previous_sibling().and_then(last_char);
    let next = soft_break.next_sibling().and_then(first_char);
    matches!((prev, next), (Some(p), Some(n)) if is_east_asian_wide(p) && is_east_asian_wide(n))
}

fn last_char<'a>(node: &'a AstNode<'a>) -> Option<char> {
    match &node.data().value {
        NodeValue::Text(s) => s.chars().next_back(),
        NodeValue::Code(NodeCode { literal, .. }) => literal.chars().next_back(),
        _ => node.last_child().and_then(last_char),
    }
}

fn first_char<'a>(node: &'a AstNode<'a>) -> Option<char> {
    match &node.data().value {
        NodeValue::Text(s) => s.chars().next(),
        NodeValue::Code(NodeCode { literal, .. }) => literal.chars().next(),
        _ => node.first_child().and_then(first_char),
    }
}

/// 与 goldmark `util.IsEastAsianWideRune` 同一范围: 平假名、片假名、汉字、
/// 修饰字母 (Lm, 取 CJK 常用部分)、谚文、CJK 符号与标点 (U+3000–U+303F);
/// 全角逗号等 (U+FF00 区) 不在其中, 与 Go 版一致
fn is_east_asian_wide(c: char) -> bool {
    matches!(c as u32,
        // CJK 符号与标点 (含 々 〆 〻 等 Han / Lm)
        0x3000..=0x303F
        // 平假名 / 片假名 (含 ー ゝ ヽ 等 Lm)
        | 0x3041..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0x32D0..=0x32FE | 0x3300..=0x3357
        | 0xFF66..=0xFF9F | 0x1AFF0..=0x1B16F
        // 汉字: 部首、扩展 A、基本区、兼容表意、扩展 B 起的辅助平面
        | 0x2E80..=0x2E99 | 0x2E9B..=0x2EF3 | 0x2F00..=0x2FD5
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        | 0x16FE0..=0x16FE3 | 0x20000..=0x323AF
        // 谚文
        | 0x1100..=0x11FF | 0x3131..=0x318E | 0x3200..=0x321E | 0x3260..=0x327E
        | 0xA960..=0xA97C | 0xAC00..=0xD7A3 | 0xD7B0..=0xD7FB | 0xFFA0..=0xFFDC
    )
}

#[cfg(test)]
mod tests {
    use super::is_east_asian_wide;

    #[test]
    fn wide_ranges() {
        for c in ['中', '。', '、', 'あ', 'ア', 'ー', '한', '々', '𠀀'] {
            assert!(is_east_asian_wide(c), "{c}");
        }
        for c in ['a', '1', '，', '：', '“', ' '] {
            assert!(!is_east_asian_wide(c), "{c}");
        }
    }
}
