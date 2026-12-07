use std::fmt;

/// 单项调优结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 已调整, 附调整内容 (如 `1024 -> 524288`)。
    Applied(String),
    /// 已是目标状态, 无需调整, 附当前状态。
    Unchanged(String),
    /// 未执行, 附原因 (`disabled` 或平台不支持)。
    Skipped(String),
    /// 执行失败, 附错误; 不影响其它项与服务启动。
    Failed(String),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Applied(s) => write!(f, "applied({s})"),
            Self::Unchanged(s) => write!(f, "unchanged({s})"),
            Self::Skipped(s) => write!(f, "skipped({s})"),
            Self::Failed(s) => write!(f, "failed({s})"),
        }
    }
}

/// 一项调优及其结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 调优项名, 见 [`super::NOFILE`] 等常量。
    pub name: &'static str,
    /// 结果。
    pub outcome: Outcome,
}

/// [`super::Boot::apply`] 的执行报告, 按执行顺序排列。
/// `Display` 输出单行 `name=outcome, ...`, 适合直接写进日志。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// 各项结果。
    pub items: Vec<Item>,
}

impl Report {
    pub(super) fn push(&mut self, name: &'static str, outcome: Outcome) {
        self.items.push(Item { name, outcome });
    }

    /// 按项名取结果。
    pub fn get(&self, name: &str) -> Option<&Outcome> {
        self.items.iter().find(|i| i.name == name).map(|i| &i.outcome)
    }

    /// 是否有失败项。
    pub fn has_failure(&self) -> bool {
        self.items.iter().any(|i| matches!(i.outcome, Outcome::Failed(_)))
    }

    pub(super) fn log(&self) {
        if self.has_failure() {
            tracing::warn!(report = %self, "boot tuning finished with failures");
        } else {
            tracing::info!(report = %self, "boot tuning applied");
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}={}", item.name, item.outcome)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_lookup() {
        let mut r = Report::default();
        r.push("nofile", Outcome::Applied("1024 -> 524288".into()));
        r.push("panic_hook", Outcome::Skipped("disabled".into()));
        assert_eq!(
            r.to_string(),
            "nofile=applied(1024 -> 524288), panic_hook=skipped(disabled)"
        );
        assert_eq!(r.get("panic_hook"), Some(&Outcome::Skipped("disabled".into())));
        assert!(r.get("rustls").is_none());
        assert!(!r.has_failure());

        r.push("rustls", Outcome::Failed("x".into()));
        assert!(r.has_failure());
    }
}
