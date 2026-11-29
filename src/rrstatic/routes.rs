//! `dynamic_routes` 的 React Router 路由模式解析与匹配

/// 路由模式的一段
#[derive(Debug)]
enum Seg {
    /// 静态段, 已转小写 (React Router 默认大小写不敏感)
    Static(String),
    /// `:param`, 匹配任意一个非空段
    Param,
}

/// 一条路由模式: `/orders/:orderId`、`/files/*`
#[derive(Debug)]
pub(super) struct Pattern {
    segs: Vec<Seg>,
    /// 末尾 `*`: 匹配其后零到多段
    splat: bool,
}

impl Pattern {
    /// 解析路由模式; 不合法时返回原因。不支持可选段 (`:lang?`)、非末尾 `*` 与段内 `*`
    pub(super) fn parse(raw: &str) -> Result<Self, &'static str> {
        if !raw.starts_with('/') {
            return Err("must start with /");
        }
        let parts: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
        let mut segs = Vec::with_capacity(parts.len());
        let mut splat = false;
        for (i, seg) in parts.iter().enumerate() {
            if *seg == "*" {
                if i != parts.len() - 1 {
                    return Err("* is only allowed as the last segment");
                }
                splat = true;
            } else if seg.contains('*') {
                return Err("* must be a whole segment");
            } else if seg.ends_with('?') {
                return Err("optional segments are not supported");
            } else if let Some(name) = seg.strip_prefix(':') {
                if name.is_empty() {
                    return Err("param name is empty");
                }
                segs.push(Seg::Param);
            } else {
                segs.push(Seg::Static(seg.to_lowercase()));
            }
        }
        Ok(Self { segs, splat })
    }

    /// `path` 为规范化的请求路径 (以 `/` 开头, 无末尾斜杠, 已百分号解码)
    pub(super) fn matches(&self, path: &str) -> bool {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() < self.segs.len() || (!self.splat && parts.len() != self.segs.len()) {
            return false;
        }
        self.segs.iter().zip(&parts).all(|(seg, part)| match seg {
            Seg::Param => true,
            Seg::Static(s) => *s == part.to_lowercase(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, path: &str) -> bool {
        Pattern::parse(pattern).unwrap().matches(path)
    }

    #[test]
    fn matching() {
        assert!(m("/orders/:orderId", "/orders/123"));
        assert!(m("/orders/:orderId/", "/orders/123"));
        assert!(m("/Orders/:orderId", "/orders/123"));
        assert!(m("/orders/:orderId", "/ORDERS/abc"));
        assert!(!m("/orders/:orderId", "/orders"));
        assert!(!m("/orders/:orderId", "/orders/1/items"));
        assert!(m("/orders/:id/items/:itemId", "/orders/1/items/2"));
        assert!(!m("/orders/:id/items/:itemId", "/orders/1/goods/2"));

        assert!(m("/files/*", "/files"));
        assert!(m("/files/*", "/files/a"));
        assert!(m("/files/*", "/files/a/b/c"));
        assert!(!m("/files/*", "/other/a"));
        assert!(m("/*", "/"));
        assert!(m("/*", "/anything/at/all"));
        assert!(m("/", "/"));
        assert!(!m("/", "/a"));
        assert!(m("/中文/:id", "/中文/1"));
    }

    #[test]
    fn invalid_patterns() {
        for raw in ["orders/:id", "/a/*/b", "/a*", "/:lang?/about", "/a/:"] {
            assert!(Pattern::parse(raw).is_err(), "{raw}");
        }
    }
}
