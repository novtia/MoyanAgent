import { create } from "zustand";
import { api } from "../api/tauri";
import { DEFAULT_TEXT_ENCODING } from "../types";
import type { PendingDiffRow } from "../types";

/**
 * Renderable document kind.
 * - markdown / text → CodeMirror (and markdown preview)
 * - image / video / audio → inline media viewer (no decoded text)
 * - epub → inline EPUB book reader (loaded via asset protocol)
 */
export type ReaderFileType = "markdown" | "text" | "image" | "video" | "audio" | "epub";

export type ReaderMediaFileType = Extract<ReaderFileType, "image" | "video" | "audio">;

const IMAGE_EXTS = new Set([
  ".png",
  ".jpg",
  ".jpeg",
  ".webp",
  ".gif",
  ".bmp",
  ".svg",
]);
const VIDEO_EXTS = new Set([".mp4", ".mov", ".webm", ".mkv"]);
const AUDIO_EXTS = new Set([".mp3", ".wav", ".ogg", ".m4a", ".aac", ".flac"]);

/** True when the tab should render an inline media viewer (not a text editor). */
export function isMediaFileType(
  fileType: ReaderFileType | null | undefined,
): fileType is ReaderMediaFileType {
  return fileType === "image" || fileType === "video" || fileType === "audio";
}

/** True when the tab should render the inline EPUB book reader. */
export function isEpubFileType(
  fileType: ReaderFileType | null | undefined,
): fileType is "epub" {
  return fileType === "epub";
}

/** True when the tab is a binary/non-text viewer (media or EPUB) without CodeMirror editing. */
export function isNonTextFileType(
  fileType: ReaderFileType | null | undefined,
): boolean {
  return isMediaFileType(fileType) || isEpubFileType(fileType);
}

/** Payload used when opening a document in the reader. */
export interface ReaderDoc {
  path: string;
  text: string;
  fileType: ReaderFileType;
  encoding?: string;
  hadBom?: boolean;
  chars?: number;
  lines?: number;
  bytes?: number;
  truncated?: boolean;
}

export interface ReaderPendingDiff {
  id: string;
  /** Snippet removed (for inline diff display). */
  before: string;
  /** Snippet added (for inline diff display). */
  after: string;
  paragraphNumber?: number;
  /** Full file content before this Edit (for reject / restore). */
  textBefore: string;
  /** Full file content after this Edit. */
  textAfter: string;
  /** Bound frozen chunk ID when created from local chunk rewrite. */
  chunkId?: string;
  /** Bound rewrite item ID when created from right-pane rewrite. */
  rewriteItemId?: string;
}

/** One open file tab in the reader workspace. */
export interface ReaderFileTab {
  id: string;
  path: string;
  text: string;
  fileType: ReaderFileType;
  encoding: string;
  hadBom: boolean;
  chars?: number;
  lines?: number;
  bytes?: number;
  truncated?: boolean;
  /** One entry per agent Edit call, in chronological order. */
  pendingDiffs: ReaderPendingDiff[];
  dirty?: boolean;
  saveError?: boolean;
}

/** Path rewrite emitted when project files are renamed/moved (for UI chrome sync). */
export type ReaderPathOp =
  | { type: "remap"; from: string; to: string }
  | { type: "close"; paths: string[] };

/**
 * Per-session cache of loaded documents. It owns file *content* (text,
 * encoding, pending diffs, dirty flags) — never which tab is on screen: the
 * right-panel store is the single source of truth for tabs and activation.
 */
