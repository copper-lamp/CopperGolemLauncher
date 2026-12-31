// readme 渲染：把来源原文安全地转成可插入 DOM 的 HTML。
//
// 两个来源格式不同，必须分别处理，否则会出现「源码直接显示」的不兼容现象：
// - CurseForge 项目描述为 HTML 片段；
// - LIP（LL 模组）的 readme 取自 GitHub 仓库，为 Markdown 原文。
//
// Markdown 先转成 HTML。相对路径先解析为绝对地址，再用 DOMPurify 净化最终文档。

import DOMPurify from "dompurify";
import { marked } from "marked";

/** 原文格式。 */
export type ReadmeFormat = "markdown" | "html";

export interface RepositoryDocument {
  path: string;
  reference: string;
}

/** 净化白名单：仅保留文档类标签，剔除表单 / 嵌入 / 样式等可执行或影响布局的节点。 */
const ALLOWED_TAGS = [
  "a", "b", "blockquote", "br", "code", "dd", "del", "details", "div", "dl", "dt",
  "em", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "i", "img", "input", "kbd", "li",
  "ol", "p", "picture", "pre", "s", "samp", "source", "span", "strong", "sub",
  "summary", "sup", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul", "var",
];

const ALLOWED_ATTR = [
  "align", "alt", "checked", "class", "colspan", "disabled", "height", "href",
  "rowspan", "src", "srcset", "start", "title", "type", "width",
];

/**
 * 渲染 readme 原文为可安全插入的 HTML。
 *
 * @param raw     来源返回的原文；空值返回空串。
 * @param format  `markdown`（lip）或 `html`（CurseForge）。
 * @param baseUrl 相对链接 / 图片的基准地址（如仓库主页），缺省则不转换。
 */
export function renderReadme(
  raw: string | null | undefined,
  format: ReadmeFormat,
  baseUrl?: string | null,
  document?: RepositoryDocument,
): string {
  if (!raw || !raw.trim()) return "";

  let html: string;
  if (format === "markdown") {
    html = marked.parse(raw, { async: false, gfm: true, breaks: false });
    html = convertGithubAlerts(html);
  } else {
    html = raw;
  }

  html = normalizeReadmeAlignment(html);
  const clean = DOMPurify.sanitize(absolutize(html, baseUrl, document), {
    ALLOWED_TAGS,
    ALLOWED_ATTR,
    // These layout attributes carry dimensions or counts, never URLs.
    ADD_URI_SAFE_ATTR: ["width", "height", "colspan", "rowspan", "start"],
    ALLOWED_URI_REGEXP: /^(?:https?|mailto|tel|#|\/(?!\/)|\.\/|\.\.\/)/i,
    RETURN_DOM: true,
  }) as HTMLElement;

  clean.querySelectorAll("a[href]").forEach((link) => {
    if (link.getAttribute("href")?.startsWith("#")) return;
    link.setAttribute("target", "_blank");
    link.setAttribute("rel", "noopener noreferrer nofollow");
  });
  return clean.innerHTML;
}

function normalizeReadmeAlignment(html: string): string {
  const doc = new DOMParser().parseFromString(html, "text/html");
  doc.querySelectorAll("[align]").forEach((element) => {
    const align = element.getAttribute("align")?.toLowerCase();
    if (align === "center" || align === "left" || align === "right" || align === "justify") {
      element.classList.add(`cd-readme-align-${align}`);
    }
    element.removeAttribute("align");
  });
  return doc.body.innerHTML;
}

/** GitHub 告警块类型（`> [!TYPE]`），与 GitHub 官方语法一致。 */
const ALERT_TYPES = ["note", "tip", "important", "warning", "caution"] as const;
const ALERT_PATTERN = new RegExp(`^\\[!(${ALERT_TYPES.join("|")})\\][ \\t]*\\r?\\n?`, "i");

/**
 * 把 GitHub 告警语法 `> [!WARNING]` 转成带类型的引用块。
 *
 * `marked` 不认识该扩展语法，不转换会在正文里原样显示 `[!WARNING]` 文本
 * （用户反馈的「不兼容显示」之一）。转换后由 `.cd-doc blockquote.cd-alert--*`
 * 按类型着色。
 *
 * 标记一定位于引用块首个段落的首个文本节点起始处，因此只裁切该节点，
 * 不跨元素边界（首行后常紧跟 `<strong>` 等行内元素，跨节点裁切会损坏正文）。
 */
function convertGithubAlerts(html: string): string {
  const doc = new DOMParser().parseFromString(html, "text/html");
  doc.querySelectorAll("blockquote").forEach((quote) => {
    const first = quote.querySelector("p");
    const firstText = first?.firstChild;
    if (!first || !firstText || firstText.nodeType !== Node.TEXT_NODE) return;

    const text = firstText.textContent ?? "";
    const marker = ALERT_PATTERN.exec(text);
    if (!marker) return;
    const kind = marker[1].toLowerCase();

    firstText.textContent = text.slice(marker[0].length);
    if (!(first.textContent ?? "").trim()) first.remove();

    const title = doc.createElement("p");
    title.className = "cd-alert__title";
    title.textContent = kind.toUpperCase();
    quote.classList.add("cd-alert", `cd-alert--${kind}`);
    quote.prepend(title);
  });
  return doc.body.innerHTML;
}

/**
 * 把相对链接和图片地址改写为绝对地址，交给净化规则校验。
 *
 * 纯 DOM 变换（不注册 DOMPurify 全局 hook），避免污染全局状态。
 */
function absolutize(html: string, baseUrl?: string | null, document?: RepositoryDocument): string {
  const doc = new DOMParser().parseFromString(html, "text/html");
  if (!baseUrl || !baseUrl.trim()) return doc.body.innerHTML;

  // 仓库文档链接打开 GitHub 文件页，图片直接请求原始文件。
  const repo = parseGithubRepo(baseUrl);
  const base = baseUrl.trim().replace(/\/+$/, "");
  const reference = encodeURIComponent(document?.reference ?? "HEAD");
  const folder = document?.path.split("/").slice(0, -1).map(encodeURIComponent).join("/") || "";
  const linkBase = repo ? `${repo.host}/${repo.owner}/${repo.repo}/blob/${reference}` : base;
  const assetBase = repo ? `https://raw.githubusercontent.com/${repo.owner}/${repo.repo}/${reference}` : base;
  const resolve = (url: string, targetBase: string) => {
    if (!repo || url.startsWith("/")) return joinUrl(targetBase, url);
    // Resolve ../ within the repository before appending the GitHub ref.
    const resolved = new URL(url, `https://github.com/${folder ? `${folder}/` : ""}`);
    return `${targetBase}${resolved.pathname}${resolved.search}${resolved.hash}`;
  };

  doc.querySelectorAll("a[href]").forEach((a) => {
    const href = a.getAttribute("href") ?? "";
    if (isRelative(href)) {
      a.setAttribute("href", resolve(href, linkBase));
    }
  });

  doc.querySelectorAll("img[src]").forEach((img) => {
    const src = img.getAttribute("src") ?? "";
    if (isRelative(src)) img.setAttribute("src", resolve(src, assetBase));
  });

  doc.querySelectorAll("img[srcset], source[srcset]").forEach((s) => {
    const srcset = s.getAttribute("srcset") ?? "";
    const fixed = srcset
      .split(",")
      .map((part) => {
        const [url, ...rest] = part.trim().split(/\s+/);
        if (!url || !isRelative(url)) return part.trim();
        return [resolve(url, assetBase), ...rest].join(" ");
      })
      .join(", ");
    s.setAttribute("srcset", fixed);
  });

  return doc.body.innerHTML;
}

/** 识别 GitHub 仓库主页，返回归一后的三要素；非 GitHub 返回 null。 */
function parseGithubRepo(
  url: string,
): { host: string; owner: string; repo: string } | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  const host = parsed.hostname.toLowerCase();
  if (host !== "github.com" && host !== "www.github.com") return null;
  const segs = parsed.pathname.split("/").filter(Boolean);
  const owner = segs[0];
  const repo = segs[1]?.replace(/\.git$/, "");
  if (!owner || !repo) return null;
  return { host: "https://github.com", owner, repo };
}

