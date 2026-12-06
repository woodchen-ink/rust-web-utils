use std::collections::HashSet;

/// 标题 id 生成器; comrak 自带的 anchorizer 保留 `_`、不折叠连续 `-`, 且会把 id 写进内嵌锚点。
/// 前端文章目录直接读渲染结果里的 id, 规则变动会让已有锚点链接失效
#[derive(Debug, Default)]
pub(super) struct HeadingIds {
    used: HashSet<String>,
}

impl HeadingIds {
    /// 由标题文字生成 id: 保留字母与数字, 空白 / `-` / `_` 折成单个 `-`, 其余标点去掉,
    /// 转小写, 重名追加 `-1` `-2`, 全是标点时用 `section`
    pub(super) fn generate(&mut self, text: &str) -> String {
        let mut base = String::with_capacity(text.len());
        let mut dash = false;
        for c in text.chars() {
            if c.is_alphanumeric() {
                if dash && !base.is_empty() {
                    base.push('-');
                }
                dash = false;
                base.extend(c.to_lowercase());
            } else if c.is_whitespace() || c == '-' || c == '_' {
                dash = true;
            }
        }
        if base.is_empty() {
            base.push_str("section");
        }
        let mut id = base.clone();
        let mut i = 1u32;
        while self.used.contains(&id) {
            id = format!("{base}-{i}");
            i += 1;
        }
        self.used.insert(id.clone());
        id
    }
}

#[cfg(test)]
mod tests {
    use super::HeadingIds;

    #[test]
    fn generate_rules() {
        let mut ids = HeadingIds::default();
        assert_eq!(ids.generate("运费 说明（2026）"), "运费-说明2026");
        assert_eq!(ids.generate("Remote Area Fee"), "remote-area-fee");
        assert_eq!(ids.generate("a -- b_c"), "a-b-c");
        assert_eq!(ids.generate("  前后空白  "), "前后空白");
        assert_eq!(ids.generate("？？"), "section");
        assert_eq!(ids.generate("！"), "section-1");
        assert_eq!(ids.generate("Remote area fee"), "remote-area-fee-1");
    }
}
