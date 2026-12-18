import { unzip } from "fflate";

export interface EpubMetadata {
  title: string;
  author: string;
  language: string;
  description: string;
  publisher: string;
}

export interface EpubManifestItem {
  id: string;
  /** Normalized path relative to ZIP root (no leading slash). */
  href: string;
  mediaType: string;
  properties: string[];
}

export interface EpubSpineItem {
  index: number;
  idref: string;
  href: string;
  mediaType: string;
  linear: boolean;
}

export interface EpubTocItem {
  id: string;
  label: string;
  /** Normalized path relative to ZIP root (without fragment). */
  href: string;
  fragment: string | null;
  /** Matching index in `spine`, or -1 if unresolved. */
  spineIndex: number;
  children: EpubTocItem[];
}

export interface EpubRenderedChapter {
  index: number;
  href: string;
  title: string;
  html: string;
  css: string;
}

export interface EpubSearchMatch {
  spineIndex: number;
  chapterTitle: string;
  excerpt: string;
  matchIndexInChapter: number;
}

const MIME_BY_EXT: Record<string, string> = {
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".png": "image/png",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".svg": "image/svg+xml",
  ".bmp": "image/bmp",
  ".avif": "image/avif",
  ".css": "text/css",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".otf": "font/otf",
  ".mp3": "audio/mpeg",
  ".m4a": "audio/mp4",
  ".ogg": "audio/ogg",
  ".wav": "audio/wav",
  ".mp4": "video/mp4",
  ".webm": "video/webm",
  ".xhtml": "application/xhtml+xml",
  ".html": "text/html",
  ".htm": "text/html",
};