/** Only same-repository Markdown links are handled by the detail route. */
export function repositoryDocumentLink(href: string, repoUrl: string): (RepositoryDocument & { anchor: string }) | null {
  const repo = parseGithubRepo(repoUrl);
  if (!repo) return null;
  try {
    const url = new URL(href);
    if (url.protocol !== "https:" || url.username || url.password || url.port) return null;
    const parts = url.pathname.slice(1).split("/").map(decodeURIComponent);
    const [owner, name] = parts.splice(0, 2);
    if (owner?.toLowerCase() !== repo.owner.toLowerCase() || name?.toLowerCase() !== repo.repo.toLowerCase()) return null;
    if (url.hostname === "github.com" || url.hostname === "www.github.com") {
      if (!["blob", "raw"].includes(parts.shift() ?? "")) return null;
    } else if (url.hostname !== "raw.githubusercontent.com") {
      return null;
    }
    const [reference, ...path] = parts;
    if (parts.some((part) => !part || part === "." || part === ".." || part.includes("/") || part.includes("\\"))) return null;
    if (!reference || !/\.(md|markdown)$/i.test(path[path.length - 1] ?? "")) return null;
    return { path: path.join("/"), reference, anchor: decodeURIComponent(url.hash.slice(1)) };
  } catch {
    return null;
  }
}

/** 判断是否为相对路径（含锚点与协议相对写法）。 */
function isRelative(url: string): boolean {
  if (!url) return false;
  if (url.startsWith("#")) return false;
  if (url.startsWith("//")) return false;
  return !/^[a-z][a-z0-9+.-]*:/i.test(url);
}

/** 拼接基准与相对路径，处理 `./`、`../` 与根路径。 */
function joinUrl(base: string, rel: string): string {
  if (rel.startsWith("/")) {
    // 根路径：取基准的 origin（+ 仓库层级由调用方保证）。
    try {
      return new URL(rel, base).toString();
    } catch {
      return rel;
    }
  }
  try {
    return new URL(rel, `${base}/`).toString();
  } catch {
    return rel;
  }
}
