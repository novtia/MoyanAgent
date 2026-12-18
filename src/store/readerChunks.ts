import { create } from "zustand";
import { normalizeReaderPath } from "./reader";
import {
  splitDocumentLines,
  splitLinesIntoParagraphChunks,
} from "../utils/readerChunks";

export interface FrozenChunkRange {
  /** Stable identifier for this frozen group across edits and applies. */
  id: string;
  /** 0-based inclusive start line. */
  startLine: number;
  /** 0-based inclusive end line. */
  endLine: number;
}

export interface FrozenChunkSnapshot {
  path: string;
  chunkChars: number;
  lineCount: number;
  ranges: FrozenChunkRange[];
}

let nextChunkSeq = 1;
function makeChunkId(index: number): string {
  return `chunk-${index}-${nextChunkSeq++}`;
}

/**
 * Adjust a single chunk's line count by `delta` and shift all subsequent chunks
 * strictly in lockstep, leaving all earlier chunks and every other chunk's
 * relative content completely untouched.
 */
function shiftRangesAt(
  ranges: FrozenChunkRange[],
  chunkIndex: number,
  delta: number,
  newLineCount: number,
): FrozenChunkRange[] {
  const last = Math.max(0, newLineCount - 1);
  if (ranges.length === 0) return ranges;
  const ti = Math.max(0, Math.min(chunkIndex, ranges.length - 1));
  return ranges.map((r, i) => {
    if (i < ti) {
      const s = Math.min(r.startLine, last);
      const e = Math.min(Math.max(s, r.endLine), last);
      return { ...r, startLine: s, endLine: e };
    }
    if (i === ti) {
      const s = Math.min(r.startLine, last);
      const e = Math.min(Math.max(s, r.endLine + delta), last);
      return { ...r, startLine: s, endLine: e };
    }
    const s = Math.min(Math.max(0, r.startLine + delta), last);
    const e = Math.min(Math.max(s, r.endLine + delta), last);
    return { ...r, startLine: s, endLine: e };
  });
}

/**
 * Find the first line where `prevLines` and `nextLines` diverge so external
 * edits (e.g., diff Reject/Undo) adjust only the affected frozen group without
 * ever dynamically re-splitting the document.
 */
function findChangedChunkIndex(
  ranges: FrozenChunkRange[],
  prevLines: string[],
  nextLines: string[],
): number {
  const minLen = Math.min(prevLines.length, nextLines.length);
  let firstDiff = minLen;
  for (let i = 0; i < minLen; i += 1) {
    if (prevLines[i] !== nextLines[i]) {
      firstDiff = i;
      break;
    }
  }
  const idx = ranges.findIndex(
    (r) => firstDiff >= r.startLine && firstDiff <= r.endLine,
  );
  if (idx >= 0) return idx;
  return Math.max(0, ranges.length - 1);
}

