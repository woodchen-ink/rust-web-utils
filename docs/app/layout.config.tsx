import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';

export const baseOptions: BaseLayoutProps = {
  nav: {
    title: (
      <>
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg" aria-label="rust-web-utils Logo">
          <rect x="2" y="8" width="20" height="8" rx="4" fill="currentColor" opacity="0.2" />
          <circle cx="7" cy="12" r="2" fill="currentColor" />
          <circle cx="17" cy="12" r="2" fill="currentColor" />
          <path d="M10 12h4" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
        </svg>
        rust-web-utils
      </>
    ),
  },
  links: [
    { text: 'GitHub', url: 'https://github.com/woodchen-ink/rust-web-utils', external: true },
    { text: 'docs.rs', url: 'https://docs.rs/rust-web-utils', external: true },
    { text: 'Go 版', url: 'https://go-web-utils.czl.net', external: true },
  ],
};