interface ReaderStore {
  sessionId: string | null;
  tabs: ReaderFileTab[];
  /** Bumps whenever open file paths are remapped or closed due to FS ops. */
  pathSeq: number;
  lastPathOps: ReaderPathOp[];
  bindSession: (sessionId: string | null) => void;
  /** Insert or refresh the cached document for `doc.path`. */
  openDoc: (doc: ReaderDoc) => void;
  updateTabText: (path: string, text: string, opts?: { dirty?: boolean }) => void;
  setTabDirty: (path: string, dirty: boolean, saveError?: boolean) => void;
  appendPendingDiff: (
    path: string,
    diff: Omit<ReaderPendingDiff, "id"> & { id?: string },
  ) => void;
  /** Replace pending diffs for a path from the backend authority. */
  hydratePendingDiffs: (path: string, diffs: ReaderPendingDiff[]) => void;
  confirmDiffBlock: (
    path: string,
    blockId: string,
    accept: boolean,
  ) => { block: ReaderPendingDiff; revertText: string | null } | null;
  confirmAllDiffs: (path: string) => void;
  rejectAllDiffs: (path: string) => { revertText: string } | null;
  /** Remove specific pending diff blocks and replace tab text without disturbing other diffs. */
  removePendingDiffsAndSetText: (
    path: string,
    removeIds: string[],
    nextText: string,
  ) => void;
  getTabByPath: (path: string) => ReaderFileTab | undefined;
  /** Rename/move a file or folder: update open tabs whose path equals or is under `from`. */
  remapPath: (from: string, to: string) => void;
  /** Batch rename/move (single pathSeq bump so UI consumers see every op). */
  remapPaths: (pairs: { from: string; to: string }[]) => void;
  /** Close open tabs for deleted files/folders (exact path or nested under). */
  closeByPaths: (paths: string[]) => void;
}

const STORAGE_PREFIX = "atelier:reader-file-tabs:";

function newTabId() {
  return `ftab-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
}

function newDiffId() {
  return `diff-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
}

/** Split prose into paragraphs (one line each, matches backend). */
export function splitParagraphs(text: string): string[] {
  if (text === "") return [""];
  return text.split("\n");
}

/**
 * Reconstruct the pre-edit file text from the authoritative post-edit disk
 * text and the applied string replacement, so the reader diff's reject/restore
 * stays exact without replaying against a possibly-stale in-memory tab.
 *
 * `matchStart` is the code-point offset of the first match in the file (as
 * reported by the backend). For a single replacement we splice `oldString`
 * back in at that offset; for `replaceAll` we swap every `newString`
 * occurrence back to `oldString`.
 */
export function revertStringEdit(
  diskTextAfter: string,
  oldString: string,
  newString: string,
  matchStart: number,
  replaceAll: boolean,
): string {
  if (replaceAll) {
    if (newString === "") return diskTextAfter;
    return diskTextAfter.split(newString).join(oldString);
  }
  const after = Array.from(diskTextAfter);
  const newLen = Array.from(newString).length;
  if (matchStart < 0 || matchStart > after.length) return diskTextAfter;
  const head = after.slice(0, matchStart).join("");
  const tail = after.slice(matchStart + newLen).join("");
  return head + oldString + tail;
}

/** 1-based paragraph index, matches Edit `paragraph_number`. */
export function paragraphAt(text: string, oneBased: number): string {
  const paras = splitParagraphs(text);
  const idx = oneBased - 1;
  if (idx < 0 || idx >= paras.length) return "";
  return paras[idx] ?? "";
}

/** Format 1-based paragraph index like Read tool output (`[P001]`). */
export function formatParagraphLabel(oneBased: number): string {
  return `[P${String(oneBased).padStart(3, "0")}]`;
}

/** Compact paragraph index for reader gutter (1, 2, 3…). */
export function formatParagraphNumber(oneBased: number): string {
  return String(oneBased);
}

/**
 * For each line, its 1-based paragraph index (one line = one paragraph).
 */
export function buildLineParagraphLabels(text: string): (number | null)[] {
  return text.split("\n").map((_, i) => i + 1);
}

/** Strip Windows `\\?\` extended path prefix and normalize for comparison. */
export function normalizeReaderPath(path: string): string {
  let p = path.trim();
  if (p.startsWith("\\\\?\\")) {
    p = p.slice(4);
  }
  return p.replace(/\\/g, "/").toLowerCase();
}

/** Store/display path without the extended prefix. */
export function sanitizeReaderPath(path: string): string {
  let p = path.trim();
  if (p.startsWith("\\\\?\\")) {
    p = p.slice(4);
  }
  return p;
}

