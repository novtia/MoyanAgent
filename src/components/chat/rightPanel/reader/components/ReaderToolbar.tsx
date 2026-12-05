import type { MouseEvent as ReactMouseEvent } from "react";
import { useTranslation } from "react-i18next";
import type { ReaderFileTab } from "../../../../../store/reader";
import type { RewriteMode } from "../../../../../store/readerRewrite";
import {
  BackIcon,
  EyeIcon,
  FilesIcon,
  ForwardIcon,
  IndentIcon,
  MoreIcon,
  PhoneIcon,
  SearchIcon,
  SourceIcon,
  SplitParagraphsIcon,
} from "../icons";

export interface ReaderToolbarProps {
  path: string | null | undefined;
  fileName: string;
  tab: ReaderFileTab | null;
  canBack: boolean;
  canForward: boolean;
  onBack: () => void;
  onForward: () => void;
  preview: boolean;
  chunked: boolean;
  isMarkdown: boolean;
  /** Media tabs hide Preview/Source and disable file-scoped find. */
  isMedia: boolean;
  hasFile: boolean;
  findOpen: boolean;
  showTree: boolean;
  rightViewIsTree: boolean;
  canIndent: boolean;
  indentTitle: string;
  onPreview: () => void;
  onSource: () => void;
  onChunked: () => void;
  onIndent: (e: ReactMouseEvent) => void;
  onMore: (e: ReactMouseEvent) => void;
  phoneOpen: boolean;
  canPhone: boolean;
  onPhone: () => void;
  onToggleSearch: () => void;
  onToggleFileTree: () => void;
  showRewrite: boolean;
  rewriteMode: RewriteMode;
  rewriteRunning: boolean;
  rewriteActiveSummary?: string;
  rewriteHasSession?: boolean;
  rewritePaneOpen?: boolean;
  selectedChunkCount?: number;
  rewriteModels: { key: string; name: string }[];
  rewriteModelKey: string;
  canRewrite: boolean;
  rewriteRunTitle: string;
  autoChunk: boolean;
  onToggleAutoChunk: () => void;
  onRewriteMode: (mode: RewriteMode) => void;
  onRewriteModel: (key: string) => void;
  onRewriteFullText: () => void;
  onOpenRewritePane?: () => void;
}

