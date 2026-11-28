import '@/app/global.css';
import { RootProvider } from 'fumadocs-ui/provider';
import type { ReactNode } from 'react';
import type { Metadata } from 'next';

const description =
  'CZL Rust Web 服务公共工具库: 客户端真实 IP 与可信代理、机器人识别、统一 JSON 响应、业务时区、认证 Cookie + CSRF、定时任务防护、Next.js 静态导出托管。与 go-web-utils 语义对齐。';

export const metadata: Metadata = {
  title: {
    template: '%s | rust-web-utils',
    default: 'rust-web-utils - Rust Web 服务公共工具库',
  },
  description,
  keywords: ['rust', 'axum', 'tower', 'web', 'utils', 'client ip', 'trusted proxy', 'nextjs', 'static export'],
  authors: [{ name: 'woodchen-ink' }],
  metadataBase: new URL('https://rust-web-utils.czl.net'),
  openGraph: {
    title: 'rust-web-utils - Rust Web 服务公共工具库',
    description,
    url: 'https://rust-web-utils.czl.net',
    siteName: 'rust-web-utils',
    locale: 'zh_CN',
    type: 'website',
  },
  robots: { index: true, follow: true },
};

export default function Layout({ children }: { children: ReactNode }) {
  return (
    <html lang="zh-CN" suppressHydrationWarning>
      <body className="flex flex-col min-h-screen">
        <RootProvider>{children}</RootProvider>
      </body>
    </html>
  );
}
