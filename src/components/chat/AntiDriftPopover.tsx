import { useEffect, useMemo, useRef, useState } from "react";
import type { AntiDriftConfig } from "../../types";
import { useSession } from "../../store/session";
import { useSettings } from "../../store/settings";
import { useProject } from "../../store/project";
import {
  AntiDriftEditorFields,
  DEFAULT_ANTI_DRIFT_CONFIG,
} from "../settings/system/AntiDriftEditorFields";

export function AntiDriftPopover() {
  const active = useSession((s) => s.active);
  const updateAntiDrift = useSession((s) => s.updateAntiDrift);
  const triggerAntiDriftRefresh = useSession((s) => s.triggerAntiDriftRefresh);
  const globalAntiDrift = useSettings((s) => s.settings?.anti_drift);
  const projects = useProject((s) => s.projects);

  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);

  const session = active?.session ?? null;
  const project = useMemo(
    () =>
      session?.project_id
        ? projects.find((p) => p.id === session.project_id) ?? null
        : null,
    [projects, session?.project_id],
  );

  const inheritedConfig: AntiDriftConfig =
    project?.anti_drift ?? globalAntiDrift ?? DEFAULT_ANTI_DRIFT_CONFIG;
  const hasSessionOverride = Boolean(session?.anti_drift);
  const effectiveConfig: AntiDriftConfig = session?.anti_drift ?? inheritedConfig;
  const turnsSince = session?.runtime_state?.turnsSinceRefresh ?? 0;
  const forceNext = session?.runtime_state?.forceNextRefresh ?? false;

  const [draft, setDraft] = useState<AntiDriftConfig>(effectiveConfig);
  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    setDraft(effectiveConfig);
  }, [
    session?.id,
    effectiveConfig.enabled,
    effectiveConfig.intervalTurns,
    effectiveConfig.minContextTokens,
    effectiveConfig.mode,
    effectiveConfig.customPrompt,
    effectiveConfig.refreshBeforeFinal,
  ]);

  useEffect(() => {
    if (!open) return;
    const onDocDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  useEffect(
    () => () => {
      if (saveTimer.current) clearTimeout(saveTimer.current);
    },
    [],
  );

  if (!session) return null;

  const scheduleSave = (next: AntiDriftConfig) => {
    setDraft(next);
    if (saveTimer.current) clearTimeout(saveTimer.current);
    saveTimer.current = setTimeout(() => {
      void updateAntiDrift(session.id, next);
    }, 350);
  };

  const toggleOverride = (useCustom: boolean) => {
    if (saveTimer.current) {
      clearTimeout(saveTimer.current);
      saveTimer.current = null;
    }
    if (useCustom) {
      void updateAntiDrift(session.id, { ...inheritedConfig });
    } else {
      void updateAntiDrift(session.id, null);
    }
  };

  const badgeText = !effectiveConfig.enabled
    ? "防漂移: 关"
    : forceNext
      ? "防漂移: 下轮加固"
      : `防漂移 ${turnsSince}/${effectiveConfig.intervalTurns}`;

  return (
    <div ref={wrapRef} className="chat-topbar-font">
      <button
        type="button"
        className={`ghost-btn anti-drift-trigger ${open ? "is-active" : ""} ${
          forceNext ? "is-armed" : !effectiveConfig.enabled ? "is-off" : ""
        }`}
        onClick={() => setOpen((v) => !v)}
        aria-pressed={open}
        title="长对话防指令漂移配置"
      >
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
          <path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83M2 12h4M18 12h4M4.93 19.07l2.83-2.83M16.24 7.76l2.83-2.83" />
        </svg>
        <span>{badgeText}</span>
      </button>

      {open && (
        <div
          className="chat-font-panel anti-drift-panel"
          role="dialog"
          aria-label="长对话防指令漂移"
        >
          <div className="chat-font-panel-head">
            <span className="chat-font-panel-title">防指令漂移（当前会话）</span>
            <button
              type="button"
              className={`anti-drift-action-btn ${forceNext ? "is-armed" : ""}`}
              onClick={() => void triggerAntiDriftRefresh(session.id)}
              disabled={!effectiveConfig.enabled || forceNext}
            >
              {forceNext ? "已预约下轮加固" : "下轮立即加固"}
            </button>
          </div>

          <div className="anti-drift-seg">
            <button
              type="button"
              className={`anti-drift-seg-btn ${!hasSessionOverride ? "is-active" : ""}`}
              onClick={() => toggleOverride(false)}
            >
              跟随{project ? "项目/全局" : "全局"}
            </button>
            <button
              type="button"
              className={`anti-drift-seg-btn ${hasSessionOverride ? "is-active" : ""}`}
              onClick={() => toggleOverride(true)}
            >
              本会话独立配置
            </button>
          </div>

          {hasSessionOverride ? (
            <AntiDriftEditorFields value={draft} onChange={scheduleSave} compact />
          ) : (
            <div className="anti-drift-summary">
              <div>
                当前继承配置：
                {effectiveConfig.enabled
                  ? `每 ${effectiveConfig.intervalTurns} 轮自动加固`
                  : "已关闭"}
                {effectiveConfig.minContextTokens > 0
                  ? `（上下文 ≥ ${effectiveConfig.minContextTokens} tokens）`
                  : ""}
              </div>
              {effectiveConfig.customPrompt.trim() && (
                <div className="anti-drift-preview">{effectiveConfig.customPrompt}</div>
              )}
              <div className="anti-drift-hint">
                切换到「本会话独立配置」即可直接修改此会话的刷新频率与锚点提示词。
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