interface ReaderChunksState {
  byPath: Record<string, FrozenChunkSnapshot>;
  /** Selected chunk IDs per normalized file path for single/multi-group rewrite. */
  selectedByPath: Record<string, string[]>;
  /** Last clicked chunk index per path for Shift+Click range selection. */
  lastAnchorByPath: Record<string, number>;
  /**
   * Ensure a one-shot frozen snapshot exists for `path`. If one already exists,
   * it is returned verbatim — never dynamically re-sliced.
   */
  ensureSnapshot: (
    path: string,
    text: string,
    chunkChars: number,
  ) => FrozenChunkSnapshot;
  /** Force a fresh one-shot slice for `path` (e.g. explicit re-split). */
  resliceSnapshot: (
    path: string,
    text: string,
    chunkChars: number,
  ) => FrozenChunkSnapshot;
  /** Clear the snapshot when leaving chunked mode so next click slices fresh once. */
  clearSnapshot: (path: string) => void;
  /** Toggle a single chunk's selection, or select a contiguous range when `shiftKey` is true. */
  toggleSelectChunk: (path: string, chunkId: string, chunkIndex: number, shiftKey?: boolean) => void;
  /** Select all chunks in the current snapshot. */
  selectAllChunks: (path: string) => void;
  /** Invert selection across all chunks in the current snapshot. */
  invertSelection: (path: string) => void;
  /** Clear all selected chunks for `path`. */
  clearSelection: (path: string) => void;
  /**
   * Update a single group's line range when its text is edited or replaced.
   * Shifts all subsequent groups by `delta` and keeps every other group isolated.
   */
  adjustChunk: (
    path: string,
    chunkIndex: number,
    delta: number,
    newLineCount: number,
  ) => void;
  /**
   * Apply multiple chunk replacements atomically (sorted descending by chunkIndex
   * or startLine) so batch-applying rewrites never disturbs group boundaries.
   */
  adjustChunksBatch: (
    path: string,
    deltas: Array<{ chunkIndex: number; delta: number }>,
    newLineCount: number,
  ) => void;
  /**
   * Reconcile an external line-count change (such as Undo/Reject of a diff)
   * against the frozen snapshot without re-splitting.
   */
  reconcileExternalEdit: (
    path: string,
    prevLines: string[],
    nextLines: string[],
    fallbackChunkIdx?: number | null,
  ) => void;
}