export function resolveToolFilePath(input: unknown, output: unknown): string {
  const inp = input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  const o = output && typeof output === "object" ? (output as Record<string, unknown>) : {};
  // Prefer the backend-resolved absolute path so reader tabs / diffs stay keyed
  // consistently even when the model passes a project-relative breadcrumb in input.
  const raw =
    (typeof o.path === "string" && o.path.trim()) ||
    (typeof inp.path === "string" && inp.path.trim()) ||
    "";
  return raw ? sanitizeReaderPath(raw) : "";
}

function fileExt(path: string): string {
  const base = path.replace(/[/\\]+$/, "").split(/[/\\]/).pop() ?? "";
  const dot = base.lastIndexOf(".");
  if (dot <= 0) return "";
  return base.slice(dot).toLowerCase();
}

/** Infer the renderable file type from a path's extension. */
export function inferFileType(path: string): ReaderFileType {
  const lower = path.toLowerCase();
  if (lower.endsWith(".md") || lower.endsWith(".markdown") || lower.endsWith(".mdx")) {
    return "markdown";
  }
  const ext = fileExt(path);
  if (ext === ".epub") return "epub";
  if (IMAGE_EXTS.has(ext)) return "image";
  if (VIDEO_EXTS.has(ext)) return "video";
  if (AUDIO_EXTS.has(ext)) return "audio";
  return "text";
}

/** Last path segment, tolerant of both `/` and `\` separators. */
export function readerFileName(path: string): string {
  const parts = path.split(/[/\\]/).filter(Boolean);
  return parts[parts.length - 1] || path;
}

/** Parent path segments (folder trail), excluding the file name. */
export function readerFolderLabel(path: string): string {
  const parts = sanitizeReaderPath(path).split(/[/\\]/).filter(Boolean);
  if (parts.length <= 1) return "";
  return parts.slice(0, -1).join("/");
}

function readToolPath(input: unknown, output: unknown): string {
  const o = input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  const out = output && typeof output === "object" ? (output as Record<string, unknown>) : {};
  // `Read` takes `path` as a list; a one-item list is a single-file read.
  const inPath = Array.isArray(o.path) ? o.path[0] : o.path;
  const raw =
    (typeof out.path === "string" && out.path.trim()) ||
    (typeof inPath === "string" && inPath.trim()) ||
    "";
  return raw ? sanitizeReaderPath(raw) : "";
}

function readToolParagraph(v: unknown): number | undefined {
  if (typeof v === "number" && Number.isFinite(v) && v >= 1) return Math.trunc(v);
  if (typeof v === "string" && /^\d+$/.test(v)) {
    const n = parseInt(v, 10);
    return n >= 1 ? n : undefined;
  }
  return undefined;
}

function formatReadParagraphRange(from: number, to: number): string {
  const pad = (n: number) => String(n).padStart(3, "0");
  if (from === to) return `P${pad(from)}`;
  return `P${pad(from)}–P${pad(to)}`;
}

