import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { api } from "../../../../../api/tauri";
import {
  normalizeReaderPath,
  type ReaderFileTab,
} from "../../../../../store/reader";
import { useReaderChunks } from "../../../../../store/readerChunks";
import { useReaderFind } from "../../../../../store/readerFind";
import {
  useReaderRewrite,
  type RewriteItemStatus,
  type RewriteMode,
} from "../../../../../store/readerRewrite";
import { useSettings } from "../../../../../store/settings";
import { findInText, resolveFindScrollIndex, type TextRange } from "../../../../../utils/readerFind";
import {
  buildInlineWordDiff,
  type InlineWordDiffResult,
  type PendingDiffLineRange,
} from "../../../../../utils/inlineDiff";
import {
  buildChunksFromRanges,
  splitDocumentLines,
  splitLinesIntoParagraphChunks,
} from "../../../../../utils/readerChunks";
import {
  flushReaderProgress,
  hasReaderViewport,
  readerSavedLine,
  readerViewportTop,
  rememberReaderLine,
  rememberReaderViewport,
} from "../../../../../utils/readerViewport";
import { DEFAULT_REWRITE_SETTINGS } from "../../../../settings/rewrite/RewriteSection";
import { estimateLineHeight, useLayoutMetrics } from "../hooks/useLayoutMetrics";
import { ReaderCodeMirror } from "../ReaderCodeMirror";
import { ReaderDiffActionBar } from "../ReaderDiffActionBar";
import { LazyMount } from "./LazyMount";
import { markReaderOpenBackend } from "../../../../../utils/readerPerf";

function lineColOf(text: string, index: number): { line: number; col: number } {
  let line = 0;
  let col = 0;
  const end = Math.max(0, Math.min(index, text.length));
  for (let i = 0; i < end; i += 1) {
    const ch = text.charCodeAt(i);
    if (ch === 10) {
      line += 1;
      col = 0;
    } else if (ch === 13 && text.charCodeAt(i + 1) === 10) {
      // CRLF
    } else {
      col += 1;
    }
  }
  return { line, col };
}

function offsetInSegment(lines: string[], tabStart: number, line: number, col: number): number {
  let off = 0;
  for (let i = tabStart; i < line; i += 1) off += (lines[i]?.length ?? 0) + 1;
  return off + col;
}

function clipFindRange(
  lines: string[],
  tabStart: number,
  tabEnd: number,
  start: { line: number; col: number },
  end: { line: number; col: number },
): TextRange | null {
  if (end.line < tabStart || start.line > tabEnd) return null;
  const fromLine = Math.max(start.line, tabStart);
  const toLine = Math.min(end.line, tabEnd);
  const fromCol = start.line < tabStart ? 0 : start.col;
  const toCol = end.line > tabEnd ? (lines[tabEnd]?.length ?? 0) : end.col;
  const a = offsetInSegment(lines, tabStart, fromLine, fromCol);
  const b = offsetInSegment(lines, tabStart, toLine, toCol);
  if (b <= a) return null;
  return { start: a, end: b };
}

export interface ChunkRewriteTarget {
  id: string;
  index: number;
  text: string;
  startLine: number;
  endLine: number;
}

interface ChunkHunkSegment {
  blockId: string;
  blockIds: string[];
  before: string;
  after: string;
  tabStart: number;
  tabEnd: number;
}

interface ChunkGroupDiffInfo {
  inlineDiff: InlineWordDiffResult;
  pureDeletes: Array<{ blockId: string; before: string; tabStart: number }>;
  range: PendingDiffLineRange | null;
  hunkIndex: number;
  blockIds: string[];
  hunks: ChunkHunkSegment[];
}

function adjustLineSpanForEdit(
  rStart: number,
  rEnd: number,
  chunkStart: number,
  chunkEnd: number,
  delta: number,
  changeFirst: number,
  changeLast: number,
): { startLine: number; endLine: number } {
  if (rEnd < chunkStart) {
    return { startLine: rStart, endLine: rEnd };
  }
  if (rStart > chunkEnd) {
    return {
      startLine: Math.max(0, rStart + delta),
      endLine: Math.max(0, rEnd + delta),
    };
  }
  const newChunkEnd = Math.max(chunkStart, chunkEnd + delta);
  if (delta === 0) {
    return {
      startLine: Math.min(Math.max(rStart, chunkStart), newChunkEnd),
      endLine: Math.min(Math.max(rEnd, rStart), newChunkEnd),
    };
  }
  let nextStart = rStart;
  let nextEnd = rEnd;
  if (changeLast < rStart) {
    nextStart = rStart + delta;
    nextEnd = rEnd + delta;
  } else if (changeFirst <= rEnd) {
    nextEnd = Math.max(nextStart, rEnd + delta);
  }
  nextStart = Math.min(Math.max(nextStart, chunkStart), newChunkEnd);
  nextEnd = Math.min(Math.max(nextEnd, nextStart), newChunkEnd);
  return { startLine: nextStart, endLine: nextEnd };
}

