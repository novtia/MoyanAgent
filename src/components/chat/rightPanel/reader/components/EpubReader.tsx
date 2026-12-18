import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { api, srcOf } from "../../../../../api/tauri";
import { normalizeReaderPath, readerFileName } from "../../../../../store/reader";
import {
  EpubBook,
  type EpubRenderedChapter,
  type EpubSearchMatch,
  type EpubTocItem,
} from "../../../../../utils/epub";

export interface EpubReaderProps {
  path: string;
}

type EpubFontChoice = "inherit" | "serif" | "sans" | "kai";

interface EpubReaderPrefs {
  fontSize: number;
  lineHeight: number;
  maxWidth: number;
  fontFamily: EpubFontChoice;
}

interface EpubProgressEntry {
  spineIndex: number;
  scrollRatio: number;
  updatedAt: number;
}

const PREFS_KEY = "atelier:epub-reader:prefs";
const PROGRESS_KEY = "atelier:epub-reader:progress";
const MAX_PROGRESS_ENTRIES = 100;

const DEFAULT_PREFS: EpubReaderPrefs = {
  fontSize: 17,
  lineHeight: 1.85,
  maxWidth: 740,
  fontFamily: "inherit",
};

const FONT_STACKS: Record<EpubFontChoice, string> = {
  inherit: "inherit",
  serif:
    '"Noto Serif SC", "Source Han Serif SC", "Songti SC", "STSong", Georgia, Cambria, serif',
  sans:
    '"Noto Sans SC", "PingFang SC", "Microsoft YaHei", -apple-system, BlinkMacSystemFont, sans-serif',
  kai: '"LXGW WenKai", "Kaiti SC", "STKaiti", "KaiTi", serif',
};

const LINE_HEIGHT_OPTIONS = [1.55, 1.7, 1.85, 2.0, 2.2];
const MAX_WIDTH_OPTIONS = [580, 740, 900, 1080];

function loadPrefs(): EpubReaderPrefs {
  try {
    const raw = window.localStorage.getItem(PREFS_KEY);
    if (!raw) return DEFAULT_PREFS;
    const parsed = JSON.parse(raw) as Partial<EpubReaderPrefs>;
    return {
      fontSize:
        typeof parsed.fontSize === "number"
          ? Math.max(13, Math.min(28, Math.round(parsed.fontSize)))
          : DEFAULT_PREFS.fontSize,
      lineHeight:
        typeof parsed.lineHeight === "number"
          ? Math.max(1.3, Math.min(2.4, parsed.lineHeight))
          : DEFAULT_PREFS.lineHeight,
      maxWidth:
        typeof parsed.maxWidth === "number"
          ? Math.max(480, Math.min(1200, parsed.maxWidth))
          : DEFAULT_PREFS.maxWidth,
      fontFamily:
        parsed.fontFamily === "serif" ||
        parsed.fontFamily === "sans" ||
        parsed.fontFamily === "kai" ||
        parsed.fontFamily === "inherit"
          ? parsed.fontFamily
          : DEFAULT_PREFS.fontFamily,
    };
  } catch {
    return DEFAULT_PREFS;
  }
}

function savePrefs(prefs: EpubReaderPrefs): void {
  try {
    window.localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));
  } catch {
    /* ignore storage quota errors */
  }
}

function loadProgress(path: string): EpubProgressEntry | null {
  try {
    const raw = window.localStorage.getItem(PROGRESS_KEY);
    if (!raw) return null;
    const map = JSON.parse(raw) as Record<string, EpubProgressEntry>;
    const entry = map[normalizeReaderPath(path)];
    if (
      entry &&
      typeof entry.spineIndex === "number" &&
      typeof entry.scrollRatio === "number"
    ) {
      return entry;
    }
    return null;
  } catch {
    return null;
  }
}