/** `file.md#P003` / `file.md#P003-P007` glued onto a path by the model. */
function splitReadPathSuffix(path: string): { path: string; from?: number; to?: number } {
  const match = path.match(/#P(\d+)(?:-P(\d+))?$/i);
  if (!match || match.index == null) return { path };
  const from = parseInt(match[1], 10);
  const to = match[2] ? parseInt(match[2], 10) : from;
  if (!Number.isFinite(from) || from < 1) return { path };
  return {
    path: path.slice(0, match.index),
    from,
    to: Number.isFinite(to) && to >= 1 ? to : from,
  };
}

/** Chat card title for a `Read` tool call: file name, plus a paragraph range when one was requested. */
export function formatReadToolTitle(input: unknown, output: unknown): string {
  const raw = readToolPath(input, output);
  if (!raw) return "";
  const suffix = splitReadPathSuffix(raw);
  const name = readerFileName(suffix.path);

  const inp = input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  const out = output && typeof output === "object" ? (output as Record<string, unknown>) : {};
  const from = readToolParagraph(out.paragraph_from) ?? readToolParagraph(inp.paragraph_from) ?? suffix.from;
  const to =
    readToolParagraph(out.paragraph_to) ??
    readToolParagraph(inp.paragraph_to) ??
    suffix.to ??
    from;

  if (from != null) {
    const range = formatReadParagraphRange(from, to ?? from);
    return name ? `${name} · ${range}` : range;
  }
  return name;
}

export type ReadBatchItem = {
  title: string;
  text: string;
  error?: string;
};

/**
 * Per-item view of a multi-file `Read` call (`input.path[]` → `output.results[]`).
 * Returns `null` when the call read a single file.
 */
export function parseReadBatch(
  input: unknown,
  output: unknown,
): ReadBatchItem[] | null {
  const inp =
    input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  const out =
    output && typeof output === "object"
      ? (output as Record<string, unknown>)
      : {};
  const results = Array.isArray(out.results) ? out.results : null;
  if (!(out.batch === true && results)) return null;

  // Requested items in call order (`path` is a list of file refs).
  const requested: unknown[] = Array.isArray(inp.path)
    ? inp.path.map((p) => ({ path: p }))
    : [];

  const count = Math.max(requested.length, results.length);
  const items: ReadBatchItem[] = [];
  for (let i = 0; i < count; i++) {
    const res = results[i];
    const resObj =
      res && typeof res === "object" ? (res as Record<string, unknown>) : null;
    const title =
      formatReadToolTitle(requested[i], resObj) ||
      (typeof resObj?.path === "string" ? readerFileName(resObj.path) : "");
    items.push({
      title,
      text: typeof resObj?.text === "string" ? resObj.text : "",
      error: typeof resObj?.error === "string" ? resObj.error : undefined,
    });
  }
  return items;
}

/**
 * Unified document word count used throughout the frontend.
 *
 * For Chinese-writing workflows, each non-whitespace Unicode character counts
 * as one word. Display stats are always derived from the normalized text in
 * the frontend, not from tool-result numeric fields (models may mis-sum them).
 */
const UNICODE_WHITESPACE = /^\p{White_Space}$/u;

export function countWords(text: string): number {
  let n = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    // Fast ASCII / common CJK whitespace check before falling back to regex
    if (code === 32 || code === 10 || code === 13 || code === 9 || code === 12288) continue;
    if (code < 0x80) {
      n += 1;
      continue;
    }
    const ch = text[i];
    if (!UNICODE_WHITESPACE.test(ch)) n += 1;
  }
  return n;
}

/** Strip `[P001]` paragraph labels from Read tool output. */
export function stripParagraphLabels(text: string): string {
  const lines = text.split("\n");
  const out: string[] = [];
  for (const line of lines) {
    const m = line.match(/^\[P\d{3,}\]\s?(.*)$/);
    out.push(m ? m[1] : line);
  }
  return out.join("\n");
}

function docToTab(doc: ReaderDoc): ReaderFileTab {
  const nonText = isNonTextFileType(doc.fileType);
  const text = nonText ? "" : stripParagraphLabels(doc.text);
  return {
    id: newTabId(),
    path: sanitizeReaderPath(doc.path),
    text,
    fileType: doc.fileType,
    encoding: doc.encoding ?? DEFAULT_TEXT_ENCODING,
    hadBom: doc.hadBom ?? false,
    chars: nonText ? 0 : countWords(text),
    lines: nonText ? 0 : (doc.lines ?? text.split(/\n/).length),
    bytes: doc.bytes,
    truncated: doc.truncated,
    pendingDiffs: [],
    dirty: false,
    saveError: false,
  };
}

export function clearPersistedReaderTabs(sessionId: string | null) {
  if (!sessionId || typeof window === "undefined") return;
  try {
    window.localStorage.removeItem(`${STORAGE_PREFIX}${sessionId}`);
  } catch {
    /* ignore */
  }
}