function recomputeChunkDiffForEdit(
  info: ChunkGroupDiffInfo,
  chunkStart: number,
  oldChunkEnd: number,
  nextLines: string[],
  delta: number,
  changeFirst: number,
  changeLast: number,
): ChunkGroupDiffInfo {
  const newChunkEnd = Math.max(chunkStart, oldChunkEnd + delta);
  const lastLine = Math.max(0, nextLines.length - 1);
  const clampedChunkEnd = Math.min(newChunkEnd, lastLine);

  const nextHunks: ChunkHunkSegment[] = info.hunks.map((h) => {
    const adj = adjustLineSpanForEdit(
      h.tabStart,
      h.tabEnd,
      chunkStart,
      oldChunkEnd,
      delta,
      changeFirst,
      changeLast,
    );
    return {
      ...h,
      tabStart: adj.startLine,
      tabEnd: Math.min(adj.endLine, clampedChunkEnd),
    };
  });

  const added: InlineWordDiffResult["added"] = [];
  const removed: InlineWordDiffResult["removed"] = [];
  const pureDeletes: ChunkGroupDiffInfo["pureDeletes"] = [];

  for (const h of nextHunks) {
    const showDelete = !!h.before.trim();
    const showInsert = !!h.after;
    if (showDelete && !showInsert) {
      pureDeletes.push({
        blockId: h.blockId,
        before: h.before,
        tabStart: h.tabStart,
      });
      continue;
    }
    const liveInsert = nextLines.slice(h.tabStart, h.tabEnd + 1).join("\n");
    let chunkOffset = 0;
    for (let i = chunkStart; i < h.tabStart; i += 1) {
      chunkOffset += (nextLines[i]?.length ?? 0) + 1;
    }
    if (showDelete && showInsert) {
      const part = buildInlineWordDiff(h.before, liveInsert);
      for (const a of part.added) {
        added.push({ from: a.from + chunkOffset, to: a.to + chunkOffset });
      }
      for (const r of part.removed) {
        removed.push({ pos: r.pos + chunkOffset, text: r.text });
      }
    } else {
      added.push({ from: chunkOffset, to: chunkOffset + liveInsert.length });
    }
  }

  const nextRange = info.range
    ? (() => {
        const adj = adjustLineSpanForEdit(
          info.range.startLine,
          info.range.endLine,
          chunkStart,
          oldChunkEnd,
          delta,
          changeFirst,
          changeLast,
        );
        return { ...info.range, startLine: adj.startLine, endLine: adj.endLine };
      })()
    : null;

  return {
    ...info,
    inlineDiff: { added, removed },
    pureDeletes,
    range: nextRange,
    hunks: nextHunks,
  };
}

interface ChunkGroupItemProps {
  chunkId: string;
  chunk: ReturnType<typeof buildChunksFromRanges>[number];
  tab: ReaderFileTab;
  scrollEl: HTMLDivElement | null;
  estimatedHeight: number;
  findRanges: TextRange[];
  findActiveIndex: number;
  diffInfo: ChunkGroupDiffInfo | null;
  hunkTotal: number;
  selected: boolean;
  chunkStatus: RewriteItemStatus | null;
  chunkApplied: boolean;
  hasRewriteHandler: boolean;
  onToggleSelect: (chunkId: string, chunkIndex: number, shiftKey: boolean) => void;
  onRewriteChunk?: (mode: RewriteMode, target: ChunkRewriteTarget) => void;
  onInspectChunk?: (chunkId: string) => void;
  onChunkChange: (chunkIndex: number, startLine: number, endLine: number, value: string) => void;
  onFocusChange: (chunkIndex: number, focused: boolean) => void;
  onNavigateHunk: (direction: -1 | 1, fromHunkIndex: number, currentBlockIds: string[]) => void;
  registerHunkRef: (blockIds: string[], el: HTMLElement | null) => void;
}

function sameFindRanges(a: TextRange[], b: TextRange[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (a[i].start !== b[i].start || a[i].end !== b[i].end) return false;
  }
  return true;
}

function sameInlineDiff(
  a: InlineWordDiffResult | null | undefined,
  b: InlineWordDiffResult | null | undefined,
): boolean {
  if (a === b) return true;
  if (!a || !b) return !a && !b;
  if (a.added.length !== b.added.length || a.removed.length !== b.removed.length) return false;
  for (let i = 0; i < a.added.length; i += 1) {
    if (a.added[i].from !== b.added[i].from || a.added[i].to !== b.added[i].to) return false;
  }
  for (let i = 0; i < a.removed.length; i += 1) {
    if (a.removed[i].pos !== b.removed[i].pos || a.removed[i].text !== b.removed[i].text) {
      return false;
    }
  }
  return true;
}

