import type { SiteGlyphKey } from "./site-glyph.ts";

const SITE_HOSTS: readonly [string, SiteGlyphKey][] = [
  ["github.com", "github"],
  ["github.io", "github"],
  ["raw.githubusercontent.com", "github"],
  ["gitlab.com", "gitlab"],
  ["npmjs.com", "npm"],
  ["pypi.org", "pypi"],
  ["stackoverflow.com", "stackoverflow"],
  ["developer.mozilla.org", "mdnwebdocs"],
  ["wikipedia.org", "wikipedia"],
  ["news.ycombinator.com", "ycombinator"],
  ["youtube.com", "youtube"],
  ["youtu.be", "youtube"],
  ["x.com", "x"],
  ["twitter.com", "x"],
  ["bilibili.com", "bilibili"],
  ["zhihu.com", "zhihu"],
  ["juejin.cn", "juejin"],
  ["csdn.net", "csdn"],
  ["google.com", "google"],
  ["baidu.com", "baidu"],
  ["duckduckgo.com", "duckduckgo"],
  ["tiktok.com", "tiktok"],
  ["netflix.com", "netflix"],
  ["spotify.com", "spotify"],
  ["facebook.com", "facebook"],
  ["instagram.com", "instagram"],
  ["reddit.com", "reddit"],
  ["telegram.org", "telegram"],
  ["t.me", "telegram"],
  ["weixin.qq.com", "wechat"],
  ["qq.com", "qq"],
  ["whatsapp.com", "whatsapp"],
  ["wa.me", "whatsapp"],
  ["weibo.com", "sinaweibo"],
  ["taobao.com", "taobao"],
  ["aliexpress.com", "aliexpress"],
  ["ebay.com", "ebay"],
  ["quora.com", "quora"],
  ["v2ex.com", "v2ex"],
  ["apple.com", "apple"],
];

/** Match a browser-normalized hostname at a label boundary, most specific first. */
export function resolveSiteGlyphKey(host: string): SiteGlyphKey | undefined {
  let match: SiteGlyphKey | undefined;
  let matchedLen = 0;
  for (const [suffix, key] of SITE_HOSTS) {
    if (host === suffix) return key;
    if (suffix.length > matchedLen && host.endsWith(`.${suffix}`)) {
      match = key;
      matchedLen = suffix.length;
    }
  }
  return match;
}
