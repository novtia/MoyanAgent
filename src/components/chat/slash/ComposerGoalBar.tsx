import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSession } from "../../../store/session";
import {
  parseGoalPrefix,
  rewriteGoalHeader,
  stripGoalHeader,
} from "./commands";

/**
 * Compact control strip rendered inside Composer whenever the current prompt
 * starts with `/goal`. Lets the user toggle between infinite iterations (`∞`)
 * and a custom numeric limit while keeping the prompt text in sync.
 *
 * Isolated leaf component so typing in the editor does not re-render `Composer`.
 */
export function ComposerGoalBar() {
  const { t } = useTranslation();
  const prompt = useSession((s) => s.composer.prompt);
  const setPrompt = useSession((s) => s.setPrompt);
  const parsed = parseGoalPrefix(prompt);

  const [customInput, setCustomInput] = useState<string>(
    parsed?.maxIterations != null ? String(parsed.maxIterations) : "",
  );

  useEffect(() => {
    const next = parsed?.maxIterations != null ? String(parsed.maxIterations) : "";
    setCustomInput((prev) => (prev === next ? prev : next));
  }, [parsed?.maxIterations]);

  if (!parsed) return null;

  const isInfinite = parsed.maxIterations === null && parsed.error !== "invalid_count";

  const applyInfinite = () => {
    setCustomInput("");
    setPrompt(rewriteGoalHeader(prompt, null));
  };

  const onCountChange = (raw: string) => {
    const digits = raw.replace(/\D/g, "").slice(0, 4);
    setCustomInput(digits);
    if (!digits) {
      setPrompt(rewriteGoalHeader(prompt, null));
      return;
    }
    const n = Number.parseInt(digits, 10);
    if (Number.isFinite(n) && n >= 1) {
      setPrompt(rewriteGoalHeader(prompt, n));
    }
  };

  const clearGoal = () => {
    setPrompt(stripGoalHeader(prompt));
  };

  return (
    <div className="composer-goal-bar" role="region" aria-label={t("slash.goalBarLabel")}>
      <div className="composer-goal-bar-left">
        <span className="composer-goal-badge">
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
          <span>{t("slash.goalBarTitle")}</span>
        </span>
        {parsed.error === "invalid_count" && (
          <span className="composer-goal-error">{t("slash.goalInvalidCount")}</span>
        )}
      </div>

      <div className="composer-goal-bar-controls">
        <button
          type="button"
          className={`composer-goal-chip ${isInfinite ? "active" : ""}`}
          onClick={applyInfinite}
          title={t("slash.goalInfiniteHint")}
        >
          ∞ {t("slash.goalInfinite")}
        </button>

        <label className="composer-goal-count-wrap" title={t("slash.goalCustomHint")}>
          <span className="composer-goal-count-label">{t("slash.goalMaxLabel")}</span>
          <input
            type="text"
            inputMode="numeric"
            className="field-input field-input--bare composer-goal-count-input"
            value={customInput}
            placeholder="∞"
            aria-label={t("slash.goalMaxLabel")}
            onChange={(e) => onCountChange(e.target.value)}
          />
          <span className="composer-goal-count-unit">{t("slash.goalUnit")}</span>
        </label>

        <button
          type="button"
          className="composer-goal-close"
          onClick={clearGoal}
          title={t("slash.goalExit")}
          aria-label={t("slash.goalExit")}
        >
          ×
        </button>
      </div>
    </div>
  );
}
