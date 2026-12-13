import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useSession } from "../../../store/session";
import { parseDraftNsfwCommand } from "./commands";

export interface ComposerNsfwBarProps {
  onFocusEditor?: () => void;
}

/**
 * Status & quick-action strip rendered inside Composer whenever `/NSFW`
 * file-reading input mode is active on the session or recognized in the draft.
 *
 * Isolated leaf component so typing in the editor does not re-render `Composer`.
 */
export function ComposerNsfwBar({ onFocusEditor }: ComposerNsfwBarProps) {
  const { t } = useTranslation();
  const prompt = useSession((s) => s.composer.prompt);
  const setPrompt = useSession((s) => s.setPrompt);
  const sessionNsfwOn = useSession((s) =>
    Boolean(s.active?.session.llm_params?.nsfw_input_mode),
  );
  const hasSession = useSession((s) => Boolean(s.active?.session.id));
  const setSessionNsfwMode = useSession((s) => s.setSessionNsfwMode);

  const draftCmd = useMemo(() => parseDraftNsfwCommand(prompt), [prompt]);
  const effectiveNsfwOn =
    draftCmd.kind === "enable" ||
    draftCmd.kind === "enable_with_content" ||
    (sessionNsfwOn && draftCmd.kind !== "disable");
  const isDraftEnablingNsfw =
    !sessionNsfwOn &&
    (draftCmd.kind === "enable" || draftCmd.kind === "enable_with_content");
  const isDraftDisablingNsfw = draftCmd.kind === "disable";

  if (!effectiveNsfwOn && !isDraftDisablingNsfw) return null;

  const lockNsfwModeNow = () => {
    if (!hasSession) return;
    const nextText = draftCmd.kind === "enable_with_content" ? draftCmd.content : "";
    setPrompt(nextText);
    void setSessionNsfwMode(true);
    onFocusEditor?.();
  };

  const exitNsfwMode = () => {
    if (sessionNsfwOn && hasSession) {
      void setSessionNsfwMode(false);
    }
    if (draftCmd.kind === "enable_with_content") {
      setPrompt(draftCmd.content);
    } else if (draftCmd.kind === "enable") {
      setPrompt("");
    }
    onFocusEditor?.();
  };

  if (effectiveNsfwOn) {
    return (
      <div className="composer-nsfw-bar" role="status" aria-live="polite">
        <span className="composer-nsfw-dot" aria-hidden="true" />
        <svg
          className="composer-nsfw-ico"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
          <polyline points="14 2 14 8 20 8" />
          <line x1="16" y1="13" x2="8" y2="13" />
          <line x1="16" y1="17" x2="8" y2="17" />
        </svg>
        <span className="composer-nsfw-pill">/NSFW</span>
        <span className="composer-nsfw-desc">
          {isDraftEnablingNsfw
            ? draftCmd.kind === "enable_with_content"
              ? t("slash.nsfwDescEnableWithContent")
              : t("slash.nsfwDescEnable")
            : t("slash.nsfwDescActive")}
        </span>
        <div className="composer-nsfw-ops">
          {isDraftEnablingNsfw && hasSession ? (
            <button
              type="button"
              className="composer-nsfw-act"
              title={t("slash.nsfwLockTitle")}
              onClick={lockNsfwModeNow}
            >
              {t("slash.nsfwLock")}
            </button>
          ) : null}
          <button
            type="button"
            className="composer-nsfw-act"
            title={sessionNsfwOn ? t("slash.nsfwExitTitle") : t("slash.nsfwCancelTitle")}
            onClick={exitNsfwMode}
          >
            {sessionNsfwOn ? t("slash.nsfwExit") : t("slash.nsfwCancel")}
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="composer-nsfw-bar is-exit" role="status" aria-live="polite">
      <span className="composer-nsfw-pill">/normal</span>
      <span className="composer-nsfw-desc">{t("slash.nsfwDescDisabling")}</span>
    </div>
  );
}
