//! 中文友好的 Markdown → HTML 渲染 (基于 [comrak](https://docs.rs/comrak))。
//!
//! 默认能力:
//!
//! - GFM: 表格、任务列表、自动链接、删除线
//! - 加粗 / 斜体 / 删除线紧贴中文标点也生效, 如 `**运费：**说明`
//! - 两个中文字符之间的段内换行不渲染成空格
//! - 脚注
//! - 标题自动 id: 保留中英文字母与数字, 空白与连字符折成单个 `-`, 其余标点去掉, 英文转小写,
//!   重名追加 `-1` `-2`, 全是标点时用 `section`
//!
//! 默认不输出内嵌 HTML (替换为注释); 内容只有站点管理员能写时用 [`Renderer::with_unsafe`] 放开。
//!
//! ```
//! use rust_web_utils::mdutil::{self, Renderer};
//!
//! let html = mdutil::render("**运费：**按重量计算");
//! assert!(html.contains("<strong>运费：</strong>按重量计算"));
//!
//! // 允许内嵌 HTML; 在包级 / 应用状态里创建一次, 多线程共享
//! let md = Renderer::new().with_unsafe();
//! assert!(md.render("<b>客服</b>").contains("<b>客服</b>"));
//! ```
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/mdutil>

mod cjk;
mod heading;

use std::fmt::{self, Write as _};
use std::sync::{Arc, LazyLock};

use comrak::adapters::SyntaxHighlighterAdapter;
use comrak::html::{self, ChildRendering, Context};
use comrak::nodes::{AstNode, NodeValue};
use comrak::options::Plugins;
use comrak::{Arena, Options};

/// 本模块依赖的 comrak, 供 [`Renderer::with_transform`] / [`Renderer::with_syntax_highlighter`]
/// 使用同一版本的 AST 与适配器类型
pub use comrak;

use heading::HeadingIds;

type Transform = dyn for<'a> Fn(&'a AstNode<'a>) + Send + Sync;

/// Markdown 渲染器; 创建后只读, 可在多线程间共享 (`Send + Sync`)
#[derive(Clone)]
pub struct Renderer {
    options: Options<'static>,
    transforms: Vec<Arc<Transform>>,
    highlighter: Option<Arc<dyn SyntaxHighlighterAdapter>>,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Renderer")
            .field("unsafe", &self.options.render.r#unsafe)
            .field("transforms", &self.transforms.len())
            .field("highlighter", &self.highlighter.is_some())
            .finish()
    }
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    /// 按默认配置创建渲染器 (不输出内嵌 HTML)
    pub fn new() -> Self {
        let mut options = Options::default();
        let ext = &mut options.extension;
        ext.table = true;
        ext.autolink = true;
        ext.tasklist = true;
        ext.strikethrough = true;
        // CommonMark 默认规则下 **运费：**说明 会原样输出星号
        ext.cjk_friendly_emphasis = true;
        ext.footnotes = true;
        Self {
            options,
            transforms: Vec::new(),
            highlighter: None,
        }
    }

    /// 原样输出内嵌 HTML 与危险链接 (`javascript:` 等); 只用于可信作者写的内容
    pub fn with_unsafe(mut self) -> Self {
        self.options.render.r#unsafe = true;
        self
    }

    /// 追加 AST 改写 (外链加 `target`、图片懒加载等), 在解析之后、渲染之前按追加顺序执行
    ///
    /// ```
    /// use rust_web_utils::mdutil::{Renderer, comrak::nodes::{AstNode, NodeValue}};
    ///
    /// fn external_links<'a>(root: &'a AstNode<'a>) {
    ///     for node in root.descendants() {
    ///         if let NodeValue::Link(link) = &mut node.data_mut().value {
    ///             if link.url.starts_with("http") {
    ///                 link.title = "外部链接".into();
    ///             }
    ///         }
    ///     }
    /// }
    ///
    /// let md = Renderer::new().with_transform(external_links);
    /// assert!(md.render("[官网](https://www.czl.net)").contains(r#"title="外部链接""#));
    /// ```
    pub fn with_transform<F>(mut self, f: F) -> Self
    where
        F: for<'a> Fn(&'a AstNode<'a>) + Send + Sync + 'static,
    {
        self.transforms.push(Arc::new(f));
        self
    }

    /// 设置代码块语法高亮 (实现 comrak 的 [`SyntaxHighlighterAdapter`])
    pub fn with_syntax_highlighter<H>(mut self, highlighter: H) -> Self
    where
        H: SyntaxHighlighterAdapter + 'static,
    {
        self.highlighter = Some(Arc::new(highlighter));
        self
    }

    /// Markdown 转 HTML; 每次调用使用独立的标题 id 去重上下文
    pub fn render(&self, md: &str) -> String {
        let arena = Arena::new();
        let root = comrak::parse_document(&arena, md, &self.options);
        for t in &self.transforms {
            t(root);
        }
        let mut plugins = Plugins::default();
        if let Some(h) = &self.highlighter {
            plugins.render.codefence_syntax_highlighter = Some(h.as_ref());
        }
        let mut out = String::with_capacity(md.len() * 3 / 2);
        // 写入 String 的 fmt::Write 不会失败, Err 只可能来自自定义高亮器; 已写出的部分照常返回
        let _ = html::format_document_with_formatter(
            root,
            &self.options,
            &mut out,
            &plugins,
            format_node,
            HeadingIds::default(),
        );
        out
    }
}

/// 在 comrak 默认 HTML 输出上替换标题 id 规则与中文软换行
fn format_node<'a>(
    context: &mut Context<HeadingIds>,
    node: &'a AstNode<'a>,
    entering: bool,
) -> Result<ChildRendering, fmt::Error> {
    let value = &node.data().value;
    match value {
        NodeValue::Heading(h) => {
            let level = h.level;
            if entering {
                let id = context.user.generate(&node.collect_text());
                context.cr()?;
                write!(context, "<h{level} id=\"")?;
                context.escape(&id)?;
                context.write_str("\">")?;
            } else {
                write!(context, "</h{level}>")?;
                context.lf()?;
            }
            Ok(ChildRendering::HTML)
        }
        NodeValue::SoftBreak if cjk::joins_without_space(node) => Ok(ChildRendering::HTML),
        _ => html::format_node_default(context, node, entering),
    }
}

static DEFAULT: LazyLock<Renderer> = LazyLock::new(Renderer::new);

/// 用默认配置 (不输出内嵌 HTML) 渲染 Markdown
pub fn render(md: &str) -> String {
    DEFAULT.render(md)
}

#[cfg(test)]
mod tests;