/**
 * Drop the legacy per-session document caches.
 *
 * They stored whole file bodies, so a handful of sessions could exhaust the
 * ~5 MB localStorage quota — after which *every* `setItem` throws and panel
 * tabs silently stop persisting. Document text is re-read from disk on demand
 * (see `useLazyLoadFile`), so nothing of value is lost.
 */
export function pruneReaderCaches(): number {
  if (typeof window === "undefined") return 0;
  let removed = 0;
  try {
    const keys: string[] = [];
    for (let i = 0; i < window.localStorage.length; i += 1) {
      const key = window.localStorage.key(i);
      if (key && key.startsWith(STORAGE_PREFIX)) keys.push(key);
    }
    for (const key of keys) {
      window.localStorage.removeItem(key);
      removed += 1;
    }
  } catch {
    /* ignore */
  }
  return removed;
}

pruneReaderCaches();

function findTabIndex(tabs: ReaderFileTab[], path: string): number {
  const key = normalizeReaderPath(path);
  return tabs.findIndex((t) => normalizeReaderPath(t.path) === key);
}

function pathSep(path: string): string {
  return path.includes("\\") ? "\\" : "/";
}

/**
 * If `path` equals `from` or is nested under it, return the path with that
 * prefix replaced by `to`. Otherwise null.
 */
