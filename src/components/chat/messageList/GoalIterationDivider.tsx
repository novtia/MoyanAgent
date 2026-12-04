import { useTranslation } from "react-i18next";

export function GoalIterationDivider({
  iteration,
  maxIterations,
}: {
  iteration: number;
  maxIterations?: number | null;
}) {
  const { t } = useTranslation();
  const label =
    maxIterations != null && maxIterations > 0
      ? t("goal.iterationCapped", { n: iteration, max: maxIterations })
      : t("goal.iterationInfinite", { n: iteration });

  return (
    <div
      className="agent-stage-divider goal-iteration-divider"
      role="separator"
      aria-label={label}
    >
      <span className="agent-stage-line" />
      <span className="agent-stage-chip goal-iteration-chip">
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden
        >
          <circle cx="12" cy="12" r="9" />
          <circle cx="12" cy="12" r="5" />
          <circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none" />
        </svg>
        <span className="agent-stage-name">{label}</span>
        <span className="agent-stage-tag">{t("goal.tag")}</span>
      </span>
      <span className="agent-stage-line" />
    </div>
  );
}
