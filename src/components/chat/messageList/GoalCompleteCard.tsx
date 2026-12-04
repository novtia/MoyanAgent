import { useTranslation } from "react-i18next";
import type { ToolBlock } from "./registry";

function extractSummary(block: ToolBlock): string {
  const input = block.input as { summary?: unknown } | null | undefined;
  if (typeof input?.summary === "string" && input.summary.trim()) {
    return input.summary.trim();
  }
  const output = block.output as { summary?: unknown } | null | undefined;
  if (typeof output?.summary === "string" && output.summary.trim()) {
    return output.summary.trim();
  }
  return "";
}

export function GoalCompleteCard({ block }: { block: ToolBlock }) {
  const { t } = useTranslation();
  const summary = extractSummary(block);
  return (
    <div className="goal-complete-card" role="status">
      <span className="goal-complete-icon" aria-hidden>
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.2"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          <path d="M20 6 9 17l-5-5" />
        </svg>
      </span>
      <div className="goal-complete-body">
        <span className="goal-complete-title">{t("goal.completedTitle")}</span>
        {summary && <span className="goal-complete-summary">{summary}</span>}
      </div>
    </div>
  );
}
