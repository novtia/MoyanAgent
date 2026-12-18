import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../../../../../api/tauri";
import { countWords } from "../../../../../store/reader";
import type {
  RewriteItem,
  RewriteSession,
} from "../../../../../store/readerRewrite";
import { copyText } from "../../../../../utils/clipboard";
import type { InlineWordDiffResult } from "../../../../../utils/inlineDiff";
import { ThinkingBlock } from "../../../messageList/ThinkingBlock";
import { toast } from "../../../../ui/Toast";

type DetailTab = "result" | "diff" | "source";

const CONCURRENCY_OPTIONS = [1, 2, 3, 4, 6, 8];

function formatDeltaPct(before: number, after: number): string | null {
  if (before <= 0 || after <= 0) return null;
  const pct = Math.round(((after - before) / before) * 100);
  if (pct === 0) return "0%";
  return pct > 0 ? `+${pct}%` : `${pct}%`;
}

function renderInlineDiffNodes(text: string, diff: InlineWordDiffResult) {
  const added = diff.added.slice().sort((a, b) => a.from - b.from);
  const removedByPos = new Map<number, string[]>();
  for (const r of diff.removed) {
    const list = removedByPos.get(r.pos);
    if (list) list.push(r.text);
    else removedByPos.set(r.pos, [r.text]);
  }

  const cuts = new Set<number>([0, text.length]);
  for (const a of added) {
    cuts.add(Math.max(0, Math.min(text.length, a.from)));
    cuts.add(Math.max(0, Math.min(text.length, a.to)));
  }
  for (const pos of removedByPos.keys()) {
    cuts.add(Math.max(0, Math.min(text.length, pos)));
  }
  const points = Array.from(cuts).sort((a, b) => a - b);

  const nodes: React.ReactNode[] = [];
  let keySeq = 0;

  for (let i = 0; i < points.length; i += 1) {
    const pos = points[i];
    const rems = removedByPos.get(pos);
    if (rems) {
      for (const rm of rems) {
        nodes.push(
          <del key={`r-${keySeq++}`} className="reader-rw-diff-del">
            {rm}
          </del>,
        );
      }
    }
    if (i + 1 >= points.length) break;
    const nextPos = points[i + 1];
    if (nextPos <= pos) continue;
    const slice = text.slice(pos, nextPos);
    const isAdded = added.some((a) => pos >= a.from && nextPos <= a.to);
    if (isAdded) {
      nodes.push(
        <ins key={`a-${keySeq++}`} className="reader-rw-diff-add">
          {slice}
        </ins>,
      );
    } else {
      nodes.push(<span key={`t-${keySeq++}`}>{slice}</span>);
    }
  }
  return nodes;
}

export interface ReaderRewritePaneProps {
  session: RewriteSession;
  concurrency: number;
  onChangeConcurrency: (value: number) => void;
  onSelectItem: (itemId: string) => void;
  onLocateChunk?: (chunkId: string) => void;
  onApplyItem: (item: RewriteItem) => void;
  onApplyAll: () => void;
  onRetryItem: (itemId: string) => void;
  onCancelItem: (itemId: string) => void;
  onCancelAll: () => void;
  onUpdateItemText: (itemId: string, text: string) => void;
  onClose: () => void;
}