export function rewritePathPrefix(path: string, from: string, to: string): string | null {
  if (!path || !from || !to) return null;
  const normPath = normalizeReaderPath(path);
  const normFrom = normalizeReaderPath(from);
  if (!normPath || !normFrom) return null;
  if (normPath !== normFrom && !normPath.startsWith(`${normFrom}/`)) return null;

  const pathSan = sanitizeReaderPath(path);
  const fromSan = sanitizeReaderPath(from);
  const toSan = sanitizeReaderPath(to);
  let suffix = "";
  if (
    pathSan.length >= fromSan.length &&
    normalizeReaderPath(pathSan.slice(0, fromSan.length)) === normFrom
  ) {
    suffix = pathSan.slice(fromSan.length);
  } else {
    suffix = normPath.slice(normFrom.length).replace(/\//g, pathSep(toSan));
  }
  if (!suffix) return toSan;
  const sep = pathSep(toSan);
  const base = toSan.replace(/[/\\]+$/, "");
  const rest = suffix.replace(/^[/\\]+/, "");
  return rest ? `${base}${sep}${rest}` : base;
}

function pathMatchesOrUnder(path: string, root: string): boolean {
  const p = normalizeReaderPath(path);
  const r = normalizeReaderPath(root);
  if (!p || !r) return false;
  return p === r || p.startsWith(`${r}/`);
}

/** Apply FS path ops to a list of panel/file paths (null paths pass through). */
export function applyReaderPathOpsToPath(
  path: string | null | undefined,
  ops: ReaderPathOp[],
): string | null | undefined {
  if (path == null) return path;
  let next: string | null = path;
  for (const op of ops) {
    if (next == null) return null;
    if (op.type === "close") {
      if (op.paths.some((root) => pathMatchesOrUnder(next!, root))) return null;
      continue;
    }
    const rewritten = rewritePathPrefix(next, op.from, op.to);
    if (rewritten != null) next = rewritten;
  }
  return next;
}

export const useReader = create<ReaderStore>((set, get) => ({
  sessionId: null,
  tabs: [],
  pathSeq: 0,
  lastPathOps: [],

  bindSession: (sessionId) => {
    set({
      sessionId,
      tabs: [],
      lastPathOps: [],
    });
  },

  openDoc: (doc) => {
    set((s) => {
      const idx = findTabIndex(s.tabs, doc.path);
      let tabs = s.tabs;

      if (idx >= 0) {
        const existing = s.tabs[idx];
        // Keep in-flight edits / pending diff hunks when re-opening from Read.
        if (existing.pendingDiffs.length > 0 || existing.dirty) return s;

        const nonText = isNonTextFileType(doc.fileType);
        const cleanText = nonText ? "" : stripParagraphLabels(doc.text);
        tabs = s.tabs.map((t, i) =>
          i === idx
            ? {
                ...t,
                text: cleanText,
                fileType: doc.fileType,
                encoding: doc.encoding ?? t.encoding,
                hadBom: doc.hadBom ?? t.hadBom,
                chars: nonText ? 0 : countWords(cleanText),
                lines: nonText ? 0 : (doc.lines ?? cleanText.split(/\n/).length),
                bytes: doc.bytes,
                truncated: doc.truncated,
                pendingDiffs: [],
                dirty: false,
                saveError: false,
              }
            : t,
        );
      } else {
        tabs = [...s.tabs, docToTab(doc)];
      }

      return { tabs };
    });
  },

  updateTabText: (path, text, opts) => {
    set((s) => {
      const idx = findTabIndex(s.tabs, path);
      if (idx < 0) return s;
      const prev = s.tabs[idx];
      const chars =
        prev.chars != null && prev.text.length === text.length && prev.text === text
          ? prev.chars
          : undefined;
      const tabs = s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              text,
              chars: chars ?? countWords(text),
              lines: text.split(/\n/).length,
              dirty: opts?.dirty ?? t.dirty,
              saveError: opts?.dirty ? false : t.saveError,
            }
          : t,
      );
      return { tabs };
    });
  },

  setTabDirty: (path, dirty, saveError = false) => {
    set((s) => {
      const idx = findTabIndex(s.tabs, path);
      if (idx < 0) return s;
      const tabs = s.tabs.map((t, i) =>
        i === idx ? { ...t, dirty, saveError } : t,
      );
      return { tabs };
    });
  },

  appendPendingDiff: (path, diff) => {
    const block: ReaderPendingDiff = { ...diff, id: diff.id ?? newDiffId() };
    const key = normalizeReaderPath(path);
    set((s) => {
      const idx = s.tabs.findIndex((t) => normalizeReaderPath(t.path) === key);
      if (idx < 0) return s;
      const prev = s.tabs[idx];
      let nextPendingDiffs: ReaderPendingDiff[];
      if (block.chunkId && block.id.startsWith("local-rewrite-")) {
        const existingIdx = prev.pendingDiffs.findIndex(
          (d) => d.chunkId === block.chunkId && d.id.startsWith("local-rewrite-"),
        );
        if (existingIdx >= 0) {
          const existing = prev.pendingDiffs[existingIdx];
          // Preserve the original pre-rewrite `before` text so re-applying a retried
          // chunk keeps a single clean diff against the original chunk.
          if (existing.before === block.after) {
            nextPendingDiffs = prev.pendingDiffs.filter((_, i) => i !== existingIdx);
          } else {
            nextPendingDiffs = prev.pendingDiffs.map((d, i) =>
              i === existingIdx
                ? {
                    ...block,
                    before: existing.before,
                    textBefore: existing.textBefore,
                  }
                : d,
            );
          }
        } else {
          nextPendingDiffs = [...prev.pendingDiffs, block];
        }
      } else {
        nextPendingDiffs = [...prev.pendingDiffs, block];
      }
      const nextChars = countWords(block.textAfter);
      const tabs = s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              pendingDiffs: nextPendingDiffs,
              text: block.textAfter,
              chars: nextChars,
              lines: block.textAfter.split(/\n/).length,
              dirty: false,
              saveError: false,
            }
          : t,
      );
      return { tabs };
    });
  },

  hydratePendingDiffs: (path, diffs) => {
    const key = normalizeReaderPath(path);
    set((s) => {
      const idx = s.tabs.findIndex((t) => normalizeReaderPath(t.path) === key);
      if (idx < 0) return s;
      const existing = s.tabs[idx];
      const same =
        existing.pendingDiffs.length === diffs.length &&
        existing.pendingDiffs.every((d, i) => d.id === diffs[i]?.id);
      if (same) return s;
      const last = diffs[diffs.length - 1];
      const text = last?.textAfter ?? existing.text;
      const tabs = s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              pendingDiffs: diffs,
              text,
              chars: countWords(text),
              lines: text.split(/\n/).length,
              dirty: false,
              saveError: false,
            }
          : t,
      );
      return { tabs };
    });
  },

  confirmDiffBlock: (path, blockId, accept) => {
    const s = get();
    const idx = findTabIndex(s.tabs, path);
    if (idx < 0) return null;
    const tab = s.tabs[idx];
    const blockIdx = tab.pendingDiffs.findIndex((d) => d.id === blockId);
    if (blockIdx < 0) return null;
    const block = tab.pendingDiffs[blockIdx];

    if (accept) {
      const nextDiffs = tab.pendingDiffs.filter((d) => d.id !== blockId);
      set({
        tabs: s.tabs.map((t, i) =>
          i === idx
            ? {
                ...t,
                pendingDiffs: nextDiffs,
                dirty: false,
                saveError: false,
              }
            : t,
        ),
      });
      return { block, revertText: null };
    }

    const revertText = block.textBefore;
    const nextDiffs = tab.pendingDiffs.slice(0, blockIdx);
    set({
      tabs: s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              pendingDiffs: nextDiffs,
              text: revertText,
              chars: countWords(revertText),
              lines: revertText.split(/\n/).length,
              dirty: false,
              saveError: false,
            }
          : t,
      ),
    });
    return { block, revertText };
  },

  confirmAllDiffs: (path) => {
    const s = get();
    const idx = findTabIndex(s.tabs, path);
    if (idx < 0) return;
    const tab = s.tabs[idx];
    if (tab.pendingDiffs.length === 0) return;
    set({
      tabs: s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              pendingDiffs: [],
              dirty: false,
              saveError: false,
            }
          : t,
      ),
    });
  },

  rejectAllDiffs: (path) => {
    const s = get();
    const idx = findTabIndex(s.tabs, path);
    if (idx < 0) return null;
    const tab = s.tabs[idx];
    if (tab.pendingDiffs.length === 0) return null;
    const revertText = tab.pendingDiffs[0].textBefore;
    set({
      tabs: s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              pendingDiffs: [],
              text: revertText,
              chars: countWords(revertText),
              lines: revertText.split(/\n/).length,
              dirty: false,
              saveError: false,
            }
          : t,
      ),
    });
    return { revertText };
  },

  removePendingDiffsAndSetText: (path, removeIds, nextText) => {
    const s = get();
    const idx = findTabIndex(s.tabs, path);
    if (idx < 0) return;
    const removeSet = new Set(removeIds);
    set({
      tabs: s.tabs.map((t, i) =>
        i === idx
          ? {
              ...t,
              pendingDiffs: t.pendingDiffs.filter((d) => !removeSet.has(d.id)),
              text: nextText,
              chars: countWords(nextText),
              lines: nextText.split(/\n/).length,
              dirty: false,
              saveError: false,
            }
          : t,
      ),
    });
  },

  getTabByPath: (path) => {
    const idx = findTabIndex(get().tabs, path);
    return idx >= 0 ? get().tabs[idx] : undefined;
  },

  remapPath: (from, to) => {
    get().remapPaths([{ from, to }]);
  },

  remapPaths: (pairs) => {
    const ops = pairs
      .filter(
        (p) =>
          !!p.from &&
          !!p.to &&
          normalizeReaderPath(p.from) !== normalizeReaderPath(p.to),
      )
      .map((p) => ({ type: "remap" as const, from: p.from, to: p.to }));
    if (ops.length === 0) return;
    set((s) => {
      let tabs = s.tabs;
      for (const op of ops) {
        const seen = new Set<string>();
        const next: ReaderFileTab[] = [];
        for (const tab of tabs) {
          const rewritten = rewritePathPrefix(tab.path, op.from, op.to);
          if (rewritten == null) {
            next.push(tab);
            seen.add(normalizeReaderPath(tab.path));
            continue;
          }
          const key = normalizeReaderPath(rewritten);
          // Destination already cached: drop the old-path entry.
          if (seen.has(key)) continue;
          seen.add(key);
          next.push({
            ...tab,
            path: rewritten,
            fileType: inferFileType(rewritten),
          });
        }
        tabs = next;
      }
      // pathSeq is published even when no document was cached: panel tabs
      // whose content has not been loaded yet still have to follow the rename.
      return {
        tabs,
        pathSeq: s.pathSeq + 1,
        lastPathOps: ops,
      };
    });
  },

  closeByPaths: (paths) => {
    const roots = paths.map((p) => p.trim()).filter(Boolean);
    if (roots.length === 0) return;
    set((s) => {
      const tabs = s.tabs.filter(
        (t) => !roots.some((root) => pathMatchesOrUnder(t.path, root)),
      );
      // Always publish: a deleted file may be open in a tab whose content was
      // never cached (or was dropped by the mount budget).
      return {
        tabs,
        pathSeq: s.pathSeq + 1,
        lastPathOps: [{ type: "close", paths: roots }],
      };
    });
  },
}));

