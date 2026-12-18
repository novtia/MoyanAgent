import {
  normalizeReaderPath,
  useReader,
  type ReaderPendingDiff,
} from "../../../../../store/reader";
import { useReaderChunks } from "../../../../../store/readerChunks";
import { useReaderRewrite } from "../../../../../store/readerRewrite";
import { splitDocumentLines } from "../../../../../utils/readerChunks";

function replaceSnippetOnce(
  text: string,
  after: string,
  before: string,
  paragraphNumber?: number,
): string | null {
  if (!after) return null;
  if (paragraphNumber != null && paragraphNumber >= 1) {
    const lines = text.split("\n");
    let offset = 0;
    const targetLine = Math.min(paragraphNumber - 1, lines.length);
    for (let i = 0; i < targetLine; i += 1) {
      offset += lines[i].length + 1;
    }
    const nearIdx = text.indexOf(after, Math.max(0, offset - 256));
    if (nearIdx >= 0) {
      return text.slice(0, nearIdx) + before + text.slice(nearIdx + after.length);
    }
  }
  const idx = text.indexOf(after);
  if (idx < 0) return null;
  return text.slice(0, idx) + before + text.slice(idx + after.length);
}

/**
 * Reject one or more `local-rewrite-` pending diff blocks WITHOUT disturbing
 * other groups' diffs or text, while keeping the frozen chunk ranges and the
 * right-side rewrite panel's `applied` state strictly synchronized.
 */
export function rejectLocalRewriteDiffs(
  path: string,
  blockIds: string[],
): { revertText: string } | null {
  const reader = useReader.getState();
  const tab = reader.getTabByPath(path);
  if (!tab || blockIds.length === 0) return null;

  const idSet = new Set(blockIds);
  const targets = tab.pendingDiffs.filter((d) => idSet.has(d.id));
  if (targets.length === 0) return null;

  const rewriteItemIds: string[] = [];
  const chunkIds: string[] = [];
  for (const b of targets) {
    if (b.rewriteItemId) rewriteItemIds.push(b.rewriteItemId);
    if (b.chunkId) chunkIds.push(b.chunkId);
  }

  const key = normalizeReaderPath(path);
  const snap = useReaderChunks.getState().byPath[key];

  // Resolve chunk-bound diffs against the live frozen snapshot.
  // If multiple diffs target the same chunkId, keep the earliest diff's `before`
  // so rejecting restores the chunk's original pre-rewrite text.
  const chunkTargetMap = new Map<
    string,
    { chunkIndex: number; startLine: number; endLine: number; before: string }
  >();
  const unboundTargets: ReaderPendingDiff[] = [];

  for (const b of targets) {
    if (b.chunkId && snap) {
      const idx = snap.ranges.findIndex((r) => r.id === b.chunkId);
      if (idx >= 0) {
        if (!chunkTargetMap.has(b.chunkId)) {
          const r = snap.ranges[idx];
          chunkTargetMap.set(b.chunkId, {
            chunkIndex: idx,
            startLine: r.startLine,
            endLine: r.endLine,
            before: b.before,
          });
        }
        continue;
      }
    }
    unboundTargets.push(b);
  }

  // Case 1: All rejected diffs are bound to live frozen chunks -> splice each
  // chunk independently bottom-up and adjust chunk boundaries atomically.
  if (unboundTargets.length === 0 && chunkTargetMap.size > 0) {
    const { lines, eol } = splitDocumentLines(tab.text);
    const entries = Array.from(chunkTargetMap.values()).sort(
      (a, b) => b.chunkIndex - a.chunkIndex,
    );
    const batchDeltas: Array<{ chunkIndex: number; delta: number }> = [];

    for (const entry of entries) {
      const safeStart = Math.max(0, Math.min(entry.startLine, lines.length));
      const safeEnd = Math.max(safeStart - 1, Math.min(entry.endLine, lines.length - 1));
      const oldLen = Math.max(0, safeEnd - safeStart + 1);
      const beforeLines = entry.before.split(/\r?\n/);
      lines.splice(safeStart, oldLen, ...beforeLines);
      batchDeltas.push({
        chunkIndex: entry.chunkIndex,
        delta: beforeLines.length - oldLen,
      });
    }

    const nextText = lines.join(eol);
    useReaderChunks.getState().adjustChunksBatch(path, batchDeltas, lines.length);
    reader.removePendingDiffsAndSetText(
      path,
      targets.map((d) => d.id),
      nextText,
    );
    useReaderRewrite.getState().unmarkApplied(path, rewriteItemIds, chunkIds);
    return { revertText: nextText };
  }

  // Case 2: Rejecting every pending diff when some/all are unbound (e.g. non-chunk rewrite).
  if (targets.length === tab.pendingDiffs.length) {
    const revertText = tab.pendingDiffs[0].textBefore;
    reader.removePendingDiffsAndSetText(
      path,
      targets.map((d) => d.id),
      revertText,
    );
    useReaderRewrite.getState().unmarkApplied(path, rewriteItemIds, chunkIds);
    return { revertText };
  }

  // Case 3: Partial rejection with unbound diffs -> replace only those snippets
  // in place so other pending diffs stay intact.
  let nextText = tab.text;
  let allReplaced = true;
  for (const b of [...targets].reverse()) {
    const replaced = replaceSnippetOnce(nextText, b.after, b.before, b.paragraphNumber);
    if (replaced == null) {
      allReplaced = false;
      break;
    }
    nextText = replaced;
  }

  if (allReplaced) {
    reader.removePendingDiffsAndSetText(
      path,
      targets.map((d) => d.id),
      nextText,
    );
    useReaderRewrite.getState().unmarkApplied(path, rewriteItemIds, chunkIds);
    return { revertText: nextText };
  }

  // Fallback: chronological rollback from the earliest target block, also
  // unmarking any subsequent rewrite items that got rolled back.
  const firstIdx = tab.pendingDiffs.findIndex((d) => idSet.has(d.id));
  const dropped = firstIdx >= 0 ? tab.pendingDiffs.slice(firstIdx) : targets;
  const droppedItemIds = dropped
    .map((d) => d.rewriteItemId)
    .filter((id): id is string => !!id);
  const droppedChunkIds = dropped
    .map((d) => d.chunkId)
    .filter((id): id is string => !!id);

  let revertText: string | null = null;
  for (const id of [...blockIds].reverse()) {
    const res = reader.confirmDiffBlock(path, id, false);
    if (res?.revertText != null) revertText = res.revertText;
  }
  useReaderRewrite.getState().unmarkApplied(path, droppedItemIds, droppedChunkIds);
  return revertText != null ? { revertText } : null;
}

/**
 * Reject all pending `local-rewrite-` diffs for `path`, restoring each chunk's
 * original text & line range and unmarking all corresponding rewrite items.
 */
export function rejectAllLocalRewriteDiffs(
  path: string,
): { revertText: string } | null {
  const tab = useReader.getState().getTabByPath(path);
  if (!tab || tab.pendingDiffs.length === 0) return null;
  return rejectLocalRewriteDiffs(
    path,
    tab.pendingDiffs.map((d) => d.id),
  );
}
