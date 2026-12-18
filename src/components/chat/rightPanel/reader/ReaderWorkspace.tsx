import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import type { EditorView } from "@codemirror/view";
import { emit, listen } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";
import { api } from "../../../../api/tauri";
import { copyText } from "../../../../utils/clipboard";
import { openContextMenu } from "../../../context-menu";
import { dialog } from "../../../ui/Dialog";
import { toast } from "../../../ui/Toast";
import {
  isNonTextFileType,
  normalizeReaderPath,
  readerFileName,
  syncPendingDiffsForPath,
  useReader,
} from "../../../../store/reader";
import { useReaderChunks } from "../../../../store/readerChunks";
import { useReaderFind } from "../../../../store/readerFind";
import { useSession } from "../../../../store/session";
import {
  ensureRewriteEvents,
  rewriteModelKey,
  rewriteModelOptions,
  sessionHasActiveWork,
  useReaderRewrite,
  type EnqueueRewriteInput,
  type RewriteItem,
  type RewriteMode,
} from "../../../../store/readerRewrite";
import { buildChunksFromRanges, splitDocumentLines } from "../../../../utils/readerChunks";
import { useSettings } from "../../../../store/settings";
import { usePanelTab } from "../context/PanelTabContext";
import { DEFAULT_RATIO } from "./constants";
import type { ChunkRewriteTarget } from "./components/ChunkedEditorView";
import { ReaderFilePane } from "./components/ReaderFilePane";
import { ReaderRewritePane } from "./components/ReaderRewritePane";
import { DEFAULT_REWRITE_SETTINGS } from "../../../settings/rewrite/RewriteSection";
import { ReaderToolbar } from "./components/ReaderToolbar";
import { ReaderFileTree } from "./fileTree/ReaderFileTree";
import { ReaderFindBar, useReaderFindShortcuts } from "./find/ReaderFindBar";
import { useLazyLoadFile } from "./hooks/useLazyLoadFile";
import { openPhoneReader, phoneReaderIsOpen } from "../../../../phoneReader/openPhoneReader";
import {
  PHONE_READER_EVENT,
  PHONE_READER_READY,
  type PhoneReaderPayload,
} from "../../../../phoneReader/sync";
import { useReaderNavHistory } from "./hooks/useReaderNavHistory";
import { useReaderSplit } from "./hooks/useReaderSplit";
import { ReaderEditorViewContext } from "./readerCodeMirror/editorViewContext";
import { indentReaderView } from "./readerCodeMirror/indentKeymap";
import type { ReaderWorkspaceProps } from "./types";
import { startReaderOpenTrace } from "../../../../utils/readerPerf";

export type { ReaderWorkspaceProps } from "./types";

/** Text the user highlighted in the visible reader layer, source or preview. */
function selectedReaderText(root: HTMLElement | null, view: EditorView | null): string {
  if (!root) return "";
  const layer = root.querySelector(".reader-pane-layer.is-visible");
  const scope = layer ?? root;
  if (view && scope.contains(view.dom)) {
    const sel = view.state.selection.main;
    if (!sel.empty) {
      const text = view.state.sliceDoc(sel.from, sel.to).replace(/\u00a0/g, " ").trim();
      if (text) return text;
    }
  }
  const dom = window.getSelection();
  if (!dom || dom.isCollapsed) return "";
  const node = dom.anchorNode;
  if (!node || !scope.contains(node)) return "";
  return dom.toString().replace(/\u00a0/g, " ").trim();
}