const ChunkGroupItem = memo(
  function ChunkGroupItem({
    chunkId,
    chunk,
    tab,
    scrollEl,
    estimatedHeight,
    findRanges,
    findActiveIndex,
    diffInfo,
    hunkTotal,
    selected,
    chunkStatus,
    chunkApplied,
    hasRewriteHandler,
    onToggleSelect,
    onRewriteChunk,
    onInspectChunk,
    onChunkChange,
    onFocusChange,
    onNavigateHunk,
    registerHunkRef,
  }: ChunkGroupItemProps) {
    const { t } = useTranslation();
    const pFrom = chunk.startLine + 1;
    const pTo = chunk.endLine + 1;
    const rangeText = pFrom === pTo ? `P${pFrom}` : `P${pFrom}–P${pTo}`;
    const blockIds = diffInfo?.blockIds;
    const isBusy = chunkStatus === "running" || chunkStatus === "queued";
    const showDiffBar =
      diffInfo != null && diffInfo.range != null && diffInfo.hunkIndex >= 0;

    const statusBadge =
      chunkStatus === "running"
        ? { cls: "is-running", label: t("reader.rewriteStatusRunning") }
        : chunkStatus === "queued"
          ? { cls: "is-queued", label: t("reader.rewriteStatusQueued") }
          : chunkStatus === "error"
            ? { cls: "is-error", label: t("reader.rewriteStatusError") }
            : chunkStatus === "done"
              ? {
                  cls: chunkApplied ? "is-applied" : "is-done",
                  label: chunkApplied
                    ? t("reader.rewriteStatusApplied")
                    : t("reader.rewriteStatusDone"),
                }
              : null;

    return (
      <section
        ref={(el) => {
          if (blockIds) registerHunkRef(blockIds, el);
        }}
        className={`reader-chunk-group${diffInfo ? " has-diff" : ""}${isBusy ? " is-rewriting" : ""}${selected ? " is-selected" : ""}`}
        data-seg-kind="chunk"
        data-chunk-id={chunkId}
        data-seg-start={chunk.startLine}
        data-seg-end={chunk.endLine}
      >
        <div className="reader-chunk-header">
          <div className="reader-chunk-header-left">
            <button
              type="button"
              role="checkbox"
              aria-checked={selected}
              className={`reader-chunk-check${selected ? " is-checked" : ""}`}
              title={t("reader.chunkSelectHint")}
              onClick={(e) => {
                onToggleSelect(chunkId, chunk.index, e.shiftKey);
              }}
            >
              <span className="reader-chunk-check-box" aria-hidden>
                {selected && (
                  <svg viewBox="0 0 12 12" width="10" height="10" fill="none">
                    <path
                      d="M2.2 6.2L4.8 8.8L9.8 3.2"
                      stroke="currentColor"
                      strokeWidth="1.8"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    />
                  </svg>
                )}
              </span>
              <span className="reader-chunk-meta">
                {t("reader.chunkGroupTitle", {
                  index: chunk.index + 1,
                  range: rangeText,
                  chars: chunk.chars,
                })}
              </span>
            </button>
            {statusBadge && (
              <button
                type="button"
                className={`reader-chunk-status ${statusBadge.cls}`}
                onClick={() => onInspectChunk?.(chunkId)}
              >
                {statusBadge.label}
              </button>
            )}
          </div>
          {(showDiffBar || (hasRewriteHandler && onRewriteChunk)) && (
            <div className="reader-chunk-header-right">
              {showDiffBar && diffInfo && diffInfo.range && (
                <ReaderDiffActionBar
                  inline
                  tab={tab}
                  range={diffInfo.range}
                  blockIds={diffInfo.blockIds}
                  hunkIndex={diffInfo.hunkIndex}
                  hunkTotal={hunkTotal}
                  onNavigate={(dir) =>
                    onNavigateHunk(dir, diffInfo.hunkIndex, diffInfo.blockIds)
                  }
                />
              )}
              {hasRewriteHandler && onRewriteChunk && (
                <div className="reader-chunk-actions">
                  <button
                    type="button"
                    className="reader-chunk-btn"
                    disabled={isBusy || !chunk.text.trim()}
                    onClick={() =>
                      onRewriteChunk("rewrite", {
                        id: chunkId,
                        index: chunk.index,
                        text: chunk.text,
                        startLine: chunk.startLine,
                        endLine: chunk.endLine,
                      })
                    }
                  >
                    {t("reader.chunkRewrite")}
                  </button>
                  <button
                    type="button"
                    className="reader-chunk-btn"
                    disabled={isBusy || !chunk.text.trim()}
                    onClick={() =>
                      onRewriteChunk("expand", {
                        id: chunkId,
                        index: chunk.index,
                        text: chunk.text,
                        startLine: chunk.startLine,
                        endLine: chunk.endLine,
                      })
                    }
                  >
                    {t("reader.chunkExpand")}
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
        <LazyMount root={scrollEl} estimateHeight={() => estimatedHeight}>
          {() => (
            <>
              {diffInfo?.pureDeletes.map((del) => (
                <ReaderCodeMirror
                  key={`del-${del.blockId}`}
                  layout="segment"
                  diffVariant="delete"
                  diffSign="−"
                  lineLabels={del.before.split("\n").map((_, i) => del.tabStart + 1 + i)}
                  value={del.before}
                  readOnly
                  ariaLabel="removed line"
                />
              ))}
              <ReaderCodeMirror
                layout="segment"
                filePath={tab.path}
                paragraphBase={chunk.startLine}
                lineLabels={chunk.labels}
                value={chunk.text}
                inlineDiff={diffInfo?.inlineDiff ?? null}
                onChange={(value) =>
                  onChunkChange(chunk.index, chunk.startLine, chunk.endLine, value)
                }
                onFocusChange={(focused) => onFocusChange(chunk.index, focused)}
                ariaLabel={`${tab.path} (${chunkId})`}
                findRanges={findRanges}
                findActiveIndex={findActiveIndex}
              />
            </>
          )}
        </LazyMount>
      </section>
    );
  },
  (prev, next) =>
    prev.chunkId === next.chunkId &&
    prev.chunk.index === next.chunk.index &&
    prev.chunk.startLine === next.chunk.startLine &&
    prev.chunk.endLine === next.chunk.endLine &&
    prev.chunk.chars === next.chunk.chars &&
    prev.chunk.text === next.chunk.text &&
    prev.tab.path === next.tab.path &&
    prev.scrollEl === next.scrollEl &&
    prev.findActiveIndex === next.findActiveIndex &&
    sameFindRanges(prev.findRanges, next.findRanges) &&
    prev.hunkTotal === next.hunkTotal &&
    prev.selected === next.selected &&
    prev.chunkStatus === next.chunkStatus &&
    prev.chunkApplied === next.chunkApplied &&
    prev.hasRewriteHandler === next.hasRewriteHandler &&
    prev.onToggleSelect === next.onToggleSelect &&
    prev.onRewriteChunk === next.onRewriteChunk &&
    prev.onInspectChunk === next.onInspectChunk &&
    prev.onNavigateHunk === next.onNavigateHunk &&
    prev.diffInfo?.hunkIndex === next.diffInfo?.hunkIndex &&
    prev.diffInfo?.range?.blockId === next.diffInfo?.range?.blockId &&
    (prev.diffInfo?.blockIds.length ?? 0) === (next.diffInfo?.blockIds.length ?? 0) &&
    (prev.diffInfo?.pureDeletes.length ?? 0) === (next.diffInfo?.pureDeletes.length ?? 0) &&
    sameInlineDiff(prev.diffInfo?.inlineDiff, next.diffInfo?.inlineDiff) &&
    (!next.diffInfo || prev.tab.pendingDiffs === next.tab.pendingDiffs),
);

export function ChunkedEditorView({
  tab,
  applyText,
  rewriteRunning,
  onRewriteChunk,
  activeHunkIndex,
  onActiveHunkChange,
}: {
  tab: ReaderFileTab;
  applyText: (text: string) => void;
  rewriteRunning?: boolean;
  onRewriteChunk?: (mode: RewriteMode, target: ChunkRewriteTarget) => void;
  activeHunkIndex?: number;
  onActiveHunkChange?: (index: number) => void;
}) {
  const { t } = useTranslation();
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const setScrollNode = useCallback((node: HTMLDivElement | null) => {
    scrollRef.current = node;
    setScrollEl(node);
  }, []);
  const scrollTopRef = useRef(0);
  const hunkRefs = useRef<Map<string, HTMLElement>>(new Map());
  const lastScrolledHunkRef = useRef<number | null>(null);
  const metrics = useLayoutMetrics(scrollEl);

  const chunkChars = useSettings(
    (s) => s.settings?.rewrite?.chunk_chars ?? DEFAULT_REWRITE_SETTINGS.chunk_chars,
  );

  const { lines: textLines, eol } = useMemo(() => splitDocumentLines(tab.text), [tab.text]);
  const normalizedPath = useMemo(() => normalizeReaderPath(tab.path), [tab.path]);

  // Frozen one-shot chunk snapshot: sliced ONCE when entering chunked display,
  // never dynamically re-sliced on edits, rewrite applies, or diff Keep/Undo.
  const frozenSnapshot = useReaderChunks((s) => s.byPath[normalizedPath]);
  const selectedIds = useReaderChunks((s) => s.selectedByPath[normalizedPath]);
  const ensureSnapshot = useReaderChunks((s) => s.ensureSnapshot);
  const adjustChunk = useReaderChunks((s) => s.adjustChunk);
  const reconcileExternalEdit = useReaderChunks((s) => s.reconcileExternalEdit);
  const toggleSelectChunk = useReaderChunks((s) => s.toggleSelectChunk);
  const selectAllChunks = useReaderChunks((s) => s.selectAllChunks);
  const invertSelection = useReaderChunks((s) => s.invertSelection);
  const clearSelection = useReaderChunks((s) => s.clearSelection);

  const selectedSet = useMemo(() => new Set(selectedIds ?? []), [selectedIds]);
  const onToggleSelect = useCallback(
    (chunkId: string, chunkIndex: number, shiftKey: boolean) => {
      toggleSelectChunk(tab.path, chunkId, chunkIndex, shiftKey);
    },
    [toggleSelectChunk, tab.path],
  );

  const rewriteSession = useReaderRewrite((s) => s.byPath[normalizedPath]);
  const selectRewriteItem = useReaderRewrite((s) => s.selectItem);

  const [focusedChunkIdx, setFocusedChunkIdx] = useState<number | null>(null);
  const prevLinesRef = useRef<{ path: string; lines: string[] }>({
    path: tab.path,
    lines: textLines,
  });

  // Ensure a one-shot snapshot exists as soon as this file is viewed in chunked mode.
  useEffect(() => {
    ensureSnapshot(tab.path, tab.text, chunkChars);
  }, [tab.path, ensureSnapshot]);

  const pinnedBlockRangesRef = useRef<Map<string, { startLine: number; endLine: number }>>(
    new Map(),
  );

  // If an external edit (such as Reject/Undo of a pending diff) changed the line count
  // without going through `onChunkChange` or `adjustChunk`, reconcile strictly against
  // the frozen snapshot without ever re-splitting.
  useEffect(() => {
    const snap = useReaderChunks.getState().byPath[normalizedPath];
    if (snap && snap.lineCount !== textLines.length) {
      const prev =
        prevLinesRef.current.path === tab.path ? prevLinesRef.current.lines : [];
      if (prev.length === snap.lineCount) {
        const delta = textLines.length - prev.length;
        const minLen = Math.min(prev.length, textLines.length);
        let firstDiff = minLen;
        for (let i = 0; i < minLen; i += 1) {
          if (prev[i] !== textLines[i]) {
            firstDiff = i;
            break;
          }
        }
        const pinned = pinnedBlockRangesRef.current;
        for (const [id, r] of Array.from(pinned.entries())) {
          if (r.startLine > firstDiff) {
            pinned.set(id, {
              startLine: Math.max(0, r.startLine + delta),
              endLine: Math.max(0, r.endLine + delta),
            });
          } else if (r.endLine >= firstDiff) {
            pinned.delete(id);
          }
        }
      } else {
        pinnedBlockRangesRef.current.clear();
      }
      reconcileExternalEdit(tab.path, prev, textLines, focusedChunkIdx);
    }
    prevLinesRef.current = { path: tab.path, lines: textLines };
  }, [tab.path, normalizedPath, textLines, focusedChunkIdx, reconcileExternalEdit]);

  type RustLayoutState = {
    path: string;
    text: string;
    pendingDiffs: ReaderFileTab["pendingDiffs"];
    rangesKey: string;
    lineRanges: PendingDiffLineRange[];
    diffByChunk: Map<number, ChunkGroupDiffInfo>;
  };

  const [rustLayout, setRustLayout] = useState<RustLayoutState | null>(null);
  const rustLayoutRef = useRef<RustLayoutState | null>(null);
  rustLayoutRef.current = rustLayout;

  useEffect(() => {
    setFocusedChunkIdx(null);
    pinnedBlockRangesRef.current.clear();
  }, [tab.path]);

  useEffect(() => {
    const validIds = new Set(tab.pendingDiffs.map((d) => d.id));
    for (const id of Array.from(pinnedBlockRangesRef.current.keys())) {
      if (!validIds.has(id)) pinnedBlockRangesRef.current.delete(id);
    }
  }, [tab.pendingDiffs]);

  // Synchronously derive the active frozen ranges (falling back to a one-time split
  // on the very first render frame before the effect commits the snapshot).
  const activeRanges = useMemo(() => {
    if (frozenSnapshot && frozenSnapshot.ranges.length > 0) {
      return frozenSnapshot.ranges;
    }
    const fresh = splitLinesIntoParagraphChunks(textLines, chunkChars);
    return fresh.map((c, idx) => ({
      id: `init-${idx}`,
      startLine: c.startLine,
      endLine: c.endLine,
    }));
  }, [frozenSnapshot, textLines, chunkChars]);

  const rangesKey = useMemo(
    () => activeRanges.map((r) => `${r.startLine}:${r.endLine}`).join("|"),
    [activeRanges],
  );

  // Offload diff placement & inline Myers word-diff to Rust using our exact frozen ranges.
  const layoutReqIdRef = useRef(0);
  useEffect(() => {
    if (tab.pendingDiffs.length === 0) {
      rustLayoutRef.current = null;
      setRustLayout(null);
      return;
    }
    const cur = rustLayoutRef.current;
    if (
      cur &&
      cur.path === tab.path &&
      cur.text === tab.text &&
      cur.pendingDiffs === tab.pendingDiffs &&
      cur.rangesKey === rangesKey
    ) {
      return;
    }
    const reqId = ++layoutReqIdRef.current;
    const tLayoutStart = performance.now();

    const rangeByChunkId = new Map(activeRanges.map((r) => [r.id, r]));

    void api
      .computeReaderChunkLayout({
        text: tab.text,
        chunkChars,
        blocks: tab.pendingDiffs.map((d) => {
          const boundRange = d.chunkId ? rangeByChunkId.get(d.chunkId) : undefined;
          const pin = boundRange ?? pinnedBlockRangesRef.current.get(d.id);
          return {
            id: d.id,
            before: d.before,
            after: d.after,
            textBefore: d.textBefore,
            textAfter: d.textAfter,
            paragraphNumber: d.paragraphNumber,
            ...(pin ? { pinnedStartLine: pin.startLine, pinnedEndLine: pin.endLine } : {}),
          };
        }),
        pinnedRanges: activeRanges.map((r) => ({
          startLine: r.startLine,
          endLine: r.endLine,
        })),
        prevLineCount: textLines.length,
        focusedChunkIdx: null,
      })
      .then((res) => {
        if (layoutReqIdRef.current !== reqId) return;
        markReaderOpenBackend(
          tab.path,
          "backendChunkLayoutMs",
          performance.now() - tLayoutStart,
          { chunksCount: res.chunks.length },
        );
        for (const lr of res.lineRanges) {
          if (!pinnedBlockRangesRef.current.has(lr.blockId)) {
            pinnedBlockRangesRef.current.set(lr.blockId, {
              startLine: lr.startLine,
              endLine: lr.endLine,
            });
          }
        }
        const diffByChunk = new Map<number, ChunkGroupDiffInfo>();
        for (const cd of res.chunkDiffs) {
          diffByChunk.set(cd.chunkIndex, {
            inlineDiff: cd.inlineDiff,
            pureDeletes: cd.pureDeletes,
            range: cd.range,
            hunkIndex: cd.hunkIndex,
            blockIds: cd.blockIds,
            hunks: cd.hunks.map((h) => ({
              blockId: h.blockId,
              blockIds: h.blockIds,
              before: h.before,
              after: h.after,
              tabStart: h.tabStart,
              tabEnd: h.tabEnd,
            })),
          });
        }
        const nextLayout: RustLayoutState = {
          path: tab.path,
          text: tab.text,
          pendingDiffs: tab.pendingDiffs,
          rangesKey,
          lineRanges: res.lineRanges,
          diffByChunk,
        };
        rustLayoutRef.current = nextLayout;
        setRustLayout(nextLayout);
      })
      .catch(() => {
        // Diff overlay unavailable if IPC fails
      });
  }, [tab.path, tab.text, tab.pendingDiffs, chunkChars, activeRanges, rangesKey, textLines.length]);

  const chunks = useMemo(
    () => buildChunksFromRanges(textLines, activeRanges),
    [textLines, activeRanges],
  );

  const lineRanges = useMemo(() => {
    if (tab.pendingDiffs.length === 0) return [];
    if (rustLayout && rustLayout.path === tab.path) {
      if (rustLayout.pendingDiffs === tab.pendingDiffs) {
        return rustLayout.lineRanges;
      }
      const validIds = new Set(tab.pendingDiffs.map((d) => d.id));
      return rustLayout.lineRanges.filter((r) => validIds.has(r.blockId));
    }
    return [];
  }, [rustLayout, tab.path, tab.pendingDiffs]);

  const diffByChunk = useMemo(() => {
    if (tab.pendingDiffs.length === 0) return new Map<number, ChunkGroupDiffInfo>();
    if (rustLayout && rustLayout.path === tab.path) {
      if (rustLayout.pendingDiffs === tab.pendingDiffs) {
        return rustLayout.diffByChunk;
      }
      const validIds = new Set(tab.pendingDiffs.map((d) => d.id));
      const filtered = new Map<number, ChunkGroupDiffInfo>();
      for (const [idx, info] of rustLayout.diffByChunk) {
        if (info.blockIds.some((id) => validIds.has(id))) {
          filtered.set(idx, info);
        }
      }
      return filtered;
    }
    return new Map<number, ChunkGroupDiffInfo>();
  }, [rustLayout, tab.path, tab.pendingDiffs]);

  const rewriteByChunkId = useMemo(() => {
    const map = new Map<string, { itemId: string; status: RewriteItemStatus; applied: boolean }>();
    if (!rewriteSession) return map;
    for (const item of rewriteSession.items) {
      if (item.chunkId) {
        map.set(item.chunkId, {
          itemId: item.id,
          status: item.status,
          applied: item.applied,
        });
      }
    }
    return map;
  }, [rewriteSession]);

  const onInspectChunk = useCallback(
    (chunkId: string) => {
      const hit = rewriteByChunkId.get(chunkId);
      if (hit) selectRewriteItem(tab.path, hit.itemId);
    },
    [rewriteByChunkId, selectRewriteItem, tab.path],
  );

  const onChunkChange = useCallback(
    (chunkIndex: number, startLine: number, endLine: number, value: string) => {
      const oldChunkLines = textLines.slice(startLine, endLine + 1);
      const newChunkLines = value.split("\n");
      const delta = newChunkLines.length - oldChunkLines.length;
      const nextLines = textLines.slice();
      nextLines.splice(startLine, endLine - startLine + 1, ...newChunkLines);
      const nextText = nextLines.join(eol);

      // Locate the exact line range within this chunk that changed so multi-hunk
      // chunks adjust each hunk accurately without drift.
      let prefix = 0;
      const minLen = Math.min(oldChunkLines.length, newChunkLines.length);
      while (prefix < minLen && oldChunkLines[prefix] === newChunkLines[prefix]) {
        prefix += 1;
      }
      let suffix = 0;
      while (
        suffix < oldChunkLines.length - prefix &&
        suffix < newChunkLines.length - prefix &&
        oldChunkLines[oldChunkLines.length - 1 - suffix] ===
          newChunkLines[newChunkLines.length - 1 - suffix]
      ) {
        suffix += 1;
      }
      const changeFirst = startLine + prefix;
      const changeLast = Math.max(changeFirst, endLine - suffix);

      adjustChunk(tab.path, chunkIndex, delta, nextLines.length);

      // Update pinned block ranges so edits inside a hunk never lose placement
      // when `block.after` no longer matches `tab.text` verbatim.
      const curLayout = rustLayoutRef.current;
      const pinned = pinnedBlockRangesRef.current;
      if (curLayout && curLayout.path === tab.path && pinned.size === 0) {
        for (const lr of curLayout.lineRanges) {
          pinned.set(lr.blockId, { startLine: lr.startLine, endLine: lr.endLine });
        }
      }
      for (const [id, r] of Array.from(pinned.entries())) {
        pinned.set(
          id,
          adjustLineSpanForEdit(
            r.startLine,
            r.endLine,
            startLine,
            endLine,
            delta,
            changeFirst,
            changeLast,
          ),
        );
      }

      // Synchronously update only the edited chunk's inline diff (and shift line
      // numbers on downstream chunks if delta != 0) so there is zero flicker,
      // zero disappearing diff, and zero redundant Rust IPC while typing.
      if (
        curLayout &&
        curLayout.path === tab.path &&
        curLayout.pendingDiffs === tab.pendingDiffs
      ) {
        const snap = useReaderChunks.getState().byPath[normalizedPath];
        const nextRangesKey = snap
          ? snap.ranges.map((r) => `${r.startLine}:${r.endLine}`).join("|")
          : rangesKey;

        const nextLineRanges = curLayout.lineRanges.map((lr) => {
          const p = pinned.get(lr.blockId);
          if (!p) return lr;
          if (p.startLine === lr.startLine && p.endLine === lr.endLine) return lr;
          return { ...lr, startLine: p.startLine, endLine: p.endLine };
        });

        const nextDiffByChunk = new Map<number, ChunkGroupDiffInfo>(curLayout.diffByChunk);
        const editedDiff = curLayout.diffByChunk.get(chunkIndex);
        if (editedDiff) {
          nextDiffByChunk.set(
            chunkIndex,
            recomputeChunkDiffForEdit(
              editedDiff,
              startLine,
              endLine,
              nextLines,
              delta,
              changeFirst,
              changeLast,
            ),
          );
        }
        if (delta !== 0) {
          for (const [idx, info] of curLayout.diffByChunk) {
            if (idx <= chunkIndex) continue;
            nextDiffByChunk.set(idx, {
              ...info,
              pureDeletes: info.pureDeletes.map((d) => ({
                ...d,
                tabStart: Math.max(0, d.tabStart + delta),
              })),
              range: info.range
                ? {
                    ...info.range,
                    startLine: Math.max(0, info.range.startLine + delta),
                    endLine: Math.max(0, info.range.endLine + delta),
                  }
                : null,
              hunks: info.hunks.map((h) => ({
                ...h,
                tabStart: Math.max(0, h.tabStart + delta),
                tabEnd: Math.max(0, h.tabEnd + delta),
              })),
            });
          }
        }

        const nextLayout: RustLayoutState = {
          path: tab.path,
          text: nextText,
          pendingDiffs: tab.pendingDiffs,
          rangesKey: nextRangesKey,
          lineRanges: nextLineRanges,
          diffByChunk: nextDiffByChunk,
        };
        rustLayoutRef.current = nextLayout;
        setRustLayout(nextLayout);
      }

      prevLinesRef.current = { path: tab.path, lines: nextLines };
      applyText(nextText);
    },
    [applyText, adjustChunk, tab.path, tab.pendingDiffs, normalizedPath, rangesKey, textLines, eol],
  );

  // Find overlay support
  const findOpen = useReaderFind((s) => s.open);
  const findQuery = useReaderFind((s) => s.query);
  const matchCase = useReaderFind((s) => s.matchCase);
  const matchIndex = useReaderFind((s) => s.matchIndex);
  const navEpoch = useReaderFind((s) => s.navEpoch);
  const findMatches = useReaderFind((s) => s.matches);

  const findOverlay = useMemo(() => {
    if (!findOpen || !findQuery.trim()) {
      return {
        located: [] as Array<{
          start: { line: number; col: number };
          end: { line: number; col: number };
        }>,
        activeIndex: -1,
        scrollToIndex: null as number | null,
      };
    }
    const ranges = findInText(tab.text, findQuery, matchCase);
    const activeMatch = matchIndex >= 0 ? (findMatches[matchIndex] ?? null) : null;
    const sameFile =
      !!activeMatch &&
      normalizeReaderPath(activeMatch.path) === normalizeReaderPath(tab.path);
    let activeIndex = -1;
    if (sameFile && activeMatch) {
      activeIndex = ranges.findIndex(
        (r) => r.start === activeMatch.start && r.end === activeMatch.end,
      );
      if (activeIndex < 0) {
        const fileMatches = findMatches.filter(
          (m) => normalizeReaderPath(m.path) === normalizeReaderPath(tab.path),
        );
        const ord = fileMatches.findIndex(
          (m) => m.start === activeMatch.start && m.end === activeMatch.end,
        );
        if (ord >= 0 && ord < ranges.length) activeIndex = ord;
      }
    }
    const scrollToIndex =
      sameFile && activeMatch
        ? resolveFindScrollIndex(
            tab.text,
            findQuery,
            matchCase,
            activeMatch,
            findMatches.filter(
              (m) => normalizeReaderPath(m.path) === normalizeReaderPath(tab.path),
            ),
          )
        : null;
    const located = ranges.map((range) => ({
      start: lineColOf(tab.text, range.start),
      end: lineColOf(tab.text, range.end),
    }));
    return { located, activeIndex, scrollToIndex };
  }, [findOpen, findQuery, matchCase, matchIndex, findMatches, tab.text, tab.path]);

  const findScrollRef = useRef<number | null>(null);
  findScrollRef.current = findOverlay.scrollToIndex;
  const findTextRef = useRef(tab.text);
  findTextRef.current = tab.text;

  const findForSpan = useCallback(
    (tabStart: number, tabEnd: number): { ranges: TextRange[]; activeIndex: number } => {
      const located = findOverlay.located;
      if (!located || located.length === 0) return { ranges: [], activeIndex: -1 };
      const ranges: TextRange[] = [];
      let activeIndex = -1;
      located.forEach((item, index) => {
        const clipped = clipFindRange(textLines, tabStart, tabEnd, item.start, item.end);
        if (!clipped) return;
        if (index === findOverlay.activeIndex) activeIndex = ranges.length;
        ranges.push(clipped);
      });
      return { ranges, activeIndex };
    },
    [findOverlay, textLines],
  );

  // Restore & track reading viewport progress
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const total = splitDocumentLines(findTextRef.current).lines.length;
    let restoring = false;
    let touched = false;
    let restoreRaf = 0;
    const stopRestore = () => {
      restoring = false;
      if (restoreRaf) cancelAnimationFrame(restoreRaf);
      restoreRaf = 0;
    };

    if (hasReaderViewport(tab.path)) {
      el.scrollTop = readerViewportTop(tab.path);
    } else {
      const savedLine = readerSavedLine(tab.path, total);
      if (savedLine != null) {
        restoring = true;
        const until = performance.now() + 1200;
        const tick = () => {
          restoreRaf = 0;
          if (!restoring) return;
          let host: HTMLElement | null = null;
          for (const node of Array.from(el.children)) {
            const child = node as HTMLElement;
            const s = Number(child.dataset.segStart);
            const e = Number(child.dataset.segEnd);
            if (savedLine >= s && savedLine <= e) {
              host = child;
              break;
            }
          }
          if (host) {
            const s = Number(host.dataset.segStart);
            const row = host.querySelectorAll(".cm-line")[savedLine - s];
            if (row) {
              const delta = row.getBoundingClientRect().top - el.getBoundingClientRect().top;
              if (Math.abs(delta) > 0.5) el.scrollTop += delta;
            } else {
              el.scrollTop += host.getBoundingClientRect().top - el.getBoundingClientRect().top;
            }
          }
          if (performance.now() < until) {
            restoreRaf = requestAnimationFrame(tick);
          } else {
            restoring = false;
            scrollTopRef.current = el.scrollTop;
          }
        };
        tick();
      }
    }
    scrollTopRef.current = el.scrollTop;

    const recordLine = () => {
      if (restoring) return;
      touched = true;
      const top = el.getBoundingClientRect().top;
      for (const node of Array.from(el.children)) {
        const child = node as HTMLElement;
        const rect = child.getBoundingClientRect();
        if (rect.bottom <= top + 1) continue;
        const start = Number(child.dataset.segStart);
        if (!Number.isFinite(start)) return;
        let line = start;
        const rows = child.querySelectorAll(".cm-line");
        for (let k = 0; k < rows.length; k += 1) {
          if (rows[k].getBoundingClientRect().bottom > top + 1) {
            line = start + k;
            break;
          }
        }
        rememberReaderLine(tab.path, line, Math.max(1, splitDocumentLines(findTextRef.current).lines.length));
        return;
      }
    };

    const onScroll = () => {
      scrollTopRef.current = el.scrollTop;
      if (restoring) return;
      rememberReaderViewport(tab.path, el.scrollTop);
      recordLine();
    };
    const onUser = () => stopRestore();
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", onUser, { passive: true });
    el.addEventListener("pointerdown", onUser);
    return () => {
      stopRestore();
      if (touched) {
        rememberReaderViewport(tab.path, el.scrollTop);
        recordLine();
      }
      flushReaderProgress();
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", onUser);
      el.removeEventListener("pointerdown", onUser);
    };
  }, [tab.path]);

  useEffect(() => {
    const index = findScrollRef.current;
    const root = scrollRef.current;
    if (index == null || !root) return;
    const { line } = lineColOf(findTextRef.current, index);
    const nodes = root.querySelectorAll<HTMLElement>("[data-seg-start]");
    let host: HTMLElement | null = null;
    for (const node of nodes) {
      const start = Number(node.dataset.segStart);
      const end = Number(node.dataset.segEnd);
      if (line >= start && line <= end) {
        host = node;
        break;
      }
    }
    if (!host) return;
    const localLine = line - Number(host.dataset.segStart);
    const scrollLine = () => {
      const row = host!.querySelectorAll(".cm-line")[localLine];
      if (!row) return false;
      row.scrollIntoView({ block: "center", behavior: "smooth" });
      return true;
    };
    if (scrollLine()) return;
    host.scrollIntoView({ block: "nearest" });
    requestAnimationFrame(() => {
      if (!scrollLine()) requestAnimationFrame(() => scrollLine());
    });
  }, [navEpoch]);

  const estimateChunkHeight = (startLine: number, endLine: number) => {
    let total = 34; // header height
    for (let i = startLine; i <= endLine; i += 1) {
      total += estimateLineHeight(textLines[i]?.length ?? 0, metrics);
    }
    return total;
  };

  const navigateHunk = useCallback(
    (direction: -1 | 1, fromHunkIndex?: number, currentBlockIds?: string[]) => {
      if (lineRanges.length === 0) return;
      const cur =
        fromHunkIndex != null && fromHunkIndex >= 0
          ? fromHunkIndex
          : activeHunkIndex != null && activeHunkIndex >= 0
            ? activeHunkIndex
            : 0;
      const skipIds = currentBlockIds ? new Set(currentBlockIds) : null;
      let nextIdx = cur + direction;
      while (
        skipIds &&
        lineRanges[nextIdx] &&
        skipIds.has(lineRanges[nextIdx].blockId)
      ) {
        nextIdx += direction;
      }
      if (nextIdx < 0 || nextIdx >= lineRanges.length) return;
      const next = lineRanges[nextIdx];
      if (!next) return;
      onActiveHunkChange?.(nextIdx);
      hunkRefs.current.get(next.blockId)?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    },
    [activeHunkIndex, lineRanges, onActiveHunkChange],
  );

  useEffect(() => {
    if (activeHunkIndex == null) return;
    if (activeHunkIndex < 0) {
      lastScrolledHunkRef.current = -1;
      return;
    }
    const range = lineRanges[activeHunkIndex];
    if (!range) return;
    if (lastScrolledHunkRef.current === null) {
      lastScrolledHunkRef.current = activeHunkIndex;
      return;
    }
    const changed = lastScrolledHunkRef.current !== activeHunkIndex;
    lastScrolledHunkRef.current = activeHunkIndex;
    if (!changed) return;
    hunkRefs.current.get(range.blockId)?.scrollIntoView({
      block: "nearest",
      behavior: "smooth",
    });
  }, [activeHunkIndex, lineRanges]);

  const handleChunkFocusChange = useCallback((chunkIndex: number, focused: boolean) => {
    setFocusedChunkIdx((prev) => {
      if (focused) return chunkIndex;
      return prev === chunkIndex ? null : prev;
    });
  }, []);

  const registerHunkRef = useCallback((blockIds: string[], el: HTMLElement | null) => {
    for (const id of blockIds) {
      if (el) hunkRefs.current.set(id, el);
      else hunkRefs.current.delete(id);
    }
  }, []);

  const selectedCount = selectedSet.size;
  const allSelected = chunks.length > 0 && selectedCount === chunks.length;

  return (
    <div className="reader-editor-wrap reader-editor-wrap--chunked reader-editor-wrap--codemirror">
      {chunks.length > 1 && (
        <div className="reader-chunk-select-bar">
          <span className="reader-chunk-select-summary">
            {selectedCount > 0
              ? t("reader.chunkSelectedCount", {
                  selected: selectedCount,
                  total: chunks.length,
                })
              : t("reader.chunkTotalCount", { total: chunks.length })}
          </span>
          <div className="reader-chunk-select-actions">
            <button
              type="button"
              className="reader-chunk-select-btn"
              onClick={() =>
                allSelected ? clearSelection(tab.path) : selectAllChunks(tab.path)
              }
            >
              {allSelected ? t("reader.chunkClearSelect") : t("reader.chunkSelectAll")}
            </button>
            <button
              type="button"
              className="reader-chunk-select-btn"
              onClick={() => invertSelection(tab.path)}
            >
              {t("reader.chunkInvertSelect")}
            </button>
            {selectedCount > 0 && (
              <button
                type="button"
                className="reader-chunk-select-btn"
                onClick={() => clearSelection(tab.path)}
              >
                {t("reader.chunkClearSelect")}
              </button>
            )}
          </div>
        </div>
      )}
      <div className="reader-editor-main">
        <div ref={setScrollNode} className="reader-editor-scroll">
          {chunks.map((chunk) => {
            const chunkId = activeRanges[chunk.index]?.id ?? `chunk-${chunk.index}`;
            const find = findForSpan(chunk.startLine, chunk.endLine);
            const diffInfo = diffByChunk.get(chunk.index) ?? null;
            const rwState = rewriteByChunkId.get(chunkId);

            return (
              <ChunkGroupItem
                key={chunkId}
                chunkId={chunkId}
                chunk={chunk}
                tab={tab}
                scrollEl={scrollEl}
                estimatedHeight={estimateChunkHeight(chunk.startLine, chunk.endLine)}
                findRanges={find.ranges}
                findActiveIndex={find.activeIndex}
                diffInfo={diffInfo}
                hunkTotal={lineRanges.length}
                selected={selectedSet.has(chunkId)}
                chunkStatus={rwState?.status ?? null}
                chunkApplied={rwState?.applied ?? false}
                hasRewriteHandler={!!onRewriteChunk}
                onToggleSelect={onToggleSelect}
                onRewriteChunk={onRewriteChunk}
                onInspectChunk={onInspectChunk}
                onChunkChange={onChunkChange}
                onFocusChange={handleChunkFocusChange}
                onNavigateHunk={navigateHunk}
                registerHunkRef={registerHunkRef}
              />
            );
          })}
        </div>
      </div>
    </div>
  );
}