function saveProgress(path: string, spineIndex: number, scrollRatio: number): void {
  try {
    const raw = window.localStorage.getItem(PROGRESS_KEY);
    const map: Record<string, EpubProgressEntry> = raw ? JSON.parse(raw) : {};
    map[normalizeReaderPath(path)] = {
      spineIndex,
      scrollRatio: Math.max(0, Math.min(1, scrollRatio)),
      updatedAt: Date.now(),
    };
    const keys = Object.keys(map);
    if (keys.length > MAX_PROGRESS_ENTRIES) {
      keys
        .sort((a, b) => (map[a]?.updatedAt ?? 0) - (map[b]?.updatedAt ?? 0))
        .slice(0, keys.length - MAX_PROGRESS_ENTRIES)
        .forEach((k) => {
          delete map[k];
        });
    }
    window.localStorage.setItem(PROGRESS_KEY, JSON.stringify(map));
  } catch {
    /* ignore */
  }
}

function buildShadowBaseCss(prefs: EpubReaderPrefs): string {
  const fontStack = FONT_STACKS[prefs.fontFamily];
  return `
    :host {
      display: block;
      color: var(--ink, #1f2328);
      font-family: ${fontStack};
      font-size: ${prefs.fontSize}px;
      line-height: ${prefs.lineHeight};
      word-break: break-word;
      overflow-wrap: anywhere;
      -webkit-font-smoothing: antialiased;
    }
    *, *::before, *::after {
      box-sizing: border-box;
    }
    .epub-chapter-root {
      color: var(--ink, #1f2328) !important;
      background: transparent !important;
      font-family: ${fontStack};
      font-size: ${prefs.fontSize}px;
      line-height: ${prefs.lineHeight};
    }
    .epub-chapter-root p,
    .epub-chapter-root div,
    .epub-chapter-root li,
    .epub-chapter-root dd,
    .epub-chapter-root dt,
    .epub-chapter-root blockquote {
      color: inherit;
      background-color: transparent !important;
      line-height: ${prefs.lineHeight};
    }
    .epub-chapter-root p {
      margin: 0.75em 0;
    }
    .epub-chapter-root h1,
    .epub-chapter-root h2,
    .epub-chapter-root h3,
    .epub-chapter-root h4,
    .epub-chapter-root h5,
    .epub-chapter-root h6 {
      color: var(--ink, inherit);
      line-height: 1.35;
      margin: 1.25em 0 0.6em;
      font-weight: 650;
    }
    .epub-chapter-root h1 { font-size: 1.55em; }
    .epub-chapter-root h2 { font-size: 1.32em; }
    .epub-chapter-root h3 { font-size: 1.15em; }
    .epub-chapter-root a {
      color: var(--accent, #2563eb);
      text-decoration: underline;
      text-underline-offset: 2px;
      cursor: pointer;
    }
    .epub-chapter-root img,
    .epub-chapter-root svg,
    .epub-chapter-root video {
      max-width: 100% !important;
      height: auto !important;
    }
    .epub-chapter-root img {
      display: inline-block;
      border-radius: 4px;
    }
    .epub-chapter-root blockquote {
      margin: 1em 0;
      padding: 0.25em 0 0.25em 1em;
      border-left: 3px solid var(--line-strong, var(--line, rgba(127,127,127,0.35)));
      color: var(--ink-soft, inherit);
    }
    .epub-chapter-root pre,
    .epub-chapter-root code {
      font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
      font-size: 0.9em;
    }
    .epub-chapter-root pre {
      overflow-x: auto;
      padding: 12px 14px;
      border-radius: 6px;
      background: var(--bg-sunk, rgba(127,127,127,0.08)) !important;
    }
    .epub-chapter-root table {
      border-collapse: collapse;
      max-width: 100%;
      margin: 1em 0;
      font-size: 0.92em;
    }
    .epub-chapter-root th,
    .epub-chapter-root td {
      border: 1px solid var(--line, rgba(127,127,127,0.25));
      padding: 6px 10px;
    }
    .epub-chapter-root hr {
      border: none;
      border-top: 1px solid var(--line, rgba(127,127,127,0.25));
      margin: 1.6em 0;
    }
    .epub-chapter-root mark.epub-search-hit {
      background: rgba(250, 204, 21, 0.45);
      color: inherit;
      border-radius: 2px;
      padding: 0 1px;
    }
    .epub-chapter-root mark.epub-search-hit.is-active {
      background: rgba(249, 115, 22, 0.65);
      outline: 2px solid rgba(249, 115, 22, 0.45);
    }
  `;
}

