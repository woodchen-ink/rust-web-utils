import Link from 'next/link';
import { ChevronRight, Github } from 'lucide-react';

const modules = [
  { name: 'iputil', desc: '客户端真实 IP、可信代理、IP 与 CIDR 判断' },
  { name: 'uautil', desc: '机器人 / 浏览器识别与 tower 拦截中间件' },
  { name: 'resputil', desc: '统一 JSON 响应 { code, data, msg }, 永不返回 null' },
  { name: 'timex', desc: '业务时区显式初始化与自然日 / 周 / 月边界' },
  { name: 'cookieutil', desc: '安全默认值的认证 Cookie 与 CSRF double-submit' },
  { name: 'cronutil', desc: '空轮退避、防重叠、去抖聚合队列' },
  { name: 'nextstatic', desc: 'Next.js 15/16 静态导出托管, RSC 头与动态路由回退' },
  { name: 'rrstatic', desc: 'React Router 预渲染产物托管, .data 头与兜底壳防软 404' },
  { name: 'mdutil', desc: '中文友好的 Markdown 渲染, GFM、脚注与保留中文的标题 id' },
  { name: 'bootutil', desc: '启动默认调优: 句柄上限、panic 日志、rustls 加密后端' },
];

const install = `[dependencies]
rust-web-utils = { version = "0.1", features = ["axum", "tower"] }`;

export default function HomePage() {
  return (
    <main className="mx-auto w-full max-w-4xl px-6 py-20">
      <p className="mb-3 text-sm font-medium text-primary">Rust Web 服务公共工具库</p>
      <h1 className="mb-4 text-4xl font-bold tracking-tight md:text-5xl">rust-web-utils</h1>
      <p className="mb-8 max-w-2xl text-lg text-muted-foreground">
        基于 <code>http</code> crate 通用类型实现, 不绑定框架, 提供 Axum / tower 集成。行为与 Go 版 go-web-utils 对齐,
        同一产品换后端语言时前端无感。
      </p>

      <div className="mb-10 flex flex-wrap gap-3">
        <Link
          href="/docs"
          className="inline-flex h-10 items-center gap-1 rounded-md bg-primary px-4 text-sm font-medium text-primary-foreground hover:bg-primary/90"
        >
          查看文档
          <ChevronRight className="h-4 w-4" />
        </Link>
        <a
          href="https://github.com/woodchen-ink/rust-web-utils"
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex h-10 items-center gap-2 rounded-md border px-4 text-sm font-medium hover:bg-accent hover:text-accent-foreground"
        >
          <Github className="h-4 w-4" />
          GitHub
        </a>
      </div>

      <pre className="code-block mb-12 overflow-x-auto p-4 text-sm">
        <code>{install}</code>
      </pre>

      <div className="grid gap-3 sm:grid-cols-2">
        {modules.map((m) => (
          <Link
            key={m.name}
            href={`/docs/${m.name}`}
            className="rounded-lg border bg-card p-4 transition-colors hover:border-primary/50"
          >
            <div className="mb-1 font-mono text-sm font-semibold">{m.name}</div>
            <div className="text-sm text-muted-foreground">{m.desc}</div>
          </Link>
        ))}
      </div>

      <p className="mt-16 text-sm text-muted-foreground">
        MIT License ·{' '}
        <a href="https://github.com/woodchen-ink" className="text-primary hover:underline">
          @woodchen-ink
        </a>
      </p>
    </main>
  );
}