export function ReaderWorkspace({ path, onOpenFile }: ReaderWorkspaceProps) {
  const { t } = useTranslation();
  const { tabId, isActive } = usePanelTab();
  const activeId = useSession((s) => s.activeId);
  const tabs = useReader((s) => s.tabs);

  const tab = useMemo(() => {
    if (!path) return null;
    const key = normalizeReaderPath(path);
    return tabs.find((tb) => normalizeReaderPath(tb.path) === key) ?? null;
  }, [path, tabs]);

  const isMarkdown = tab?.fileType === "markdown";
  const isMedia = isNonTextFileType(tab?.fileType);
  const hasPendingDiff = !isMedia && (tab?.pendingDiffs.length ?? 0) > 0;

  // Find belongs to the visible tab: bind it here, and only listen for the
  // shortcut while this pane is the active one.
  const bindFindTab = useReaderFind((s) => s.bindTab);
  useEffect(() => {
    if (isActive) bindFindTab(tabId);
  }, [isActive, tabId, bindFindTab]);

  useReaderFindShortcuts(isActive && !!tab);

  const {
    ratio,
    setRatio,
    resizing,
    setResizing,
    showTree,
    rightView,
    preview,
    setPreview,
    chunked,
    setChunked,
    containerRef,
    findOpen,
    toggleFileTree,
    toggleSearch,
  } = useReaderSplit(!!isMarkdown, path);

  const { canBack, canForward, goBack, goForward } = useReaderNavHistory(path);

  const tracedPathRef = useRef<string | null>(null);
  const pathRenderStartRef = useRef<number>(0);
  if (path && activeId && tracedPathRef.current !== path) {
    tracedPathRef.current = path;
    pathRenderStartRef.current = performance.now();
    startReaderOpenTrace(path, { cachedTab: !!tab });
  } else if (!path) {
    tracedPathRef.current = null;
  }

  const loadError = useLazyLoadFile(path, tab, activeId);

  // Re-open / switch path: restore Keep/Undo from backend (authoritative).
  useEffect(() => {
    if (!path || !tab || !activeId || isMedia) return;
    void syncPendingDiffsForPath(activeId, path);
  }, [path, tab?.id, activeId, isMedia]);

  useEffect(() => {
    if (!isActive || !loadError) return;
    toast.error(t("fileExplorer.openFailed"), { description: loadError });
  }, [isActive, loadError, t]);

  const fileName = path ? readerFileName(path) : "";
  const hasFile = !!path;
  const firstLineIndent = useSettings((s) => s.settings?.reader_first_line_indent ?? true);
  const paragraphSpacing = useSettings((s) => s.settings?.reader_paragraph_spacing ?? true);
  const formatOptions = useMemo(
    () => ({ firstLineIndent, paragraphSpacing }),
    [firstLineIndent, paragraphSpacing],
  );
  const [phoneOpen, setPhoneOpen] = useState(false);
  const phoneSnapshot = useCallback((): PhoneReaderPayload | null => {
    if (!tab || isMedia || !path) return null;
    return {
      path,
      title: fileName,
      text: tab.text,
      firstLineIndent,
      paragraphSpacing,
    };
  }, [tab, isMedia, path, fileName, firstLineIndent, paragraphSpacing]);
  const phoneSnapshotRef = useRef(phoneSnapshot);
  phoneSnapshotRef.current = phoneSnapshot;

  const publishPhone = useCallback(() => {
    const snap = phoneSnapshotRef.current();
    if (!snap) return;
    void emit(PHONE_READER_EVENT, snap);
  }, []);

  useEffect(() => {
    if (!isActive) return;
    let stop: (() => void) | undefined;
    let cancelled = false;
    void listen(PHONE_READER_READY, () => {
      publishPhone();
    }).then((unlisten) => {
      if (cancelled) unlisten();
      else stop = unlisten;
    });
    void phoneReaderIsOpen().then((open) => {
      if (!cancelled && open) setPhoneOpen(true);
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, [isActive, publishPhone]);

  useEffect(() => {
    if (!phoneOpen || !isActive) return;
    const timer = window.setTimeout(() => publishPhone(), 200);
    return () => window.clearTimeout(timer);
  }, [
    phoneOpen,
    publishPhone,
    tab?.text,
    tab?.path,
    fileName,
    firstLineIndent,
    paragraphSpacing,
    isActive,
  ]);

  const onPhone = useCallback(() => {
    void openPhoneReader(() => setPhoneOpen(false))
      .then(() => setPhoneOpen(true))
      .catch((err) => {
        setPhoneOpen(false);
        toast.error(t("reader.phone"), { description: String(err) });
      });
  }, [t]);
  const formatEnabled = firstLineIndent || paragraphSpacing;
  const canEdit = !!tab && !isMedia && !hasPendingDiff;
  const canIndent = canEdit && formatEnabled;
  const editorViewRef = useRef<EditorView | null>(null);
  const editorRootRef = useRef<HTMLDivElement | null>(null);

  const onIndent = useCallback(
    (e: ReactMouseEvent) => {
      if (!canIndent) return;
      indentReaderView(editorViewRef.current, e.shiftKey, !!isMarkdown, formatOptions);
    },
    [canIndent, isMarkdown, formatOptions],
  );

  const onMore = useCallback(
    (e: ReactMouseEvent) => {
      if (!path) return;
      openContextMenu(e, [
        {
          id: "indent-first",
          label: t("reader.format"),
          disabled: !canIndent,
          onSelect: () => {
            indentReaderView(editorViewRef.current, false, !!isMarkdown, formatOptions);
          },
        },
        {
          id: "outdent-first",
          label: t("reader.formatUndo"),
          disabled: !canIndent,
          onSelect: () => {
            indentReaderView(editorViewRef.current, true, !!isMarkdown, formatOptions);
          },
        },
        { type: "separator", id: "indent-sep" },
        {
          id: "copy-path",
          label: t("reader.copyPath"),
          onSelect: () => void copyText(path).then(() => toast.success(t("fileExplorer.copied"))),
        },
        {
          id: "reveal",
          label: t("reader.reveal"),
          onSelect: () => void api.openPath(path).catch(() => {}),
        },
      ]);
    },
    [path, t, canIndent, canEdit, isMarkdown, formatOptions],
  );

  const settings = useSettings((s) => s.settings);
  const updateSettings = useSettings((s) => s.update);
  const autoChunk = settings?.rewrite?.auto_chunk ?? true;
  const chunkChars = settings?.rewrite?.chunk_chars ?? DEFAULT_REWRITE_SETTINGS.chunk_chars;
  const concurrency = settings?.rewrite?.concurrency ?? DEFAULT_REWRITE_SETTINGS.concurrency ?? 3;
  const rewriteMode = useReaderRewrite((s) => s.mode);
  const setRewriteMode = useReaderRewrite((s) => s.setMode);
  const storedModelKey = useReaderRewrite((s) => s.modelKey);
  const setRewriteModelKey = useReaderRewrite((s) => s.setModelKey);
  const enqueueSingle = useReaderRewrite((s) => s.enqueueSingle);
  const replaceWithBatch = useReaderRewrite((s) => s.replaceWithBatch);
  const retryRewriteItem = useReaderRewrite((s) => s.retryItem);
  const cancelRewriteItem = useReaderRewrite((s) => s.cancelItem);
  const cancelAllRewrite = useReaderRewrite((s) => s.cancelAll);
  const selectRewriteItem = useReaderRewrite((s) => s.selectItem);
  const updateRewriteItemText = useReaderRewrite((s) => s.updateItemText);
  const markRewriteApplied = useReaderRewrite((s) => s.markApplied);
  const pumpRewrite = useReaderRewrite((s) => s.pump);
  const setRewriteView = useReaderRewrite((s) => s.setView);
  const rewriteSession = useReaderRewrite((s) =>
    path ? s.byPath[normalizeReaderPath(path)] : undefined,
  );
  const ensureChunkSnapshot = useReaderChunks((s) => s.ensureSnapshot);
  const resliceChunkSnapshot = useReaderChunks((s) => s.resliceSnapshot);
  const clearChunkSnapshot = useReaderChunks((s) => s.clearSnapshot);
  const adjustChunkRange = useReaderChunks((s) => s.adjustChunk);
  const adjustChunksBatch = useReaderChunks((s) => s.adjustChunksBatch);
  const selectedChunkIds = useReaderChunks((s) =>
    path ? s.selectedByPath[normalizeReaderPath(path)] : undefined,
  );
  const selectedChunkCount = chunked ? (selectedChunkIds?.length ?? 0) : 0;

  useEffect(() => {
    ensureRewriteEvents();
  }, []);

  const rewriteModels = useMemo(
    () =>
      rewriteModelOptions(settings?.model_services ?? []).map((model) => ({
        key: rewriteModelKey(model.providerId, model.modelId),
        name: model.name,
        sdk: model.sdk,
        providerId: model.providerId,
        modelId: model.modelId,
      })),
    [settings?.model_services],
  );

  useEffect(() => {
    if (rewriteModels.length === 0) return;
    if (rewriteModels.some((model) => model.key === storedModelKey)) return;
    const preferred = rewriteModels.find((model) => model.sdk === "local") ?? rewriteModels[0];
    setRewriteModelKey(preferred.key);
  }, [rewriteModels, storedModelKey, setRewriteModelKey]);

  const selectedRewriteModel =
    rewriteModels.find((model) => model.key === storedModelKey) ?? rewriteModels[0];
  const showFindPane = rightView === "search" && isActive;
  const rewriteRunning = sessionHasActiveWork(rewriteSession);
  const rewriteHasSession = !!rewriteSession && rewriteSession.items.length > 0;
  const rewriteVisible = rewriteHasSession && rewriteSession.view === "rewrite";
  const showRewritePane = hasFile && !isMedia && rewriteVisible && !showFindPane;

  const rewriteActiveSummary = useMemo(() => {
    if (!rewriteSession || !rewriteRunning) return undefined;
    const total = rewriteSession.items.length;
    if (total <= 1) return undefined;
    const done = rewriteSession.items.filter((it) => it.status === "done").length;
    return `${done}/${total}`;
  }, [rewriteSession, rewriteRunning]);

  const onChangeConcurrency = useCallback(
    (next: number) => {
      const clamped = Math.max(1, Math.min(16, Math.round(next)));
      void updateSettings({
        rewrite: {
          ...DEFAULT_REWRITE_SETTINGS,
          ...settings?.rewrite,
          concurrency: clamped,
        },
      }).then(() => {
        if (path) pumpRewrite(path);
      });
    },
    [updateSettings, settings?.rewrite, path, pumpRewrite],
  );

  const startSelectionRewrite = useCallback(
    (mode: RewriteMode, source: string) => {
      if (!path) return;
      if (!selectedRewriteModel) {
        toast.warning(t("reader.noRewriteModel"));
        return;
      }
      const text = source.trim();
      if (!text) {
        toast.warning(t("reader.rewriteEmptySource"));
        return;
      }
      setRewriteMode(mode);
      enqueueSingle(path, {
        label: t("reader.rewriteSelectionLabel"),
        shortLabel: t("reader.rewriteSelectionShort"),
        mode,
        sourceText: source,
        skipAutoChunk: !autoChunk,
        providerId: selectedRewriteModel.providerId,
        modelId: selectedRewriteModel.modelId,
      });
    },
    [path, selectedRewriteModel, setRewriteMode, enqueueSingle, autoChunk, t],
  );

  const onRewriteChunk = useCallback(
    (mode: RewriteMode, target: ChunkRewriteTarget) => {
      if (!path) return;
      if (!selectedRewriteModel) {
        toast.warning(t("reader.noRewriteModel"));
        return;
      }
      if (!target.text.trim()) {
        toast.warning(t("reader.rewriteEmptySource"));
        return;
      }
      const pFrom = target.startLine + 1;
      const pTo = target.endLine + 1;
      const rangeText = pFrom === pTo ? `P${pFrom}` : `P${pFrom}–P${pTo}`;
      setRewriteMode(mode);
      enqueueSingle(path, {
        chunkId: target.id,
        chunkIndex: target.index,
        label: t("reader.rewriteChunkLabel", { index: target.index + 1, range: rangeText }),
        shortLabel: t("reader.rewriteChunkShort", { index: target.index + 1 }),
        mode,
        sourceText: target.text,
        startLine: target.startLine,
        endLine: target.endLine,
        skipAutoChunk: true,
        providerId: selectedRewriteModel.providerId,
        modelId: selectedRewriteModel.modelId,
      });
    },
    [path, selectedRewriteModel, setRewriteMode, enqueueSingle, t],
  );

  const onRewriteFullText = useCallback(async () => {
    if (!path || !tab) return;
    if (rewriteRunning) {
      cancelAllRewrite(path);
      return;
    }
    if (!selectedRewriteModel) {
      toast.warning(t("reader.noRewriteModel"));
      return;
    }
    if (!tab.text.trim()) {
      toast.warning(t("reader.rewriteEmptySource"));
      return;
    }
    if (rewriteSession && rewriteSession.items.some((it) => it.text.trim())) {
      const ok = await dialog.confirm(t("reader.rewriteConfirm"));
      if (!ok) return;
    }

    if (autoChunk || chunked) {
      // Slice once (or reuse the already-frozen snapshot) so left & right groups stay 1:1 isolated.
      const snapshot = ensureChunkSnapshot(path, tab.text, chunkChars);
      if (!chunked) {
        setPreview(false);
        setChunked(true);
      }
      const { lines } = splitDocumentLines(tab.text);
      const chunks = buildChunksFromRanges(lines, snapshot.ranges);
      const selectedSet =
        selectedChunkCount > 0 && selectedChunkIds ? new Set(selectedChunkIds) : null;
      const inputs: EnqueueRewriteInput[] = [];
      for (const c of chunks) {
        if (!c.text.trim()) continue;
        const rangeObj = snapshot.ranges[c.index];
        if (selectedSet && (!rangeObj || !selectedSet.has(rangeObj.id))) continue;
        const pFrom = c.startLine + 1;
        const pTo = c.endLine + 1;
        const rangeText = pFrom === pTo ? `P${pFrom}` : `P${pFrom}–P${pTo}`;
        inputs.push({
          chunkId: rangeObj?.id,
          chunkIndex: c.index,
          label: t("reader.rewriteChunkLabel", { index: c.index + 1, range: rangeText }),
          shortLabel: t("reader.rewriteChunkShort", { index: c.index + 1 }),
          mode: rewriteMode,
          sourceText: c.text,
          startLine: c.startLine,
          endLine: c.endLine,
          skipAutoChunk: true,
          providerId: selectedRewriteModel.providerId,
          modelId: selectedRewriteModel.modelId,
        });
      }
      if (inputs.length === 0) {
        toast.warning(t("reader.rewriteEmptySource"));
        return;
      }
      replaceWithBatch(path, rewriteMode, inputs);
    } else {
      replaceWithBatch(path, rewriteMode, [
        {
          label: t("reader.rewriteFullLabel"),
          shortLabel: t("reader.rewriteFullShort"),
          mode: rewriteMode,
          sourceText: tab.text,
          skipAutoChunk: true,
          providerId: selectedRewriteModel.providerId,
          modelId: selectedRewriteModel.modelId,
        },
      ]);
    }
  }, [
    path,
    tab,
    rewriteRunning,
    cancelAllRewrite,
    selectedRewriteModel,
    rewriteSession,
    autoChunk,
    chunked,
    selectedChunkCount,
    selectedChunkIds,
    ensureChunkSnapshot,
    chunkChars,
    setPreview,
    setChunked,
    rewriteMode,
    replaceWithBatch,
    t,
  ]);

  const applyRewriteItem = useCallback(
    async (item: RewriteItem) => {
      if (!path || item.status === "running" || item.status === "queued") return;
      const liveTab = useReader.getState().getTabByPath(path) ?? tab;
      if (!liveTab) return;
      const rewritten = item.text.trim();
      if (!rewritten) return;

      const { lines, eol } = splitDocumentLines(liveTab.text);
      const rewrittenLines = rewritten.split(/\r?\n/);

      // Resolve live range from the frozen chunk snapshot first so prior edits/applies
      // never cause stale line numbers or dynamic re-slicing.
      const snap = useReaderChunks.getState().byPath[normalizeReaderPath(path)];
      let resolvedChunkIdx = -1;
      let startLine = item.startLine;
      let endLine = item.endLine;
      if (snap && item.chunkId) {
        const idx = snap.ranges.findIndex((r) => r.id === item.chunkId);
        if (idx >= 0) {
          resolvedChunkIdx = idx;
          startLine = snap.ranges[idx].startLine;
          endLine = snap.ranges[idx].endLine;
        }
      }

      let beforeSnippet = liveTab.text;
      let textAfter = rewrittenLines.join(eol);
      let paragraphNumber: number | undefined;
      let nextLineCount = rewrittenLines.length;
      let lineDelta = 0;

      if (
        startLine != null &&
        endLine != null &&
        startLine >= 0 &&
        endLine < lines.length &&
        startLine <= endLine
      ) {
        beforeSnippet = lines.slice(startLine, endLine + 1).join("\n");
        const nextLines = lines.slice();
        nextLines.splice(startLine, endLine - startLine + 1, ...rewrittenLines);
        textAfter = nextLines.join(eol);
        paragraphNumber = startLine + 1;
        nextLineCount = nextLines.length;
        lineDelta = rewrittenLines.length - (endLine - startLine + 1);
      } else if (item.sourceText) {
        const idx = liveTab.text.indexOf(item.sourceText);
        if (idx >= 0) {
          beforeSnippet = item.sourceText;
          textAfter =
            liveTab.text.slice(0, idx) +
            rewritten +
            liveTab.text.slice(idx + item.sourceText.length);
          paragraphNumber = liveTab.text.slice(0, idx).split("\n").length;
          nextLineCount = splitDocumentLines(textAfter).lines.length;
        }
      }

      if (textAfter === liveTab.text) {
        markRewriteApplied(path, [item.id]);
        toast.info(t("reader.rewriteNoChange"));
        return;
      }

      if (activeId) {
        try {
          await api.writeProjectFile(activeId, path, textAfter, liveTab.encoding, liveTab.hadBom);
        } catch (err) {
          toast.error(t("reader.saveFailed"), { description: String(err) });
          return;
        }
      }

      // Update frozen chunk range BEFORE appending diff so boundaries stay locked.
      if (resolvedChunkIdx >= 0) {
        adjustChunkRange(path, resolvedChunkIdx, lineDelta, nextLineCount);
      }

      useReader.getState().appendPendingDiff(path, {
        id: `local-rewrite-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        before: beforeSnippet,
        after: rewritten,
        paragraphNumber,
        textBefore: liveTab.text,
        textAfter,
        chunkId: resolvedChunkIdx >= 0 ? item.chunkId : undefined,
        rewriteItemId: item.id,
      });
      markRewriteApplied(path, [item.id]);
      toast.success(t("reader.rewriteApplied"));
    },
    [tab, path, activeId, adjustChunkRange, markRewriteApplied, t],
  );

  const applyAllCompleted = useCallback(async () => {
    if (!path || !rewriteSession) return;
    const liveTab = useReader.getState().getTabByPath(path) ?? tab;
    if (!liveTab) return;
    const candidates = rewriteSession.items.filter(
      (it) => it.status === "done" && !it.applied && it.text.trim().length > 0,
    );
    if (candidates.length === 0) return;
    if (candidates.length === 1) {
      await applyRewriteItem(candidates[0]);
      return;
    }

    const snap = useReaderChunks.getState().byPath[normalizeReaderPath(path)];
    const { lines, eol } = splitDocumentLines(liveTab.text);

    // Resolve each candidate's live line span and sort descending so bottom-up splicing
    // never shifts earlier line indices.
    const resolved: Array<{
      item: RewriteItem;
      chunkIndex: number;
      startLine: number;
      endLine: number;
      rewritten: string;
      rewrittenLines: string[];
    }> = [];

    for (const item of candidates) {
      let chunkIndex = -1;
      let startLine = item.startLine;
      let endLine = item.endLine;
      if (snap && item.chunkId) {
        const idx = snap.ranges.findIndex((r) => r.id === item.chunkId);
        if (idx >= 0) {
          chunkIndex = idx;
          startLine = snap.ranges[idx].startLine;
          endLine = snap.ranges[idx].endLine;
        }
      }
      if (
        startLine != null &&
        endLine != null &&
        startLine >= 0 &&
        endLine < lines.length &&
        startLine <= endLine
      ) {
        const rewritten = item.text.trim();
        resolved.push({
          item,
          chunkIndex,
          startLine,
          endLine,
          rewritten,
          rewrittenLines: rewritten.split(/\r?\n/),
        });
      }
    }

    if (resolved.length === 0) {
      await applyRewriteItem(candidates[0]);
      return;
    }

    resolved.sort((a, b) => b.startLine - a.startLine);

    const nextLines = lines.slice();
    const batchDeltas: Array<{ chunkIndex: number; delta: number }> = [];
    const diffRecords: Array<{
      before: string;
      after: string;
      paragraphNumber: number;
      chunkIndex: number;
      chunkId?: string;
      rewriteItemId: string;
    }> = [];

    for (const entry of resolved) {
      const before = nextLines.slice(entry.startLine, entry.endLine + 1).join("\n");
      const oldLen = entry.endLine - entry.startLine + 1;
      nextLines.splice(entry.startLine, oldLen, ...entry.rewrittenLines);
      if (entry.chunkIndex >= 0) {
        batchDeltas.push({
          chunkIndex: entry.chunkIndex,
          delta: entry.rewrittenLines.length - oldLen,
        });
      }
      if (before !== entry.rewritten) {
        diffRecords.push({
          before,
          after: entry.rewritten,
          paragraphNumber: entry.startLine + 1,
          chunkIndex: entry.chunkIndex,
          chunkId: entry.chunkIndex >= 0 ? entry.item.chunkId : undefined,
          rewriteItemId: entry.item.id,
        });
      }
    }

    const textAfter = nextLines.join(eol);
    if (textAfter === liveTab.text) {
      markRewriteApplied(
        path,
        resolved.map((r) => r.item.id),
      );
      toast.info(t("reader.rewriteNoChange"));
      return;
    }

    if (activeId) {
      try {
        await api.writeProjectFile(activeId, path, textAfter, liveTab.encoding, liveTab.hadBom);
      } catch (err) {
        toast.error(t("reader.saveFailed"), { description: String(err) });
        return;
      }
    }

    if (batchDeltas.length > 0) {
      adjustChunksBatch(path, batchDeltas, nextLines.length);
    }

    const snapAfter = useReaderChunks.getState().byPath[normalizeReaderPath(path)];

    // Append pendingDiffs in top-to-bottom order so hunk navigation flows naturally.
    const topDown = diffRecords.slice().reverse();
    const baseTs = Date.now();
    for (let i = 0; i < topDown.length; i += 1) {
      const rec = topDown[i];
      const updatedStart =
        rec.chunkIndex >= 0 ? snapAfter?.ranges[rec.chunkIndex]?.startLine : undefined;
      useReader.getState().appendPendingDiff(path, {
        id: `local-rewrite-${baseTs}-${i}-${Math.random().toString(36).slice(2, 5)}`,
        before: rec.before,
        after: rec.after,
        paragraphNumber: updatedStart != null ? updatedStart + 1 : rec.paragraphNumber,
        textBefore: liveTab.text,
        textAfter,
        chunkId: rec.chunkId,
        rewriteItemId: rec.rewriteItemId,
      });
    }

    markRewriteApplied(
      path,
      resolved.map((r) => r.item.id),
    );
    toast.success(t("reader.rewriteAppliedAll", { count: resolved.length }));
  }, [
    tab,
    path,
    rewriteSession,
    applyRewriteItem,
    activeId,
    adjustChunksBatch,
    markRewriteApplied,
    t,
  ]);

  const onLocateChunk = useCallback((chunkId: string) => {
    const root = editorRootRef.current;
    if (!root) return;
    const el = root.querySelector<HTMLElement>(`[data-chunk-id="${CSS.escape(chunkId)}"]`);
    el?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, []);

  const onEditorContextMenu = useCallback(
    (event: ReactMouseEvent<HTMLDivElement>) => {
      const selected = selectedReaderText(event.currentTarget, editorViewRef.current);
      if (!selected || isMedia) return;
      openContextMenu(event, [
        {
          id: "copy-selection",
          label: t("common.copy"),
          onSelect: () =>
            void copyText(selected).then(() => toast.success(t("common.copied"))),
        },
        { type: "separator", id: "rewrite-selection-sep" },
        {
          id: "rewrite-selection",
          label: t("reader.rewriteMode"),
          onSelect: () => startSelectionRewrite("rewrite", selected),
        },
        {
          id: "expand-selection",
          label: t("reader.expandMode"),
          onSelect: () => startSelectionRewrite("expand", selected),
        },
        {
          id: "pipeline-selection",
          label: t("reader.pipelineMode"),
          onSelect: () => startSelectionRewrite("pipeline", selected),
        },
      ]);
    },
    [isMedia, startSelectionRewrite, t],
  );

  const bothPanes = hasFile && (showRewritePane || showTree);

  const editorNode = (
    <div
      ref={editorRootRef}
      className="reader-split-editor"
      style={bothPanes ? { flex: `0 0 ${ratio * 100}%` } : undefined}
      onContextMenu={onEditorContextMenu}
    >
      {tab ? (
        <ReaderFilePane
          tab={tab}
          preview={preview}
          chunked={chunked}
          rewriteRunning={rewriteRunning}
          onRewriteChunk={onRewriteChunk}
        />
      ) : (
        <div className="document-reader is-empty reader-file-pane">
          <p className="document-reader-empty">
            {loadError ? t("fileExplorer.openFailed") : t("rightPanel.readerEmpty")}
          </p>
        </div>
      )}
    </div>
  );

  const rightNode = (
    <div className="reader-split-tree" style={bothPanes ? { flex: "1 1 0" } : undefined}>
      {showRewritePane && rewriteSession && path ? (
        <ReaderRewritePane
          session={rewriteSession}
          concurrency={concurrency}
          onChangeConcurrency={onChangeConcurrency}
          onSelectItem={(itemId) => selectRewriteItem(path, itemId)}
          onLocateChunk={onLocateChunk}
          onApplyItem={(item) => void applyRewriteItem(item)}
          onApplyAll={() => void applyAllCompleted()}
          onRetryItem={(itemId) =>
            retryRewriteItem(
              path,
              itemId,
              selectedRewriteModel
                ? {
                    providerId: selectedRewriteModel.providerId,
                    modelId: selectedRewriteModel.modelId,
                  }
                : undefined,
            )
          }
          onCancelItem={(itemId) => cancelRewriteItem(path, itemId)}
          onCancelAll={() => cancelAllRewrite(path)}
          onUpdateItemText={(itemId, text) => updateRewriteItemText(path, itemId, text)}
          onClose={() => setRewriteView(path, "files")}
        />
      ) : showFindPane ? (
        <div className="reader-search-pane">
          <ReaderFindBar />
        </div>
      ) : (
        <ReaderFileTree activePath={path ?? null} onOpenFile={onOpenFile} />
      )}
    </div>
  );

  return (
    <ReaderEditorViewContext.Provider value={editorViewRef}>
      <div className="reader-workspace-outer">
        <ReaderToolbar
          path={path}
          fileName={fileName}
          tab={tab}
          canBack={canBack}
          canForward={canForward}
          onBack={goBack}
          onForward={goForward}
          preview={preview}
          chunked={chunked}
          isMarkdown={!!isMarkdown}
          isMedia={!!isMedia}
          hasFile={hasFile}
          findOpen={findOpen}
          showTree={showTree}
          rightViewIsTree={rightView === "tree" && !showRewritePane}
          canIndent={canIndent}
        indentTitle={
          hasPendingDiff
            ? t("reader.indentDiffBlocked")
            : !formatEnabled
              ? t("reader.formatDisabled")
              : firstLineIndent && paragraphSpacing
                ? t("reader.indentFirstLineHint")
                : firstLineIndent
                  ? t("reader.formatHintIndent")
                  : t("reader.formatHintSpacing")
        }
          onPreview={() => setPreview(true)}
          onSource={() => {
            setPreview(false);
            if (chunked && path) clearChunkSnapshot(path);
            setChunked(false);
          }}
          onChunked={() => {
            if (!chunked) {
              if (path && tab) resliceChunkSnapshot(path, tab.text, chunkChars);
              setPreview(false);
              setChunked(true);
            } else {
              if (path) clearChunkSnapshot(path);
              setChunked(false);
            }
          }}
          onIndent={onIndent}
          onMore={onMore}
          phoneOpen={phoneOpen}
          canPhone={hasFile && !isMedia}
          onPhone={onPhone}
          onToggleSearch={() => {
            if (path && rewriteVisible) setRewriteView(path, "files");
            toggleSearch();
          }}
          onToggleFileTree={() => {
            if (path && rewriteVisible) {
              setRewriteView(path, "files");
              if (!showTree) toggleFileTree();
              return;
            }
            toggleFileTree();
          }}
          showRewrite={hasFile && !isMedia}
          rewriteMode={rewriteMode}
          rewriteRunning={rewriteRunning}
          rewriteActiveSummary={rewriteActiveSummary}
          rewriteHasSession={rewriteHasSession}
          rewritePaneOpen={showRewritePane}
          selectedChunkCount={selectedChunkCount}
          rewriteModels={rewriteModels}
          rewriteModelKey={selectedRewriteModel?.key ?? ""}
          canRewrite={!!selectedRewriteModel && !!(tab?.text ?? "").trim()}
          rewriteRunTitle={
            selectedRewriteModel ? t("reader.rewriteFullTextHint") : t("reader.noRewriteModel")
          }
          onRewriteMode={setRewriteMode}
          onRewriteModel={setRewriteModelKey}
          autoChunk={autoChunk}
          onToggleAutoChunk={() => {
            void updateSettings({
              rewrite: {
                ...DEFAULT_REWRITE_SETTINGS,
                ...settings?.rewrite,
                auto_chunk: !autoChunk,
              },
            });
          }}
          onRewriteFullText={() => void onRewriteFullText()}
          onOpenRewritePane={path ? () => setRewriteView(path, "rewrite") : undefined}
        />
        <div ref={containerRef} className="reader-workspace">
          {hasFile ? (
            <>
              {editorNode}
              {bothPanes && (
                <div
                  className={`reader-split-divider${resizing ? " is-resizing" : ""}`}
                  role="separator"
                  aria-orientation="vertical"
                  onMouseDown={(e) => {
                    if (e.button !== 0) return;
                    e.preventDefault();
                    setResizing(true);
                  }}
                  onDoubleClick={() => setRatio(DEFAULT_RATIO)}
                />
              )}
              {bothPanes && rightNode}
            </>
          ) : (
            <div className="reader-split-tree reader-split-tree--full">
              {showFindPane ? (
                <div className="reader-search-pane">
                  <ReaderFindBar />
                </div>
              ) : (
                <ReaderFileTree activePath={null} onOpenFile={onOpenFile} />
              )}
            </div>
          )}
        </div>
      </div>
    </ReaderEditorViewContext.Provider>
  );
}