export function ReaderRewritePane({
  session,
  concurrency,
  onChangeConcurrency,
  onSelectItem,
  onLocateChunk,
  onApplyItem,
  onApplyAll,
  onRetryItem,
  onCancelItem,
  onCancelAll,
  onUpdateItemText,
  onClose,
}: ReaderRewritePaneProps) {
  const { t } = useTranslation();
  const [detailTab, setDetailTab] = useState<DetailTab>("result");
  const [previewAll, setPreviewAll] = useState(false);
  const [editing, setEditing] = useState(false);
  const [diffResult, setDiffResult] = useState<{
    key: string;
    diff: InlineWordDiffResult;
  } | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const pillsRef = useRef<HTMLDivElement | null>(null);

  const scrollPillsBy = (delta: number) => {
    const el = pillsRef.current;
    if (!el) return;
    el.scrollBy({ left: delta, behavior: "smooth" });
  };

  const hasMultiItems = session.items.length > 1;
  useEffect(() => {
    const el = pillsRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (el.scrollWidth <= el.clientWidth) return;
      if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
        e.preventDefault();
        el.scrollLeft += e.deltaY;
      }
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [hasMultiItems]);

  const items = session.items;
  const activeItem =
    items.find((it) => it.id === session.selectedId) ?? items[0] ?? null;

  const stats = useMemo(() => {
    let running = 0;
    let queued = 0;
    let done = 0;
    let applied = 0;
    let error = 0;
    let applicable = 0;
    for (const it of items) {
      if (it.status === "running") running += 1;
      else if (it.status === "queued") queued += 1;
      else if (it.status === "done") {
        done += 1;
        if (it.applied) applied += 1;
        else if (it.text.trim()) applicable += 1;
      } else if (it.status === "error") error += 1;
    }
    return {
      total: items.length,
      running,
      queued,
      done,
      applied,
      error,
      applicable,
      active: running + queued > 0,
      finished: done + error,
    };
  }, [items]);

  // Reset edit mode when switching active item
  useEffect(() => {
    setEditing(false);
  }, [activeItem?.id]);

  // Auto-scroll active streaming item
  useEffect(() => {
    if (previewAll || detailTab !== "result" || editing) return;
    if (!activeItem || activeItem.status !== "running") return;
    const el = bodyRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [activeItem?.text, activeItem?.status, previewAll, detailTab, editing]);

  // Compute inline word diff when viewing the Diff tab
  useEffect(() => {
    if (detailTab !== "diff" || !activeItem || !activeItem.text.trim()) return;
    const key = `${activeItem.id}:${activeItem.sourceText.length}:${activeItem.text.length}`;
    if (diffResult?.key === key) return;
    let cancelled = false;
    void api
      .computeInlineWordDiff(activeItem.sourceText, activeItem.text)
      .then((diff) => {
        if (!cancelled) setDiffResult({ key, diff });
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [detailTab, activeItem, diffResult?.key]);

  const modeLabel =
    session.mode === "expand"
      ? t("reader.expandMode")
      : session.mode === "pipeline"
        ? t("reader.pipelineMode")
        : t("reader.rewriteMode");

  const progressPct =
    stats.total > 0 ? Math.round((stats.finished / stats.total) * 100) : 0;

  const allCompletedText = useMemo(
    () =>
      items
        .filter((it) => it.status === "done" && it.text.trim())
        .map((it) => it.text.trim())
        .join("\n\n"),
    [items],
  );

  const activeDiffKey = activeItem
    ? `${activeItem.id}:${activeItem.sourceText.length}:${activeItem.text.length}`
    : "";
  const activeDiff =
    diffResult && diffResult.key === activeDiffKey ? diffResult.diff : null;

  const sourceChars = activeItem ? countWords(activeItem.sourceText) : 0;
  const resultChars = activeItem ? countWords(activeItem.text) : 0;
  const deltaPct = formatDeltaPct(sourceChars, resultChars);

  return (
    <div className="reader-rewrite-pane">
      {/* Top Studio Header */}
      <div className="reader-rewrite-head">
        <div className="reader-rewrite-head-left">
          <span className="reader-rw-mode-badge">{modeLabel}</span>
          <span className="reader-rewrite-progress">
            {stats.active
              ? t("reader.rewriteBatchProgress", {
                  done: stats.done,
                  total: stats.total,
                  running: stats.running,
                })
              : stats.error > 0
                ? t("reader.rewriteBatchPartial", {
                    done: stats.done,
                    error: stats.error,
                    total: stats.total,
                  })
                : t("reader.rewriteBatchDone", {
                    done: stats.done,
                    total: stats.total,
                  })}
          </span>
        </div>

        <div className="reader-rewrite-head-actions">
          <label
            className="reader-rw-concurrency"
            title={t("reader.rewriteConcurrencyHint")}
          >
            <span>{t("reader.rewriteConcurrency")}</span>
            <select
              value={concurrency}
              onChange={(e) => onChangeConcurrency(Number(e.target.value))}
            >
              {CONCURRENCY_OPTIONS.map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
          </label>

          {stats.active && (
            <button
              type="button"
              className="reader-rw-btn reader-rw-btn--danger"
              onClick={onCancelAll}
            >
              {t("reader.stopAll")}
            </button>
          )}

          {stats.applicable > 0 && (
            <button
              type="button"
              className="reader-rw-btn reader-rw-btn--primary"
              onClick={onApplyAll}
            >
              {stats.total > 1
                ? t("reader.rewriteApplyAll", { count: stats.applicable })
                : t("reader.rewriteApply")}
            </button>
          )}

          <button
            type="button"
            className="reader-rw-btn"
            disabled={!allCompletedText}
            onClick={() => {
              void copyText(allCompletedText).then(() =>
                toast.success(t("reader.rewriteCopied")),
              );
            }}
          >
            {stats.total > 1 ? t("reader.rewriteCopyAll") : t("reader.rewriteCopy")}
          </button>

          <button
            type="button"
            className="reader-rw-close"
            title={t("reader.rewriteClosePane")}
            onClick={onClose}
            aria-label={t("reader.rewriteClosePane")}
          >
            ×
          </button>
        </div>
      </div>

      {/* Slim Batch Progress Bar */}
      {stats.total > 0 && (stats.active || stats.finished < stats.total) && (
        <div className="reader-rw-progress-track" aria-hidden>
          <div
            className={`reader-rw-progress-fill${stats.active ? " is-active" : ""}`}
            style={{ width: `${Math.max(stats.active ? 6 : 0, progressPct)}%` }}
          />
        </div>
      )}

      {/* Group Navigator Strip (multi-item sessions) */}
      {items.length > 1 && (
        <div className="reader-rw-strip">
          <button
            type="button"
            className="reader-rw-scroll-btn"
            aria-label="Scroll left"
            onClick={() => scrollPillsBy(-180)}
          >
            ‹
          </button>
          <div
            ref={pillsRef}
            className="reader-rw-pills"
            role="tablist"
          >
            {items.map((item) => {
              const selected = !previewAll && activeItem?.id === item.id;
              const statusCls =
                item.status === "done" && item.applied
                  ? "is-applied"
                  : `is-${item.status}`;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  className={`reader-rw-pill ${statusCls}${selected ? " is-selected" : ""}`}
                  title={item.label}
                  onClick={(e) => {
                    setPreviewAll(false);
                    onSelectItem(item.id);
                    e.currentTarget.scrollIntoView({
                      inline: "nearest",
                      block: "nearest",
                      behavior: "smooth",
                    });
                    if (item.chunkId) onLocateChunk?.(item.chunkId);
                  }}
                >
                  <span className="reader-rw-pill-dot" aria-hidden />
                  <span className="reader-rw-pill-text">{item.shortLabel}</span>
                </button>
              );
            })}
          </div>
          <button
            type="button"
            className="reader-rw-scroll-btn"
            aria-label="Scroll right"
            onClick={() => scrollPillsBy(180)}
          >
            ›
          </button>
          <div className="reader-rw-strip-toggle">
            <button
              type="button"
              className={!previewAll ? "is-active" : ""}
              onClick={() => setPreviewAll(false)}
            >
              {t("reader.rewriteViewSingle")}
            </button>
            <button
              type="button"
              className={previewAll ? "is-active" : ""}
              onClick={() => setPreviewAll(true)}
            >
              {t("reader.rewriteViewAll")}
            </button>
          </div>
        </div>
      )}

      {/* Main Content Area */}
      {previewAll && items.length > 1 ? (
        <div ref={bodyRef} className="reader-rw-all-body">
          {items.map((item) => (
            <section
              key={item.id}
              className={`reader-rw-all-card is-${item.status}`}
            >
              <div className="reader-rw-all-card-head">
                <button
                  type="button"
                  className="reader-rw-all-card-title"
                  onClick={() => {
                    setPreviewAll(false);
                    onSelectItem(item.id);
                    if (item.chunkId) onLocateChunk?.(item.chunkId);
                  }}
                >
                  {item.label}
                </button>
                <div className="reader-rw-all-card-actions">
                  {item.status === "done" && (
                    <button
                      type="button"
                      className={`reader-rw-mini-btn${item.applied ? " is-applied" : " is-accent"}`}
                      onClick={() => onApplyItem(item)}
                    >
                      {item.applied
                        ? t("reader.rewriteStatusApplied")
                        : t("reader.rewriteApply")}
                    </button>
                  )}
                  {(item.status === "error" ||
                    item.status === "cancelled" ||
                    item.status === "done") && (
                    <button
                      type="button"
                      className="reader-rw-mini-btn"
                      onClick={() => onRetryItem(item.id)}
                    >
                      {t("reader.rewriteRetry")}
                    </button>
                  )}
                </div>
              </div>
              {item.error && (
                <div className="reader-rewrite-error">{item.error}</div>
              )}
              <div className="reader-rw-prose">
                {item.text ? (
                  item.text
                    .split(/\n+/)
                    .filter(Boolean)
                    .map((para, idx) => <p key={idx}>{para}</p>)
                ) : (
                  <p className="reader-rw-placeholder">
                    {item.status === "running"
                      ? t("reader.rewriteStatusRunning")
                      : item.status === "queued"
                        ? t("reader.rewriteStatusQueued")
                        : t("reader.rewritePlaceholder")}
                  </p>
                )}
              </div>
            </section>
          ))}
        </div>
      ) : activeItem ? (
        <>
          {/* Active Item Sub-Header */}
          <div className="reader-rw-item-bar">
            <div className="reader-rw-item-meta">
              <button
                type="button"
                className="reader-rw-item-label"
                disabled={!activeItem.chunkId}
                onClick={() => {
                  if (activeItem.chunkId) onLocateChunk?.(activeItem.chunkId);
                }}
                title={activeItem.label}
              >
                {activeItem.label}
              </button>
              <span className="reader-rw-word-stats">
                {t("reader.rewriteWordStats", {
                  before: sourceChars,
                  after: resultChars,
                })}
                {deltaPct && (
                  <span
                    className={`reader-rw-delta${resultChars > sourceChars ? " is-up" : resultChars < sourceChars ? " is-down" : ""}`}
                  >
                    {deltaPct}
                  </span>
                )}
              </span>
            </div>

            <div className="reader-rw-item-controls">
              <div className="reader-rw-tabs" role="tablist">
                {(
                  [
                    ["result", t("reader.rewriteTabResult")],
                    ["diff", t("reader.rewriteTabDiff")],
                    ["source", t("reader.rewriteTabSource")],
                  ] as const
                ).map(([tabId, label]) => (
                  <button
                    key={tabId}
                    type="button"
                    role="tab"
                    aria-selected={detailTab === tabId}
                    className={detailTab === tabId ? "is-active" : ""}
                    onClick={() => {
                      setDetailTab(tabId);
                      if (tabId !== "result") setEditing(false);
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>

              <div className="reader-rw-item-actions">
                {detailTab === "result" &&
                  activeItem.status === "done" &&
                  activeItem.text.trim() && (
                    <button
                      type="button"
                      className={`reader-rw-mini-btn${editing ? " is-active" : ""}`}
                      onClick={() => setEditing((v) => !v)}
                    >
                      {editing ? t("reader.rewriteDoneEdit") : t("reader.rewriteEdit")}
                    </button>
                  )}

                {activeItem.status === "running" ||
                activeItem.status === "queued" ? (
                  <button
                    type="button"
                    className="reader-rw-mini-btn is-danger"
                    onClick={() => onCancelItem(activeItem.id)}
                  >
                    {t("reader.stopRewrite")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="reader-rw-mini-btn"
                    onClick={() => onRetryItem(activeItem.id)}
                  >
                    {t("reader.rewriteRetry")}
                  </button>
                )}

                <button
                  type="button"
                  className="reader-rw-mini-btn"
                  disabled={!activeItem.text}
                  onClick={() => {
                    void copyText(activeItem.text).then(() =>
                      toast.success(t("reader.rewriteCopied")),
                    );
                  }}
                >
                  {t("common.copy")}
                </button>

                <button
                  type="button"
                  className={`reader-rw-mini-btn${activeItem.applied ? " is-applied" : " is-accent"}`}
                  disabled={
                    activeItem.status === "running" ||
                    activeItem.status === "queued" ||
                    !activeItem.text.trim()
                  }
                  onClick={() => onApplyItem(activeItem)}
                >
                  {activeItem.applied
                    ? t("reader.rewriteStatusApplied")
                    : t("reader.rewriteApply")}
                </button>
              </div>
            </div>
          </div>

          {activeItem.error && (
            <div className="reader-rewrite-error">
              <span>{activeItem.error}</span>
              <button
                type="button"
                className="reader-rw-mini-btn"
                onClick={() => onRetryItem(activeItem.id)}
              >
                {t("reader.rewriteRetry")}
              </button>
            </div>
          )}

          {detailTab === "result" && activeItem.thinking && (
            <ThinkingBlock
              content={activeItem.thinking}
              streaming={activeItem.status === "running"}
            />
          )}

          <div ref={bodyRef} className="reader-rewrite-body">
            {detailTab === "result" ? (
              editing ? (
                <textarea
                  className="reader-rw-textarea"
                  value={activeItem.text}
                  spellCheck={false}
                  onChange={(e) =>
                    onUpdateItemText(activeItem.id, e.target.value)
                  }
                />
              ) : activeItem.text ? (
                <div className="reader-rw-prose">
                  {activeItem.text
                    .split(/\n+/)
                    .filter(Boolean)
                    .map((para, idx) => (
                      <p key={idx}>{para}</p>
                    ))}
                </div>
              ) : (
                <div className="reader-rw-empty">
                  {activeItem.status === "running"
                    ? activeItem.total > 1
                      ? t("reader.rewriteProgress", {
                          stage:
                            activeItem.stage === "expand"
                              ? t("reader.expandMode")
                              : t("reader.rewriteMode"),
                          index: activeItem.index,
                          total: activeItem.total,
                        })
                      : t("reader.rewriteWorking")
                    : activeItem.status === "queued"
                      ? t("reader.rewriteStatusQueued")
                      : activeItem.status === "cancelled"
                        ? t("reader.rewriteStopped")
                        : t("reader.rewritePlaceholder")}
                </div>
              )
            ) : detailTab === "diff" ? (
              activeItem.text.trim() ? (
                <div className="reader-rw-prose reader-rw-diff-view">
                  {activeDiff
                    ? renderInlineDiffNodes(activeItem.text, activeDiff)
                    : activeItem.text}
                </div>
              ) : (
                <div className="reader-rw-empty">
                  {t("reader.rewritePlaceholder")}
                </div>
              )
            ) : (
              <div className="reader-rw-prose reader-rw-source-view">
                {activeItem.sourceText
                  .split(/\n+/)
                  .filter(Boolean)
                  .map((para, idx) => (
                    <p key={idx}>{para}</p>
                  ))}
              </div>
            )}
          </div>
        </>
      ) : null}
    </div>
  );
}