function guessMime(path: string, fallback = "application/octet-stream"): string {
  const clean = path.split(/[?#]/)[0].toLowerCase();
  const dot = clean.lastIndexOf(".");
  if (dot < 0) return fallback;
  return MIME_BY_EXT[clean.slice(dot)] ?? fallback;
}

function normalizeZipPath(path: string): string {
  const parts = path.replace(/\\/g, "/").replace(/^\/+/, "").split("/");
  const out: string[] = [];
  for (const part of parts) {
    if (!part || part === ".") continue;
    if (part === "..") {
      out.pop();
    } else {
      out.push(part);
    }
  }
  return out.join("/");
}

function dirOf(path: string): string {
  const idx = path.lastIndexOf("/");
  return idx < 0 ? "" : path.slice(0, idx + 1);
}

function splitHref(rawHref: string): { path: string; fragment: string | null } {
  const hashIdx = rawHref.indexOf("#");
  const beforeHash = hashIdx >= 0 ? rawHref.slice(0, hashIdx) : rawHref;
  const fragment = hashIdx >= 0 ? decodeSafe(rawHref.slice(hashIdx + 1)) || null : null;
  const queryIdx = beforeHash.indexOf("?");
  const clean = queryIdx >= 0 ? beforeHash.slice(0, queryIdx) : beforeHash;
  return { path: decodeSafe(clean), fragment };
}

function decodeSafe(input: string): string {
  try {
    return decodeURIComponent(input);
  } catch {
    return input;
  }
}

function resolveRelative(baseFilePath: string, rawHref: string): {
  path: string;
  fragment: string | null;
} {
  const { path, fragment } = splitHref(rawHref.trim());
  if (!path) {
    return { path: normalizeZipPath(baseFilePath), fragment };
  }
  if (path.startsWith("/")) {
    return { path: normalizeZipPath(path), fragment };
  }
  return { path: normalizeZipPath(dirOf(baseFilePath) + path), fragment };
}

function isExternalHref(href: string): boolean {
  return /^(https?:|mailto:|tel:|data:|blob:|javascript:)/i.test(href.trim());
}

function parseXml(text: string): Document {
  const parser = new DOMParser();
  const doc = parser.parseFromString(text, "application/xml");
  if (doc.querySelector("parsererror")) {
    return parser.parseFromString(text, "text/html");
  }
  return doc;
}

function parseXhtml(text: string): Document {
  const parser = new DOMParser();
  const doc = parser.parseFromString(text, "application/xhtml+xml");
  if (doc.querySelector("parsererror")) {
    return parser.parseFromString(text, "text/html");
  }
  return doc;
}

function findElementsByLocalName(root: Document | Element, localName: string): Element[] {
  const lower = localName.toLowerCase();
  const all = root.getElementsByTagName("*");
  const result: Element[] = [];
  for (let i = 0; i < all.length; i++) {
    const el = all[i];
    if (el.localName.toLowerCase() === lower) {
      result.push(el);
    }
  }
  return result;
}

function firstTextByLocalName(root: Document | Element, localName: string): string {
  const els = findElementsByLocalName(root, localName);
  for (const el of els) {
    const text = el.textContent?.trim();
    if (text) return text;
  }
  return "";
}

function unzipAsync(bytes: Uint8Array): Promise<Record<string, Uint8Array>> {
  return new Promise((resolve, reject) => {
    unzip(bytes, (err, data) => {
      if (err) reject(err);
      else resolve(data);
    });
  });
}

export class EpubBook {
  readonly metadata: EpubMetadata;
  readonly manifest: Map<string, EpubManifestItem>;
  readonly spine: EpubSpineItem[];
  readonly toc: EpubTocItem[];
  readonly coverUrl: string | null;

  private readonly files: Map<string, Uint8Array>;
  private readonly filesLower: Map<string, Uint8Array>;
  private readonly manifestByHref: Map<string, EpubManifestItem>;
  private readonly spineIndexByHref: Map<string, number>;
  private readonly blobUrls = new Map<string, string>();
  private readonly renderedCache = new Map<number, EpubRenderedChapter>();
  private readonly plainTextCache = new Map<number, string>();
  private readonly decoder = new TextDecoder("utf-8", { fatal: false });
  private disposed = false;

  private constructor(init: {
    files: Map<string, Uint8Array>;
    filesLower: Map<string, Uint8Array>;
    metadata: EpubMetadata;
    manifest: Map<string, EpubManifestItem>;
    manifestByHref: Map<string, EpubManifestItem>;
    spine: EpubSpineItem[];
    spineIndexByHref: Map<string, number>;
    toc: EpubTocItem[];
    coverHref: string | null;
  }) {
    this.files = init.files;
    this.filesLower = init.filesLower;
    this.metadata = init.metadata;
    this.manifest = init.manifest;
    this.manifestByHref = init.manifestByHref;
    this.spine = init.spine;
    this.spineIndexByHref = init.spineIndexByHref;
    this.toc = init.toc;
    this.coverUrl = init.coverHref ? this.getBlobUrl(init.coverHref) : null;
  }

  static async open(buffer: ArrayBuffer): Promise<EpubBook> {
    const rawFiles = await unzipAsync(new Uint8Array(buffer));
    const files = new Map<string, Uint8Array>();
    const filesLower = new Map<string, Uint8Array>();
    for (const [key, data] of Object.entries(rawFiles)) {
      const norm = normalizeZipPath(key);
      files.set(norm, data);
      filesLower.set(norm.toLowerCase(), data);
    }

    const decoder = new TextDecoder("utf-8", { fatal: false });
    const readText = (path: string): string | null => {
      const norm = normalizeZipPath(path);
      const data =
        files.get(norm) ??
        files.get(decodeSafe(norm)) ??
        filesLower.get(norm.toLowerCase()) ??
        filesLower.get(decodeSafe(norm).toLowerCase());
      return data ? decoder.decode(data) : null;
    };

    // 1. Locate OPF via META-INF/container.xml
    const containerXml = readText("META-INF/container.xml");
    let opfPath = "";
    if (containerXml) {
      const containerDoc = parseXml(containerXml);
      const rootfiles = findElementsByLocalName(containerDoc, "rootfile");
      for (const rf of rootfiles) {
        const fullPath = rf.getAttribute("full-path");
        if (fullPath) {
          opfPath = normalizeZipPath(fullPath);
          break;
        }
      }
    }
    if (!opfPath) {
      // Fallback: find any .opf file in the archive
      for (const key of files.keys()) {
        if (key.toLowerCase().endsWith(".opf")) {
          opfPath = key;
          break;
        }
      }
    }
    if (!opfPath) {
      throw new Error("Invalid EPUB: OPF package file not found");
    }

    const opfXml = readText(opfPath);
    if (!opfXml) {
      throw new Error(`Invalid EPUB: cannot read OPF file (${opfPath})`);
    }
    const opfDoc = parseXml(opfXml);

    // 2. Parse metadata
    const metadataEl = findElementsByLocalName(opfDoc, "metadata")[0] ?? opfDoc;
    const metadata: EpubMetadata = {
      title: firstTextByLocalName(metadataEl, "title"),
      author: firstTextByLocalName(metadataEl, "creator"),
      language: firstTextByLocalName(metadataEl, "language"),
      description: firstTextByLocalName(metadataEl, "description"),
      publisher: firstTextByLocalName(metadataEl, "publisher"),
    };

    // 3. Parse manifest
    const manifest = new Map<string, EpubManifestItem>();
    const manifestByHref = new Map<string, EpubManifestItem>();
    const manifestEl = findElementsByLocalName(opfDoc, "manifest")[0];
    if (manifestEl) {
      for (const itemEl of findElementsByLocalName(manifestEl, "item")) {
        const id = itemEl.getAttribute("id") ?? "";
        const rawHref = itemEl.getAttribute("href") ?? "";
        if (!id || !rawHref) continue;
        const resolved = resolveRelative(opfPath, rawHref).path;
        const mediaType = itemEl.getAttribute("media-type") ?? guessMime(resolved);
        const properties = (itemEl.getAttribute("properties") ?? "")
          .split(/\s+/)
          .filter(Boolean);
        const item: EpubManifestItem = { id, href: resolved, mediaType, properties };
        manifest.set(id, item);
        manifestByHref.set(resolved.toLowerCase(), item);
      }
    }

    // 4. Parse spine
    const spine: EpubSpineItem[] = [];
    const spineIndexByHref = new Map<string, number>();
    const spineEl = findElementsByLocalName(opfDoc, "spine")[0];
    const spineTocId = spineEl?.getAttribute("toc") ?? "";
    if (spineEl) {
      for (const itemref of findElementsByLocalName(spineEl, "itemref")) {
        const idref = itemref.getAttribute("idref") ?? "";
        const item = manifest.get(idref);
        if (!item) continue;
        const linear = itemref.getAttribute("linear") !== "no";
        const idx = spine.length;
        spine.push({
          index: idx,
          idref,
          href: item.href,
          mediaType: item.mediaType,
          linear,
        });
        spineIndexByHref.set(item.href.toLowerCase(), idx);
      }
    }
    if (spine.length === 0) {
      throw new Error("Invalid EPUB: empty spine");
    }

    // 5. Find cover image
    let coverHref: string | null = null;
    for (const item of manifest.values()) {
      if (item.properties.includes("cover-image")) {
        coverHref = item.href;
        break;
      }
    }
    if (!coverHref) {
      for (const metaEl of findElementsByLocalName(metadataEl, "meta")) {
        if (metaEl.getAttribute("name")?.toLowerCase() === "cover") {
          const coverId = metaEl.getAttribute("content");
          if (coverId && manifest.has(coverId)) {
            coverHref = manifest.get(coverId)!.href;
            break;
          }
        }
      }
    }
    if (!coverHref) {
      for (const item of manifest.values()) {
        if (
          item.mediaType.startsWith("image/") &&
          (item.id.toLowerCase().includes("cover") ||
            item.href.toLowerCase().includes("cover"))
        ) {
          coverHref = item.href;
          break;
        }
      }
    }

    // 6. Parse TOC (EPUB 3 nav -> EPUB 2 ncx -> fallback spine)
    let toc: EpubTocItem[] = [];
    const navItem = Array.from(manifest.values()).find((item) =>
      item.properties.includes("nav"),
    );
    if (navItem) {
      const navText = readText(navItem.href);
      if (navText) {
        toc = EpubBook.parseNavToc(navText, navItem.href, spineIndexByHref);
      }
    }
    if (toc.length === 0) {
      const ncxItem =
        (spineTocId ? manifest.get(spineTocId) : undefined) ??
        Array.from(manifest.values()).find(
          (item) =>
            item.mediaType === "application/x-dtbncx+xml" ||
            item.href.toLowerCase().endsWith(".ncx"),
        );
      if (ncxItem) {
        const ncxText = readText(ncxItem.href);
        if (ncxText) {
          toc = EpubBook.parseNcxToc(ncxText, ncxItem.href, spineIndexByHref);
        }
      }
    }
    if (toc.length === 0) {
      toc = spine.map((s, idx) => ({
        id: `spine-${idx}`,
        label: s.href.split("/").pop()?.replace(/\.(x?html?|xml)$/i, "") || `Chapter ${idx + 1}`,
        href: s.href,
        fragment: null,
        spineIndex: idx,
        children: [],
      }));
    }

    return new EpubBook({
      files,
      filesLower,
      metadata,
      manifest,
      manifestByHref,
      spine,
      spineIndexByHref,
      toc,
      coverHref,
    });
  }

  private static parseNavToc(
    navText: string,
    navHref: string,
    spineIndexByHref: Map<string, number>,
  ): EpubTocItem[] {
    const doc = parseXhtml(navText);
    const navs = findElementsByLocalName(doc, "nav");
    const tocNav =
      navs.find((n) => {
        const epubType =
          n.getAttribute("epub:type") ??
          n.getAttributeNS("http://www.idpf.org/2007/ops", "type") ??
          "";
        const role = n.getAttribute("role") ?? "";
        return /\btoc\b/i.test(epubType) || role === "doc-toc";
      }) ?? navs[0];
    if (!tocNav) return [];

    const rootOl = Array.from(tocNav.children).find(
      (el) => el.localName.toLowerCase() === "ol",
    );
    if (!rootOl) return [];

    let counter = 0;
    const parseList = (ol: Element): EpubTocItem[] => {
      const items: EpubTocItem[] = [];
      for (const li of Array.from(ol.children)) {
        if (li.localName.toLowerCase() !== "li") continue;
        const link = Array.from(li.children).find(
          (el) => el.localName.toLowerCase() === "a",
        );
        const span = Array.from(li.children).find(
          (el) => el.localName.toLowerCase() === "span",
        );
        const subOl = Array.from(li.children).find(
          (el) => el.localName.toLowerCase() === "ol",
        );
        const label = (link?.textContent ?? span?.textContent ?? "").replace(/\s+/g, " ").trim();
        const rawHref = link?.getAttribute("href") ?? "";
        let resolvedPath = "";
        let fragment: string | null = null;
        let spineIndex = -1;
        if (rawHref && !isExternalHref(rawHref)) {
          const resolved = resolveRelative(navHref, rawHref);
          resolvedPath = resolved.path;
          fragment = resolved.fragment;
          spineIndex = spineIndexByHref.get(resolvedPath.toLowerCase()) ?? -1;
        }
        const children = subOl ? parseList(subOl) : [];
        if (label || children.length > 0) {
          items.push({
            id: `toc-${++counter}`,
            label: label || "Untitled",
            href: resolvedPath,
            fragment,
            spineIndex,
            children,
          });
        }
      }
      return items;
    };

    return parseList(rootOl);
  }

  private static parseNcxToc(
    ncxText: string,
    ncxHref: string,
    spineIndexByHref: Map<string, number>,
  ): EpubTocItem[] {
    const doc = parseXml(ncxText);
    const navMap = findElementsByLocalName(doc, "navMap")[0];
    if (!navMap) return [];

    let counter = 0;
    const parsePoints = (parent: Element): EpubTocItem[] => {
      const items: EpubTocItem[] = [];
      for (const el of Array.from(parent.children)) {
        if (el.localName.toLowerCase() !== "navpoint") continue;
        const labelEl = findElementsByLocalName(el, "text")[0];
        const contentEl = Array.from(el.children).find(
          (c) => c.localName.toLowerCase() === "content",
        );
        const label = (labelEl?.textContent ?? "").replace(/\s+/g, " ").trim();
        const src = contentEl?.getAttribute("src") ?? "";
        let resolvedPath = "";
        let fragment: string | null = null;
        let spineIndex = -1;
        if (src && !isExternalHref(src)) {
          const resolved = resolveRelative(ncxHref, src);
          resolvedPath = resolved.path;
          fragment = resolved.fragment;
          spineIndex = spineIndexByHref.get(resolvedPath.toLowerCase()) ?? -1;
        }
        const children = parsePoints(el);
        items.push({
          id: el.getAttribute("id") || `ncx-${++counter}`,
          label: label || "Untitled",
          href: resolvedPath,
          fragment,
          spineIndex,
          children,
        });
      }
      return items;
    };

    return parsePoints(navMap);
  }

  private getFileBytes(path: string): Uint8Array | null {
    const norm = normalizeZipPath(path);
    return (
      this.files.get(norm) ??
      this.files.get(decodeSafe(norm)) ??
      this.filesLower.get(norm.toLowerCase()) ??
      this.filesLower.get(decodeSafe(norm).toLowerCase()) ??
      null
    );
  }

  private getFileText(path: string): string | null {
    const bytes = this.getFileBytes(path);
    return bytes ? this.decoder.decode(bytes) : null;
  }

  private getBlobUrl(path: string): string | null {
    if (this.disposed) return null;
    const norm = normalizeZipPath(path);
    const key = norm.toLowerCase();
    const cached = this.blobUrls.get(key);
    if (cached) return cached;

    const bytes = this.getFileBytes(norm);
    if (!bytes) return null;

    const mime = this.manifestByHref.get(key)?.mediaType ?? guessMime(norm);
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const blob = new Blob([copy], { type: mime });
    const url = URL.createObjectURL(blob);
    this.blobUrls.set(key, url);
    return url;
  }

  private rewriteCssUrls(cssText: string, cssPath: string): string {
    return cssText.replace(
      /url\(\s*(['"]?)([^'")]+)\1\s*\)/gi,
      (match, quote: string, rawUrl: string) => {
        const trimmed = rawUrl.trim();
        if (!trimmed || isExternalHref(trimmed)) return match;
        const { path } = resolveRelative(cssPath, trimmed);
        const blobUrl = this.getBlobUrl(path);
        return blobUrl ? `url(${quote}${blobUrl}${quote})` : match;
      },
    );
  }

  resolveSpineIndex(href: string): number {
    return this.spineIndexByHref.get(normalizeZipPath(href).toLowerCase()) ?? -1;
  }

  getChapterTitle(spineIndex: number): string {
    const findInToc = (items: EpubTocItem[]): string | null => {
      for (const item of items) {
        if (item.spineIndex === spineIndex && item.label) return item.label;
        const sub = findInToc(item.children);
        if (sub) return sub;
      }
      return null;
    };
    const fromToc = findInToc(this.toc);
    if (fromToc) return fromToc;
    const rendered = this.renderedCache.get(spineIndex);
    if (rendered?.title) return rendered.title;
    return `${spineIndex + 1} / ${this.spine.length}`;
  }

  renderChapter(spineIndex: number): EpubRenderedChapter | null {
    const spineItem = this.spine[spineIndex];
    if (!spineItem) return null;
    const cached = this.renderedCache.get(spineIndex);
    if (cached) return cached;

    const raw = this.getFileText(spineItem.href);
    if (raw == null) return null;

    const doc = parseXhtml(raw);

    // Collect stylesheets (external <link> + inline <style>)
    const cssParts: string[] = [];
    for (const link of Array.from(doc.querySelectorAll('link[rel~="stylesheet"]'))) {
      const href = link.getAttribute("href");
      if (href && !isExternalHref(href)) {
        const { path } = resolveRelative(spineItem.href, href);
        const cssText = this.getFileText(path);
        if (cssText) {
          cssParts.push(this.rewriteCssUrls(cssText, path));
        }
      }
      link.remove();
    }
    for (const style of Array.from(doc.querySelectorAll("style"))) {
      if (style.textContent) {
        cssParts.push(this.rewriteCssUrls(style.textContent, spineItem.href));
      }
      style.remove();
    }

    // Remove unsafe elements
    for (const el of Array.from(
      doc.querySelectorAll("script, iframe, object, embed, base, meta"),
    )) {
      el.remove();
    }

    const body = doc.body ?? doc.documentElement;
    if (!body) return null;

    // Strip inline event handlers
    for (const el of Array.from(body.querySelectorAll("*"))) {
      for (const attr of Array.from(el.attributes)) {
        if (attr.name.toLowerCase().startsWith("on")) {
          el.removeAttribute(attr.name);
        }
      }
      const inlineStyle = el.getAttribute("style");
      if (inlineStyle && inlineStyle.includes("url(")) {
        el.setAttribute("style", this.rewriteCssUrls(inlineStyle, spineItem.href));
      }
    }

    // Rewrite image & media sources to Blob URLs
    for (const el of Array.from(body.querySelectorAll("img, audio, video, source"))) {
      const src = el.getAttribute("src");
      if (src && !isExternalHref(src)) {
        const { path } = resolveRelative(spineItem.href, src);
        const blobUrl = this.getBlobUrl(path);
        if (blobUrl) el.setAttribute("src", blobUrl);
      }
      if (el.tagName.toLowerCase() === "img") {
        el.setAttribute("loading", "lazy");
      }
    }

    // Rewrite SVG <image href / xlink:href>
    for (const el of findElementsByLocalName(body, "image")) {
      const href =
        el.getAttribute("href") ??
        el.getAttribute("xlink:href") ??
        el.getAttributeNS("http://www.w3.org/1999/xlink", "href");
      if (href && !isExternalHref(href)) {
        const { path } = resolveRelative(spineItem.href, href);
        const blobUrl = this.getBlobUrl(path);
        if (blobUrl) {
          el.setAttribute("href", blobUrl);
          el.setAttribute("xlink:href", blobUrl);
        }
      }
    }

    // Annotate links for internal chapter navigation
    for (const a of Array.from(body.querySelectorAll("a[href]"))) {
      const rawHref = a.getAttribute("href") ?? "";
      if (!rawHref) continue;
      if (isExternalHref(rawHref)) {
        a.setAttribute("data-epub-external", "1");
        a.setAttribute("target", "_blank");
        a.setAttribute("rel", "noopener noreferrer");
      } else {
        const { path, fragment } = resolveRelative(spineItem.href, rawHref);
        const targetIndex = this.resolveSpineIndex(path);
        if (targetIndex >= 0) {
          a.setAttribute("data-epub-spine", String(targetIndex));
          if (fragment) a.setAttribute("data-epub-fragment", fragment);
        } else if (fragment) {
          a.setAttribute("data-epub-spine", String(spineIndex));
          a.setAttribute("data-epub-fragment", fragment);
        }
      }
    }

    const docTitle =
      doc.querySelector("title")?.textContent?.trim() ||
      body.querySelector("h1, h2, h3")?.textContent?.trim() ||
      "";

    // Serialize body children
    const html = body.innerHTML;
    const result: EpubRenderedChapter = {
      index: spineIndex,
      href: spineItem.href,
      title: docTitle,
      html,
      css: cssParts.join("\n"),
    };
    this.renderedCache.set(spineIndex, result);
    return result;
  }

  private getChapterPlainText(spineIndex: number): string {
    const cached = this.plainTextCache.get(spineIndex);
    if (cached != null) return cached;
    const spineItem = this.spine[spineIndex];
    if (!spineItem) return "";
    const raw = this.getFileText(spineItem.href);
    if (!raw) return "";
    const doc = parseXhtml(raw);
    for (const el of Array.from(doc.querySelectorAll("script, style"))) {
      el.remove();
    }
    const text = (doc.body?.textContent ?? "").replace(/\s+/g, " ").trim();
    this.plainTextCache.set(spineIndex, text);
    return text;
  }

  search(query: string, maxResults = 150): EpubSearchMatch[] {
    const trimmed = query.trim();
    if (!trimmed) return [];
    const needle = trimmed.toLowerCase();
    const matches: EpubSearchMatch[] = [];

    for (let i = 0; i < this.spine.length; i++) {
      if (matches.length >= maxResults) break;
      const text = this.getChapterPlainText(i);
      if (!text) continue;
      const lower = text.toLowerCase();
      let pos = 0;
      let matchIdx = 0;
      while (matches.length < maxResults) {
        const found = lower.indexOf(needle, pos);
        if (found < 0) break;
        const start = Math.max(0, found - 28);
        const end = Math.min(text.length, found + needle.length + 44);
        const prefix = start > 0 ? "…" : "";
        const suffix = end < text.length ? "…" : "";
        matches.push({
          spineIndex: i,
          chapterTitle: this.getChapterTitle(i),
          excerpt: `${prefix}${text.slice(start, end)}${suffix}`,
          matchIndexInChapter: matchIdx,
        });
        matchIdx += 1;
        pos = found + Math.max(1, needle.length);
      }
    }

    return matches;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    for (const url of this.blobUrls.values()) {
      URL.revokeObjectURL(url);
    }
    this.blobUrls.clear();
    this.renderedCache.clear();
    this.plainTextCache.clear();
  }
}