function highlightQueryInRoot(
  root: HTMLElement,
  query: string,
  targetMatchIndex: number,
): HTMLElement | null {
  const needle = query.trim().toLowerCase();
  if (!needle) return null;

  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const textNodes: Text[] = [];
  let node = walker.nextNode();
  while (node) {
    if (node.nodeValue && node.nodeValue.trim().length > 0) {
      textNodes.push(node as Text);
    }
    node = walker.nextNode();
  }

  let matchCounter = 0;
  let activeMark: HTMLElement | null = null;

  for (const textNode of textNodes) {
    const raw = textNode.nodeValue ?? "";
    const lower = raw.toLowerCase();
    let startIdx = 0;
    let found = lower.indexOf(needle, startIdx);
    if (found < 0) continue;

    const frag = document.createDocumentFragment();
    while (found >= 0) {
      if (found > startIdx) {
        frag.appendChild(document.createTextNode(raw.slice(startIdx, found)));
      }
      const mark = document.createElement("mark");
      mark.className = "epub-search-hit";
      mark.textContent = raw.slice(found, found + needle.length);
      if (matchCounter === targetMatchIndex) {
        mark.classList.add("is-active");
        activeMark = mark;
      }
      matchCounter += 1;
      frag.appendChild(mark);
      startIdx = found + needle.length;
      found = lower.indexOf(needle, startIdx);
    }
    if (startIdx < raw.length) {
      frag.appendChild(document.createTextNode(raw.slice(startIdx)));
    }
    textNode.parentNode?.replaceChild(frag, textNode);
  }

  return activeMark;
}

function TocIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden>
      <path
        d="M2.5 4h11M2.5 8h8M2.5 12h11"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
    </svg>
  );
}

function SearchIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <circle cx="7" cy="7" r="4.5" stroke="currentColor" strokeWidth="1.4" />
      <path
        d="M10.5 10.5L13.8 13.8"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
    </svg>
  );
}

function CloseIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden>
      <path
        d="M4 4l8 8M12 4l-8 8"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
    </svg>
  );
}

function ChevronLeftIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <path
        d="M10 3.5L5.5 8 10 12.5"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ChevronRightIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <path
        d="M6 3.5L10.5 8 6 12.5"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

interface TocListProps {
  items: EpubTocItem[];
  depth: number;
  activeSpine: number;
  onSelect: (item: EpubTocItem) => void;
}

function TocList({ items, depth, activeSpine, onSelect }: TocListProps) {
  return (
    <ul className="epub-toc-list">
      {items.map((item) => {
        const isActive = item.spineIndex >= 0 && item.spineIndex === activeSpine;
        return (
          <li key={item.id} className="epub-toc-item">
            <button
              type="button"
              className={`epub-toc-btn${isActive ? " is-active" : ""}`}
              style={{ paddingLeft: `${12 + depth * 14}px` }}
              disabled={item.spineIndex < 0}
              title={item.label}
              onClick={() => onSelect(item)}
            >
              <span className="epub-toc-label">{item.label}</span>
            </button>
            {item.children.length > 0 && (
              <TocList
                items={item.children}
                depth={depth + 1}
                activeSpine={activeSpine}
                onSelect={onSelect}
              />
            )}
          </li>
        );
      })}
    </ul>
  );
}

function renderHighlightedExcerpt(excerpt: string, query: string) {
  const needle = query.trim();
  if (!needle) return excerpt;
  const lower = excerpt.toLowerCase();
  const target = needle.toLowerCase();
  const idx = lower.indexOf(target);
  if (idx < 0) return excerpt;
  return (
    <>
      {excerpt.slice(0, idx)}
      <mark className="epub-search-excerpt-mark">
        {excerpt.slice(idx, idx + needle.length)}
      </mark>
      {excerpt.slice(idx + needle.length)}
    </>
  );
}

