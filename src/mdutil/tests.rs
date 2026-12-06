use comrak::nodes::{AstNode, NodeValue};

use super::{Renderer, render};

#[test]
fn render_cases() {
    let cases: &[(&str, &str, &[&str], &[&str])] = &[
        (
            "加粗紧贴中文标点",
            "**运费：**按重量计算",
            &["<strong>运费：</strong>按重量计算"],
            &["**"],
        ),
        (
            "加粗包住引号",
            "请看**“重要”**提示",
            &["<strong>“重要”</strong>提示"],
            &[],
        ),
        (
            "加粗以句号结尾",
            "这是**加粗。**后文",
            &["<strong>加粗。</strong>后文"],
            &[],
        ),
        ("斜体贴中文标点", "中文*斜体，*后文", &["<em>斜体，</em>后文"], &[]),
        ("删除线贴中文", "价格~~旧价：~~新价", &["<del>旧价：</del>新价"], &[]),
        ("中文软换行不出空格", "第一行\n第二行", &["第一行第二行"], &[]),
        ("中英文软换行保留空格", "hello\nworld", &["hello\nworld"], &[]),
        ("中文接英文软换行保留", "中文\nabc", &["中文\nabc"], &[]),
        ("强调内中文软换行", "**第一行**\n第二行", &["</strong>第二行"], &[]),
        (
            "中文标题 id",
            "## 运费 说明（2026）",
            &[r#"<h2 id="运费-说明2026">运费 说明（2026）</h2>"#],
            &[],
        ),
        (
            "英文标题 id 小写",
            "## Remote Area Fee",
            &[r#"<h2 id="remote-area-fee">"#],
            &[],
        ),
        ("连字符下划线折叠", "## a -- b_c", &[r#"<h2 id="a-b-c">"#], &[]),
        (
            "重复标题 id",
            "## 说明\n\n## 说明\n\n## 说明",
            &[r#"id="说明""#, r#"id="说明-1""#, r#"id="说明-2""#],
            &[],
        ),
        ("纯标点标题", "## ？？", &[r#"<h2 id="section">"#], &[]),
        ("标题内强调与代码", "## **运费** `API`", &[r#"<h2 id="运费-api">"#], &[]),
        (
            "脚注",
            "正文[^1]\n\n[^1]: 注释",
            &[r#"class="footnotes""#, r##"href="#fn-1""##],
            &[],
        ),
        (
            "任务列表",
            "- [x] 已完成\n- [ ] 未完成",
            &[r#"type="checkbox""#, "checked"],
            &[],
        ),
        (
            "表格",
            "| a | b |\n|---|---|\n| 1 | 2 |",
            &["<table>", "<td>1</td>"],
            &[],
        ),
        (
            "自动链接",
            "见 https://example.com 说明",
            &[r#"<a href="https://example.com">"#],
            &[],
        ),
        (
            "默认不输出内嵌 HTML",
            r#"<a href="/contact" data-x>客服</a>"#,
            &["raw HTML omitted"],
            &["data-x"],
        ),
        (
            "默认过滤危险链接",
            "[x](javascript:alert(1))",
            &[r#"href="""#],
            &["javascript:"],
        ),
    ];
    for (name, md, want, not_want) in cases {
        let got = render(md);
        for w in *want {
            assert!(got.contains(w), "{name}: want {w:?} in\n{got}");
        }
        for w in *not_want {
            assert!(!got.contains(w), "{name}: unexpected {w:?} in\n{got}");
        }
    }
}

#[test]
fn heading_ids_per_call() {
    for i in 0..2 {
        let got = render("## 说明");
        assert!(got.contains(r#"id="说明""#), "call {i}: id 上下文未隔离: {got}");
    }
}

#[test]
fn heading_id_escaped() {
    let got = render("## a&b");
    assert!(got.contains(r#"<h2 id="ab">a&amp;b</h2>"#), "{got}");
}

#[test]
fn with_unsafe() {
    let got = Renderer::new()
        .with_unsafe()
        .render(r#"<a href="/contact" data-czl-support>客服</a>"#);
    assert!(got.contains("data-czl-support"), "内嵌 HTML 被过滤: {got}");
}

fn lazy_images<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants() {
        let mut data = node.data_mut();
        if let NodeValue::Image(img) = &mut data.value {
            img.title = "lazy".into();
        }
    }
}

#[test]
fn with_transform() {
    let got = Renderer::new()
        .with_transform(lazy_images)
        .render("![图](/a.png) **运费：**说明");
    for w in [r#"title="lazy""#, "<strong>运费：</strong>"] {
        assert!(got.contains(w), "want {w:?} in {got}");
    }
}

#[test]
fn renderer_is_shareable() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Renderer>();
}
