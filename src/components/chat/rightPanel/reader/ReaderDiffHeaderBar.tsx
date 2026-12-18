import { useTranslation } from "react-i18next";
import { useSession } from "../../../../store/session";
import {
  normalizeReaderPath,
  useReader,
  type ReaderFileTab,
} from "../../../../store/reader";
import { api } from "../../../../api/tauri";
import { rejectAllLocalRewriteDiffs } from "./utils/localRewriteDiff";

interface ReaderDiffHeaderBarProps {
  tab: ReaderFileTab;
  activeIndex: number;
  onNavigate: (direction: -1 | 1) => void;
  onAcceptAll: () => void;
  onRejectAll: () => void;
}

async function resolveDbPath(sessionId: string, path: string): Promise<string> {
  try {
    const rows = await api.listPendingDiffs(sessionId);
    const key = normalizeReaderPath(path);
    return rows.find((r) => normalizeReaderPath(r.path) === key)?.path ?? path;
  } catch {
    return path;
  }
}

export function ReaderDiffHeaderBar({
  tab,
  activeIndex,
  onNavigate,
  onAcceptAll,
  onRejectAll,
}: ReaderDiffHeaderBarProps) {
  const { t } = useTranslation();
  const sessionId = useSession((s) => s.activeId);
  const confirmAllDiffs = useReader((s) => s.confirmAllDiffs);
  const rejectAllDiffs = useReader((s) => s.rejectAllDiffs);

  const hunkTotal = tab.pendingDiffs.length;

  // -1 is the "not jumped yet" slot, displayed as 0. Clamping it up to 0 made a
  // single hunk read 1/1 with both arrows disabled, so it could not be reached.
  const safeIndex =
    hunkTotal > 0 ? Math.min(Math.max(activeIndex, -1), hunkTotal - 1) : -1;

  const hasLocalOnly = tab.pendingDiffs.some((d) => d.id.startsWith("local-rewrite-"));

  const handleAcceptAll = async () => {
    if (hasLocalOnly) {
      confirmAllDiffs(tab.path);
      onAcceptAll();
      return;
    }
    if (!sessionId) return;
    try {
      const dbPath = await resolveDbPath(sessionId, tab.path);
      await api.confirmAllPendingDiffs(sessionId, dbPath, true);
      confirmAllDiffs(tab.path);
      onAcceptAll();
    } catch {
      /* keep UI pending on failure */
    }
  };

  const handleRejectAll = async () => {
    if (hasLocalOnly) {
      const result = rejectAllLocalRewriteDiffs(tab.path);
      if (result && sessionId) {
        try {
          await api.writeProjectFile(
            sessionId,
            tab.path,
            result.revertText,
            tab.encoding,
            tab.hadBom,
          );
        } catch {
          /* keep UI updated */
        }
      }
      onRejectAll();
      return;
    }
    if (!sessionId) return;
    try {
      const dbPath = await resolveDbPath(sessionId, tab.path);
      const revert = await api.confirmAllPendingDiffs(sessionId, dbPath, false);
      if (!revert) return;
      const result = rejectAllDiffs(tab.path);
      if (result?.revertText !== revert.text) {
        useReader.getState().updateTabText(tab.path, revert.text, { dirty: false });
      }
      onRejectAll();
    } catch {
      /* keep UI pending on failure */
    }
  };

  if (hunkTotal === 0) return null;

  return (
    <div className="reader-diff-header-bar">
      <div className="reader-diff-actionbar-nav">
        <button
          type="button"
          className="reader-diff-actionbar-arrow"
          disabled={safeIndex <= 0}
          aria-label={t("reader.diffPrevHunk")}
          onClick={() => onNavigate(-1)}
        >
          {"\u2190"}
        </button>
        <span className="reader-diff-actionbar-count">
          {t("reader.diffHunkCount", { current: safeIndex + 1, total: hunkTotal })}
        </span>
        <button
          type="button"
          className="reader-diff-actionbar-arrow"
          disabled={safeIndex >= hunkTotal - 1}
          aria-label={t("reader.diffNextHunk")}
          onClick={() => onNavigate(1)}
        >
          {"\u2192"}
        </button>
      </div>
      <button
        type="button"
        className="reader-diff-actionbar-btn undo"
        onClick={() => void handleRejectAll()}
      >
        {t("reader.diffRejectAll")}
      </button>
      <button
        type="button"
        className="reader-diff-actionbar-btn keep"
        onClick={() => void handleAcceptAll()}
      >
        {t("reader.diffAcceptAll")}
      </button>
    </div>
  );
}