export function ReaderToolbar({
  path,
  fileName,
  tab,
  canBack,
  canForward,
  onBack,
  onForward,
  preview,
  chunked,
  isMarkdown,
  isMedia,
  hasFile,
  findOpen,
  showTree,
  rightViewIsTree,
  canIndent,
  indentTitle,
  onPreview,
  onSource,
  onChunked,
  onIndent,
  onMore,
  phoneOpen,
  canPhone,
  onPhone,
  onToggleSearch,
  onToggleFileTree,
  showRewrite,
  rewriteMode,
  rewriteRunning,
  rewriteActiveSummary,
  rewriteHasSession,
  rewritePaneOpen,
  selectedChunkCount = 0,
  rewriteModels,
  rewriteModelKey,
  canRewrite,
  rewriteRunTitle,
  autoChunk,
  onToggleAutoChunk,
  onRewriteMode,
  onRewriteModel,
  onRewriteFullText,
  onOpenRewritePane,
}: ReaderToolbarProps) {
  const { t } = useTranslation();

  const rewriteBar = showRewrite ? (
    <div className="reader-rewrite-bar">
      <div className="reader-mode-switch" role="radiogroup" aria-label={t("reader.rewriteMode")}>
        {(
          [
            ["rewrite", t("reader.rewriteMode")],
            ["expand", t("reader.expandMode")],
            ["pipeline", t("reader.pipelineMode")],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="radio"
            aria-checked={rewriteMode === id}
            className={rewriteMode === id ? "is-active" : ""}
            disabled={rewriteRunning}
            onClick={() => onRewriteMode(id)}
          >
            {label}
          </button>
        ))}
      </div>
      {rewriteModels.length > 1 && (
        <select
          className="reader-rewrite-model"
          value={rewriteModelKey}
          disabled={rewriteRunning}
          title={rewriteModels.find((model) => model.key === rewriteModelKey)?.name}
          onChange={(e) => onRewriteModel(e.target.value)}
        >
          {rewriteModels.map((model) => (
            <option key={model.key} value={model.key}>
              {model.name}
            </option>
          ))}
        </select>
      )}
      <button
        type="button"
        role="switch"
        aria-checked={autoChunk}
        className={`reader-chunk-switch${autoChunk ? " is-on" : ""}`}
        title={t("reader.autoChunkHint")}
        disabled={rewriteRunning}
        onClick={onToggleAutoChunk}
      >
        <span className="reader-chunk-switch-label">{t("reader.autoChunk")}</span>
        <span className="reader-chunk-switch-track" aria-hidden>
          <span className="reader-chunk-switch-thumb" />
        </span>
      </button>
      <button
        type="button"
        className={`reader-rewrite-run${rewriteRunning ? " is-running" : " is-primary"}`}
        title={rewriteRunTitle}
        disabled={!rewriteRunning && !canRewrite}
        onClick={onRewriteFullText}
      >
        {rewriteRunning
          ? rewriteActiveSummary
            ? `${t("reader.stopRewrite")} (${rewriteActiveSummary})`
            : t("reader.stopRewrite")
          : selectedChunkCount > 0
            ? t("reader.rewriteSelectedChunks", { count: selectedChunkCount })
            : t("reader.rewriteFullText")}
      </button>
      {rewriteHasSession && !rewritePaneOpen && onOpenRewritePane && (
        <button
          type="button"
          className="reader-rewrite-run"
          onClick={onOpenRewritePane}
        >
          {t("reader.openRewritePane")}
        </button>
      )}
    </div>
  ) : null;

  return (
    <div className="reader-toolbar-stack">
    <div className="reader-toolbar">
      <div className="reader-toolbar-nav">
        <button
          type="button"
          className="reader-toolbar-btn"
          title={t("reader.back")}
          disabled={!canBack}
          onClick={onBack}
        >
          <BackIcon />
        </button>
        <button
          type="button"
          className="reader-toolbar-btn"
          title={t("reader.forward")}
          disabled={!canForward}
          onClick={onForward}
        >
          <ForwardIcon />
        </button>
      </div>
      <div className="reader-toolbar-title" title={path ?? undefined}>
        <span className="reader-toolbar-name">{fileName || t("rightPanel.readerTab")}</span>
        {!isMedia && tab != null && (
          <span className="reader-toolbar-chars">
            · {t("rightPanel.readerChars", { count: tab.chars ?? 0 })}
          </span>
        )}
        {tab?.dirty && <span className="reader-tab-dirty" title={t("reader.saveHint")} />}
        {tab?.saveError && <span className="reader-tab-error" title={t("reader.saveFailed")} />}
      </div>
      <div className="reader-toolbar-actions">
        {!isMedia && (
          <>
            <button
              type="button"
              className={`reader-toolbar-btn${preview && isMarkdown ? " is-active" : ""}`}
              title={t("reader.preview")}
              disabled={!isMarkdown}
              onClick={onPreview}
            >
              <EyeIcon />
            </button>
            <button
              type="button"
              className={`reader-toolbar-btn${!preview && !chunked ? " is-active" : ""}`}
              title={t("reader.source")}
              disabled={!hasFile}
              onClick={onSource}
            >
              <SourceIcon />
            </button>
            <button
              type="button"
              className={`reader-toolbar-btn${chunked && !preview ? " is-active" : ""}`}
              title={t("reader.chunkedView")}
              aria-pressed={chunked && !preview}
              disabled={!hasFile}
              onClick={onChunked}
            >
              <SplitParagraphsIcon />
            </button>
            <button
              type="button"
              className={`reader-toolbar-btn${phoneOpen ? " is-active" : ""}`}
              title={t("reader.phone")}
              aria-pressed={phoneOpen}
              disabled={!canPhone}
              onClick={onPhone}
            >
              <PhoneIcon />
            </button>
          </>
        )}
        {!isMedia && (
          <button
            type="button"
            className="reader-toolbar-btn"
            title={indentTitle}
            aria-label={t("reader.format")}
            disabled={!canIndent}
            onClick={onIndent}
          >
            <IndentIcon />
          </button>
        )}
        <button
          type="button"
          className="reader-toolbar-btn"
          title={t("reader.more")}
          disabled={!hasFile}
          onClick={onMore}
        >
          <MoreIcon />
        </button>
        <span className="reader-toolbar-sep" aria-hidden />
        <button
          type="button"
          className={`reader-toolbar-btn${findOpen ? " is-active" : ""}`}
          title={isMedia ? t("reader.mediaFindDisabled") : t("reader.search")}
          aria-pressed={findOpen}
          disabled={isMedia}
          onClick={onToggleSearch}
        >
          <SearchIcon />
        </button>
        <button
          type="button"
          className={`reader-toolbar-btn${showTree && rightViewIsTree ? " is-active" : ""}`}
          title={showTree && rightViewIsTree ? t("reader.hideFiles") : t("reader.showFiles")}
          aria-pressed={showTree && rightViewIsTree}
          onClick={onToggleFileTree}
        >
          <FilesIcon />
        </button>
      </div>
    </div>
    {rewriteBar}
    </div>
  );
}