/** Map a backend pending-diff row into the reader UI hunk shape. */
export function readerDiffFromRow(row: PendingDiffRow): ReaderPendingDiff {
  return {
    id: row.id,
    before: row.beforeSnippet,
    after: row.afterSnippet,
    textBefore: row.textBefore,
    textAfter: row.textAfter,
  };
}

/**
 * Pull pending diffs for one path from the backend and hydrate the reader tab.
 * No-op when the session has no open tab for that path yet.
 */
export async function syncPendingDiffsForPath(
  sessionId: string,
  path: string,
): Promise<void> {
  if (!sessionId || !path) return;
  try {
    // List the whole session and match by normalized path so Windows
    // separator / casing drift between explorer opens and Edit tool
    // paths does not wipe the review UI.
    const rows = await api.listPendingDiffs(sessionId);
    const key = normalizeReaderPath(path);
    const matched = rows.filter((r) => normalizeReaderPath(r.path) === key);
    useReader.getState().hydratePendingDiffs(
      path,
      matched.map(readerDiffFromRow),
    );
  } catch (e) {
    console.warn("syncPendingDiffsForPath failed", e);
  }
}

/**
 * Hydrate pending diffs for every currently-open reader tab in the session.
 */
export async function syncPendingDiffsForSession(sessionId: string): Promise<void> {
  if (!sessionId) return;
  try {
    const rows = await api.listPendingDiffs(sessionId);
    const byPath = new Map<string, ReaderPendingDiff[]>();
    for (const row of rows) {
      const key = normalizeReaderPath(row.path);
      const list = byPath.get(key) ?? [];
      list.push(readerDiffFromRow(row));
      byPath.set(key, list);
    }
    const reader = useReader.getState();
    for (const tab of reader.tabs) {
      const key = normalizeReaderPath(tab.path);
      reader.hydratePendingDiffs(tab.path, byPath.get(key) ?? []);
    }
  } catch (e) {
    console.warn("syncPendingDiffsForSession failed", e);
  }
}

/** Build a {@link ReaderDoc} from a tool `output` payload. */
export function readerDocFromToolOutput(output: unknown): ReaderDoc | null {
  if (!output || typeof output !== "object") return null;
  const o = output as Record<string, unknown>;
  const text = typeof o.text === "string" ? o.text : null;
  if (text == null) return null;
  const path = typeof o.path === "string" ? o.path : "";
  const clean = stripParagraphLabels(text);
  return {
    path: sanitizeReaderPath(path),
    text: clean,
    fileType: inferFileType(path),
    encoding:
      typeof o.encoding === "string" && o.encoding.trim()
        ? o.encoding.trim()
        : DEFAULT_TEXT_ENCODING,
    hadBom: o.had_bom === true || o.hadBom === true,
    // Always calculate display stats from the normalized frontend text. Tool
    // outputs may come from older versions or use a different counting source.
    chars: countWords(clean),
    lines: typeof o.lines === "number" ? o.lines : clean.split(/\n/).length,
    bytes: typeof o.bytes === "number" ? o.bytes : undefined,
    truncated: o.truncated === true,
  };
}