export const useReaderChunks = create<ReaderChunksState>((set, get) => ({
  byPath: {},
  selectedByPath: {},
  lastAnchorByPath: {},

  ensureSnapshot: (path, text, chunkChars) => {
    const key = normalizeReaderPath(path);
    const existing = get().byPath[key];
    if (existing) return existing;
    return get().resliceSnapshot(path, text, chunkChars);
  },

  resliceSnapshot: (path, text, chunkChars) => {
    const key = normalizeReaderPath(path);
    const { lines } = splitDocumentLines(text);
    const fresh = splitLinesIntoParagraphChunks(lines, chunkChars);
    const snapshot: FrozenChunkSnapshot = {
      path,
      chunkChars,
      lineCount: lines.length,
      ranges: fresh.map((c, idx) => ({
        id: makeChunkId(idx),
        startLine: c.startLine,
        endLine: c.endLine,
      })),
    };
    set((s) => {
      const nextSelected = { ...s.selectedByPath };
      delete nextSelected[key];
      const nextAnchor = { ...s.lastAnchorByPath };
      delete nextAnchor[key];
      return {
        byPath: { ...s.byPath, [key]: snapshot },
        selectedByPath: nextSelected,
        lastAnchorByPath: nextAnchor,
      };
    });
    return snapshot;
  },

  clearSnapshot: (path) => {
    const key = normalizeReaderPath(path);
    if (!get().byPath[key] && !get().selectedByPath[key]) return;
    set((s) => {
      const next = { ...s.byPath };
      delete next[key];
      const nextSelected = { ...s.selectedByPath };
      delete nextSelected[key];
      const nextAnchor = { ...s.lastAnchorByPath };
      delete nextAnchor[key];
      return {
        byPath: next,
        selectedByPath: nextSelected,
        lastAnchorByPath: nextAnchor,
      };
    });
  },

  toggleSelectChunk: (path, chunkId, chunkIndex, shiftKey) => {
    const key = normalizeReaderPath(path);
    const snap = get().byPath[key];
    const current = get().selectedByPath[key] ?? [];
    const selectedSet = new Set(current);

    if (shiftKey && snap && get().lastAnchorByPath[key] != null) {
      const anchor = get().lastAnchorByPath[key];
      const from = Math.min(anchor, chunkIndex);
      const to = Math.max(anchor, chunkIndex);
      for (let i = from; i <= to; i += 1) {
        const id = snap.ranges[i]?.id;
        if (id) selectedSet.add(id);
      }
    } else if (selectedSet.has(chunkId)) {
      selectedSet.delete(chunkId);
    } else {
      selectedSet.add(chunkId);
    }

    set((s) => ({
      selectedByPath: { ...s.selectedByPath, [key]: Array.from(selectedSet) },
      lastAnchorByPath: { ...s.lastAnchorByPath, [key]: chunkIndex },
    }));
  },

  selectAllChunks: (path) => {
    const key = normalizeReaderPath(path);
    const snap = get().byPath[key];
    if (!snap) return;
    set((s) => ({
      selectedByPath: {
        ...s.selectedByPath,
        [key]: snap.ranges.map((r) => r.id),
      },
    }));
  },

  invertSelection: (path) => {
    const key = normalizeReaderPath(path);
    const snap = get().byPath[key];
    if (!snap) return;
    const current = new Set(get().selectedByPath[key] ?? []);
    const next = snap.ranges.filter((r) => !current.has(r.id)).map((r) => r.id);
    set((s) => ({
      selectedByPath: { ...s.selectedByPath, [key]: next },
    }));
  },

  clearSelection: (path) => {
    const key = normalizeReaderPath(path);
    if (!(get().selectedByPath[key]?.length)) return;
    set((s) => {
      const next = { ...s.selectedByPath };
      delete next[key];
      return { selectedByPath: next };
    });
  },

  adjustChunk: (path, chunkIndex, delta, newLineCount) => {
    const key = normalizeReaderPath(path);
    const cur = get().byPath[key];
    if (!cur) return;
    if (delta === 0 && cur.lineCount === newLineCount) return;
    const nextRanges = shiftRangesAt(cur.ranges, chunkIndex, delta, newLineCount);
    set((s) => ({
      byPath: {
        ...s.byPath,
        [key]: { ...cur, lineCount: newLineCount, ranges: nextRanges },
      },
    }));
  },

  adjustChunksBatch: (path, deltas, newLineCount) => {
    const key = normalizeReaderPath(path);
    const cur = get().byPath[key];
    if (!cur || deltas.length === 0) return;
    const deltaByIndex = new Map<number, number>();
    for (const item of deltas) {
      if (item.delta !== 0) {
        deltaByIndex.set(
          item.chunkIndex,
          (deltaByIndex.get(item.chunkIndex) ?? 0) + item.delta,
        );
      }
    }
    const finalLast = Math.max(0, newLineCount - 1);
    let cumulativeShift = 0;
    const nextRanges = cur.ranges.map((r, idx) => {
      const ownDelta = deltaByIndex.get(idx) ?? 0;
      const s = Math.min(Math.max(0, r.startLine + cumulativeShift), finalLast);
      const e = Math.min(
        Math.max(s, r.endLine + cumulativeShift + ownDelta),
        finalLast,
      );
      cumulativeShift += ownDelta;
      return { ...r, startLine: s, endLine: e };
    });
    set((s) => ({
      byPath: {
        ...s.byPath,
        [key]: { ...cur, lineCount: newLineCount, ranges: nextRanges },
      },
    }));
  },

  reconcileExternalEdit: (path, prevLines, nextLines, fallbackChunkIdx) => {
    const key = normalizeReaderPath(path);
    const cur = get().byPath[key];
    if (!cur) return;
    const delta = nextLines.length - cur.lineCount;
    if (delta === 0) return;
    const targetIdx =
      prevLines.length === cur.lineCount
        ? findChangedChunkIndex(cur.ranges, prevLines, nextLines)
        : fallbackChunkIdx != null &&
            fallbackChunkIdx >= 0 &&
            fallbackChunkIdx < cur.ranges.length
          ? fallbackChunkIdx
          : Math.max(0, cur.ranges.length - 1);
    const nextRanges = shiftRangesAt(cur.ranges, targetIdx, delta, nextLines.length);
    set((s) => ({
      byPath: {
        ...s.byPath,
        [key]: { ...cur, lineCount: nextLines.length, ranges: nextRanges },
      },
    }));
  },
}));