/** Inline EPUB book reader with TOC drawer, typography settings, search, and progress persistence. */
export function EpubReader({ path }: EpubReaderProps) {
  const { t } = useTranslation();
  const [book, setBook] = useState<EpubBook | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [spineIndex, setSpineIndex] = useState(0);
  const [chapter, setChapter] = useState<EpubRenderedChapter | null>(null);
  const [scrollRatio, setScrollRatio] = useState(0);

  const [tocOpen, setTocOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);

  const [searchQuery, setSearchQuery] = useState("");
  const [searchResults, setSearchResults] = useState<EpubSearchMatch[]>([]);
  const [activeHighlight, setActiveHighlight] = useState<{
    query: string;
    spineIndex: number;
    matchIndex: number;
  } | null>(null);

  const [prefs, setPrefs] = useState<EpubReaderPrefs>(() => loadPrefs());

  const rootRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const shadowHostRef = useRef<HTMLDivElement | null>(null);
  const shadowRootRef = useRef<ShadowRoot | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const pendingFragmentRef = useRef<string | null>(null);
  const pendingScrollRatioRef = useRef<number | null>(null);
  const saveTimerRef = useRef<number | null>(null);

  const fileName = useMemo(() => readerFileName(path), [path]);

  // Persist typography preferences
  useEffect(() => {
    savePrefs(prefs);
  }, [prefs]);

  // Load and parse EPUB file from local disk via asset protocol
  useEffect(() => {
    const url = srcOf(path);
    if (!url) {
      setLoading(false);
      setError(t("reader.epubLoadFailed"));
      return;
    }

    let cancelled = false;
    let openedBook: EpubBook | null = null;
    const controller = new AbortController();

    setLoading(true);
    setError(null);
    setBook(null);
    setChapter(null);
    setSearchQuery("");
    setSearchResults([]);
    setActiveHighlight(null);

    fetch(url, { signal: controller.signal })
      .then((res) => {
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return res.arrayBuffer();
      })
      .then((buf) => EpubBook.open(buf))
      .then((parsed) => {
        if (cancelled) {
          parsed.dispose();
          return;
        }
        openedBook = parsed;
        const saved = loadProgress(path);
        const initialIndex =
          saved && saved.spineIndex >= 0 && saved.spineIndex < parsed.spine.length
            ? saved.spineIndex
            : 0;
        pendingScrollRatioRef.current = saved ? saved.scrollRatio : 0;
        setBook(parsed);
        setSpineIndex(initialIndex);
        setLoading(false);
      })
      .catch((err) => {
        if (cancelled || controller.signal.aborted) return;
        setError(err instanceof Error ? err.message : String(err));
        setLoading(false);
      });

    return () => {
      cancelled = true;
      controller.abort();
      if (openedBook) openedBook.dispose();
    };
  }, [path, t]);

  // Render active chapter when book or spineIndex changes
  useEffect(() => {
    if (!book) {
      setChapter(null);
      return;
    }
    const rendered = book.renderChapter(spineIndex);
    setChapter(rendered);
  }, [book, spineIndex]);

  const navigateTo = useCallback(
    (
      nextIndex: number,
      opts?: { fragment?: string | null; scrollRatio?: number; highlight?: { query: string; matchIndex: number } | null },
    ) => {
      if (!book) return;
      const clamped = Math.max(0, Math.min(book.spine.length - 1, nextIndex));
      pendingFragmentRef.current = opts?.fragment ?? null;
      pendingScrollRatioRef.current = opts?.scrollRatio ?? 0;
      if (opts?.highlight) {
        setActiveHighlight({
          query: opts.highlight.query,
          spineIndex: clamped,
          matchIndex: opts.highlight.matchIndex,
        });
      } else if (opts?.highlight === null) {
        setActiveHighlight(null);
      }
      if (clamped === spineIndex) {
        // Same chapter: trigger fragment/scroll immediately
        const stage = stageRef.current;
        const shadow = shadowRootRef.current;
        if (opts?.fragment && shadow) {
          const target = shadow.getElementById(opts.fragment);
          if (target) {
            target.scrollIntoView({ behavior: "smooth", block: "start" });
            return;
          }
        }
        if (stage && opts?.scrollRatio !== undefined) {
          const maxScroll = Math.max(0, stage.scrollHeight - stage.clientHeight);
          stage.scrollTop = maxScroll * opts.scrollRatio;
        }
      } else {
        setSpineIndex(clamped);
      }
    },
    [book, spineIndex],
  );

  // Mount chapter HTML + CSS into Shadow DOM for full style isolation
  useEffect(() => {
    const host = shadowHostRef.current;
    if (!host || !chapter) return;

    let shadow = shadowRootRef.current;
    if (!shadow) {
      shadow = host.shadowRoot ?? host.attachShadow({ mode: "open" });
      shadowRootRef.current = shadow;
    }

    const baseCss = buildShadowBaseCss(prefs);
    shadow.innerHTML = "";

    const bookStyleEl = document.createElement("style");
    bookStyleEl.textContent = chapter.css;
    shadow.appendChild(bookStyleEl);

    const baseStyleEl = document.createElement("style");
    baseStyleEl.textContent = baseCss;
    shadow.appendChild(baseStyleEl);

    const wrapper = document.createElement("article");
    wrapper.className = "epub-chapter-root";
    wrapper.innerHTML = chapter.html;
    shadow.appendChild(wrapper);

    // Apply search highlight if targeting this chapter
    let activeMark: HTMLElement | null = null;
    if (activeHighlight && activeHighlight.spineIndex === chapter.index) {
      activeMark = highlightQueryInRoot(
        wrapper,
        activeHighlight.query,
        activeHighlight.matchIndex,
      );
    }

    // Intercept internal & external links inside Shadow DOM
    const onShadowClick = (e: Event) => {
      const target = e.target as HTMLElement | null;
      const anchor = target?.closest?.("a[href]") as HTMLAnchorElement | null;
      if (!anchor) return;

      if (anchor.dataset.epubExternal === "1") {
        e.preventDefault();
        const href = anchor.getAttribute("href");
        if (href) void api.openUrl(href).catch(() => {});
        return;
      }
      if (anchor.dataset.epubSpine !== undefined) {
        e.preventDefault();
        const nextSpine = Number.parseInt(anchor.dataset.epubSpine, 10);
        if (Number.isFinite(nextSpine)) {
          navigateTo(nextSpine, {
            fragment: anchor.dataset.epubFragment ?? null,
            scrollRatio: 0,
            highlight: null,
          });
        }
      }
    };
    shadow.addEventListener("click", onShadowClick);

    // Restore scroll position / anchor / search hit
    const stage = stageRef.current;
    const raf = window.requestAnimationFrame(() => {
      if (activeMark) {
        activeMark.scrollIntoView({ behavior: "smooth", block: "center" });
      } else if (pendingFragmentRef.current && shadow) {
        const fragId = pendingFragmentRef.current;
        pendingFragmentRef.current = null;
        const targetEl =
          shadow.getElementById(fragId) ??
          wrapper.querySelector<HTMLElement>(`[name="${CSS.escape(fragId)}"]`);
        if (targetEl) {
          targetEl.scrollIntoView({ behavior: "auto", block: "start" });
        } else if (stage) {
          stage.scrollTop = 0;
        }
      } else if (stage) {
        const ratio = pendingScrollRatioRef.current ?? 0;
        pendingScrollRatioRef.current = null;
        const maxScroll = Math.max(0, stage.scrollHeight - stage.clientHeight);
        stage.scrollTop = maxScroll * ratio;
        setScrollRatio(ratio);
      }
    });

    return () => {
      window.cancelAnimationFrame(raf);
      shadow?.removeEventListener("click", onShadowClick);
    };
  }, [chapter, prefs, activeHighlight, navigateTo]);

  // Track scroll progress & persist debounced
  const onStageScroll = useCallback(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const maxScroll = Math.max(0, stage.scrollHeight - stage.clientHeight);
    const ratio = maxScroll > 0 ? stage.scrollTop / maxScroll : 0;
    setScrollRatio(ratio);

    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
    }
    saveTimerRef.current = window.setTimeout(() => {
      saveProgress(path, spineIndex, ratio);
    }, 350);
  }, [path, spineIndex]);

  useEffect(() => {
    return () => {
      if (saveTimerRef.current !== null) {
        window.clearTimeout(saveTimerRef.current);
      }
    };
  }, []);

  // Save progress immediately when switching chapter
  useEffect(() => {
    if (!book) return;
    saveProgress(path, spineIndex, 0);
  }, [book, path, spineIndex]);

  // Debounced book search
  useEffect(() => {
    if (!book || !searchOpen) return;
    const q = searchQuery.trim();
    if (!q) {
      setSearchResults([]);
      return;
    }
    const timer = window.setTimeout(() => {
      setSearchResults(book.search(q));
    }, 200);
    return () => window.clearTimeout(timer);
  }, [book, searchOpen, searchQuery]);

  // Focus search input when opening search drawer
  useEffect(() => {
    if (searchOpen) {
      window.requestAnimationFrame(() => {
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      });
    }
  }, [searchOpen]);

  // Keyboard shortcuts: ArrowLeft / ArrowRight for chapters, Ctrl+F for search, Esc to close popovers
  const onRootKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      const target = e.target as HTMLElement | null;
      const inInput =
        target?.tagName === "INPUT" ||
        target?.tagName === "TEXTAREA" ||
        target?.isContentEditable;

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        e.stopPropagation();
        setTocOpen(false);
        setSettingsOpen(false);
        setSearchOpen(true);
        return;
      }

      if (e.key === "Escape") {
        if (settingsOpen) setSettingsOpen(false);
        else if (searchOpen) setSearchOpen(false);
        else if (tocOpen) setTocOpen(false);
        return;
      }

      if (inInput || !book) return;
      if (e.key === "ArrowLeft" && spineIndex > 0) {
        e.preventDefault();
        navigateTo(spineIndex - 1, { scrollRatio: 0, highlight: null });
      } else if (e.key === "ArrowRight" && spineIndex < book.spine.length - 1) {
        e.preventDefault();
        navigateTo(spineIndex + 1, { scrollRatio: 0, highlight: null });
      }
    },
    [book, spineIndex, navigateTo, settingsOpen, searchOpen, tocOpen],
  );

  const bookTitle = book?.metadata.title || fileName.replace(/\.epub$/i, "");
  const chapterTitle = book ? book.getChapterTitle(spineIndex) : "";
  const totalChapters = book?.spine.length ?? 0;
  const overallPercent =
    totalChapters > 0
      ? Math.min(100, Math.round(((spineIndex + scrollRatio) / totalChapters) * 100))
      : 0;

  if (loading) {
    return (
      <div className="reader-epub is-empty">
        <p className="reader-epub-status">{t("reader.epubLoading")}</p>
      </div>
    );
  }

  if (error || !book) {
    return (
      <div className="reader-epub is-empty">
        <p className="reader-epub-status">{t("reader.epubLoadFailed")}</p>
        <p className="reader-media-filename" title={path}>
          {fileName}
        </p>
        {error && <p className="reader-epub-error-detail">{error}</p>}
      </div>
    );
  }

  return (
    <div
      ref={rootRef}
      className="reader-epub"
      tabIndex={-1}
      onKeyDown={onRootKeyDown}
    >
      {/* Top reader control bar */}
      <div className="epub-bar">
        <div className="epub-bar-left">
          <button
            type="button"
            className={`epub-bar-btn${tocOpen ? " is-active" : ""}`}
            title={t("reader.epubToc")}
            aria-pressed={tocOpen}
            onClick={() => {
              setTocOpen((v) => !v);
              setSearchOpen(false);
              setSettingsOpen(false);
            }}
          >
            <TocIcon />
            <span className="epub-bar-btn-label">{t("reader.epubToc")}</span>
          </button>
          <div className="epub-bar-heading" title={`${bookTitle} — ${chapterTitle}`}>
            <span className="epub-bar-book">{bookTitle}</span>
            {chapterTitle && chapterTitle !== bookTitle && (
              <span className="epub-bar-chapter">· {chapterTitle}</span>
            )}
          </div>
        </div>

        <div className="epub-bar-right">
          <span className="epub-progress-badge" title={t("reader.epubProgress")}>
            {overallPercent}%
          </span>
          <button
            type="button"
            className={`epub-bar-btn${searchOpen ? " is-active" : ""}`}
            title={t("reader.epubSearch")}
            aria-pressed={searchOpen}
            onClick={() => {
              setSearchOpen((v) => !v);
              setTocOpen(false);
              setSettingsOpen(false);
            }}
          >
            <SearchIcon />
          </button>
          <div className="epub-settings-anchor">
            <button
              type="button"
              className={`epub-bar-btn epub-bar-btn--aa${settingsOpen ? " is-active" : ""}`}
              title={t("reader.epubTypography")}
              aria-pressed={settingsOpen}
              onClick={() => setSettingsOpen((v) => !v)}
            >
              Aa
            </button>
            {settingsOpen && (
              <div className="epub-settings-popover" role="dialog" aria-label={t("reader.epubTypography")}>
                <div className="epub-setting-row">
                  <span className="epub-setting-label">{t("reader.epubFontSize")}</span>
                  <div className="epub-setting-stepper">
                    <button
                      type="button"
                      className="epub-step-btn"
                      disabled={prefs.fontSize <= 13}
                      onClick={() =>
                        setPrefs((p) => ({ ...p, fontSize: Math.max(13, p.fontSize - 1) }))
                      }
                    >
                      A-
                    </button>
                    <span className="epub-step-val">{prefs.fontSize}px</span>
                    <button
                      type="button"
                      className="epub-step-btn"
                      disabled={prefs.fontSize >= 28}
                      onClick={() =>
                        setPrefs((p) => ({ ...p, fontSize: Math.min(28, p.fontSize + 1) }))
                      }
                    >
                      A+
                    </button>
                  </div>
                </div>

                <div className="epub-setting-row">
                  <span className="epub-setting-label">{t("reader.epubFontFamily")}</span>
                  <div className="epub-setting-pills">
                    {(
                      [
                        ["inherit", t("reader.epubFontDefault")],
                        ["serif", t("reader.epubFontSerif")],
                        ["sans", t("reader.epubFontSans")],
                        ["kai", t("reader.epubFontKai")],
                      ] as const
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        className={`epub-pill-btn${prefs.fontFamily === id ? " is-active" : ""}`}
                        onClick={() => setPrefs((p) => ({ ...p, fontFamily: id }))}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="epub-setting-row">
                  <span className="epub-setting-label">{t("reader.epubLineHeight")}</span>
                  <div className="epub-setting-pills">
                    {LINE_HEIGHT_OPTIONS.map((lh) => (
                      <button
                        key={lh}
                        type="button"
                        className={`epub-pill-btn${Math.abs(prefs.lineHeight - lh) < 0.01 ? " is-active" : ""}`}
                        onClick={() => setPrefs((p) => ({ ...p, lineHeight: lh }))}
                      >
                        {lh}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="epub-setting-row">
                  <span className="epub-setting-label">{t("reader.epubPageWidth")}</span>
                  <div className="epub-setting-pills">
                    {MAX_WIDTH_OPTIONS.map((w) => (
                      <button
                        key={w}
                        type="button"
                        className={`epub-pill-btn${prefs.maxWidth === w ? " is-active" : ""}`}
                        onClick={() => setPrefs((p) => ({ ...p, maxWidth: w }))}
                      >
                        {w}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="epub-setting-footer">
                  <button
                    type="button"
                    className="epub-reset-btn"
                    onClick={() => setPrefs(DEFAULT_PREFS)}
                  >
                    {t("reader.epubResetStyle")}
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Main body: optional drawer + reading stage */}
      <div className="epub-body">
        {tocOpen && (
          <aside className="epub-drawer" aria-label={t("reader.epubToc")}>
            <div className="epub-drawer-head">
              <span className="epub-drawer-title">{t("reader.epubToc")}</span>
              <button
                type="button"
                className="epub-bar-btn"
                title={t("common.close")}
                onClick={() => setTocOpen(false)}
              >
                <CloseIcon />
              </button>
            </div>
            <div className="epub-book-card">
              {book.coverUrl && (
                <img
                  className="epub-book-cover"
                  src={book.coverUrl}
                  alt={bookTitle}
                  draggable={false}
                />
              )}
              <div className="epub-book-meta">
                <div className="epub-book-title" title={bookTitle}>
                  {bookTitle}
                </div>
                {book.metadata.author && (
                  <div className="epub-book-author" title={book.metadata.author}>
                    {book.metadata.author}
                  </div>
                )}
                <div className="epub-book-count">
                  {t("reader.epubChapterCount", { count: totalChapters })}
                </div>
              </div>
            </div>
            <div className="epub-drawer-scroll">
              <TocList
                items={book.toc}
                depth={0}
                activeSpine={spineIndex}
                onSelect={(item) => {
                  if (item.spineIndex >= 0) {
                    navigateTo(item.spineIndex, {
                      fragment: item.fragment,
                      scrollRatio: 0,
                      highlight: null,
                    });
                  }
                }}
              />
            </div>
          </aside>
        )}

        {searchOpen && (
          <aside className="epub-drawer epub-drawer--search" aria-label={t("reader.epubSearch")}>
            <div className="epub-drawer-head">
              <span className="epub-drawer-title">{t("reader.epubSearch")}</span>
              <button
                type="button"
                className="epub-bar-btn"
                title={t("common.close")}
                onClick={() => {
                  setSearchOpen(false);
                  setActiveHighlight(null);
                }}
              >
                <CloseIcon />
              </button>
            </div>
            <div className="epub-search-input-wrap">
              <input
                ref={searchInputRef}
                type="search"
                className="epub-search-input"
                placeholder={t("reader.epubSearchPlaceholder")}
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
              />
              {searchQuery.trim() && (
                <div className="epub-search-count">
                  {t("reader.epubSearchMatches", { count: searchResults.length })}
                </div>
              )}
            </div>
            <div className="epub-drawer-scroll">
              {searchQuery.trim() && searchResults.length === 0 ? (
                <p className="epub-search-empty">{t("reader.epubSearchNoResults")}</p>
              ) : (
                <ul className="epub-search-list">
                  {searchResults.map((match, idx) => (
                    <li key={`${match.spineIndex}-${match.matchIndexInChapter}-${idx}`}>
                      <button
                        type="button"
                        className="epub-search-item"
                        onClick={() =>
                          navigateTo(match.spineIndex, {
                            scrollRatio: 0,
                            highlight: {
                              query: searchQuery.trim(),
                              matchIndex: match.matchIndexInChapter,
                            },
                          })
                        }
                      >
                        <span className="epub-search-item-chapter">{match.chapterTitle}</span>
                        <span className="epub-search-item-excerpt">
                          {renderHighlightedExcerpt(match.excerpt, searchQuery)}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </aside>
        )}

        <div
          ref={stageRef}
          className="epub-stage"
          onScroll={onStageScroll}
          onClick={() => {
            if (settingsOpen) setSettingsOpen(false);
          }}
        >
          <div
            className="epub-page"
            style={{ maxWidth: `${prefs.maxWidth}px` }}
          >
            <div ref={shadowHostRef} className="epub-shadow-host" />
            {/* End-of-chapter quick nav */}
            <div className="epub-page-nav">
              <button
                type="button"
                className="epub-nav-btn"
                disabled={spineIndex <= 0}
                onClick={() => navigateTo(spineIndex - 1, { scrollRatio: 0, highlight: null })}
              >
                <ChevronLeftIcon />
                <span>{t("reader.epubPrevChapter")}</span>
              </button>
              <button
                type="button"
                className="epub-nav-btn"
                disabled={spineIndex >= totalChapters - 1}
                onClick={() => navigateTo(spineIndex + 1, { scrollRatio: 0, highlight: null })}
              >
                <span>{t("reader.epubNextChapter")}</span>
                <ChevronRightIcon />
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* Bottom footer bar */}
      <div className="epub-footer">
        <button
          type="button"
          className="epub-footer-btn"
          disabled={spineIndex <= 0}
          title={t("reader.epubPrevChapter")}
          onClick={() => navigateTo(spineIndex - 1, { scrollRatio: 0, highlight: null })}
        >
          <ChevronLeftIcon />
          <span>{t("reader.epubPrevChapter")}</span>
        </button>

        <div className="epub-footer-center">
          <input
            type="range"
            className="epub-footer-slider"
            min={0}
            max={Math.max(0, totalChapters - 1)}
            value={spineIndex}
            disabled={totalChapters <= 1}
            aria-label={t("reader.epubChapterProgress", {
              current: spineIndex + 1,
              total: totalChapters,
            })}
            onChange={(e) =>
              navigateTo(Number.parseInt(e.target.value, 10), {
                scrollRatio: 0,
                highlight: null,
              })
            }
          />
          <span className="epub-footer-pos">
            {t("reader.epubChapterProgress", {
              current: spineIndex + 1,
              total: totalChapters,
            })}
          </span>
        </div>

        <button
          type="button"
          className="epub-footer-btn"
          disabled={spineIndex >= totalChapters - 1}
          title={t("reader.epubNextChapter")}
          onClick={() => navigateTo(spineIndex + 1, { scrollRatio: 0, highlight: null })}
        >
          <span>{t("reader.epubNextChapter")}</span>
          <ChevronRightIcon />
        </button>
      </div>
    </div>
  );
}
