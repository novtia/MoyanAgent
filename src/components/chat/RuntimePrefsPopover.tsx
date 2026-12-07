import { useEffect, useMemo, useRef, useState } from "react";
import type { AgentSummary, SessionRuntimePrefs, WorkflowPhase } from "../../types";
import { api } from "../../api/tauri";
import { useSession } from "../../store/session";

const PHASES: Array<{ value: WorkflowPhase | null; label: string; desc: string }> = [
  { value: null, label: "默认", desc: "不施加阶段约束" },
  { value: "plan", label: "Plan", desc: "只读规划，禁止修改文件" },
  { value: "execute", label: "Execute", desc: "按方案执行并验证" },
  { value: "review", label: "Review", desc: "只读审校，挑刺查漏" },
];

const STYLES: Array<{ value: SessionRuntimePrefs["style"]; label: string }> = [
  { value: null, label: "默认" },
  { value: "concise", label: "极简要点" },
  { value: "detailed", label: "详细展开" },
  { value: "strict", label: "严谨工程" },
];

const LANGUAGES: Array<{ value: SessionRuntimePrefs["language"]; label: string }> = [
  { value: null, label: "自动" },
  { value: "zh-CN", label: "中文" },
  { value: "en-US", label: "English" },
  { value: "ja-JP", label: "日本語" },
];

const FORMATS: Array<{ value: SessionRuntimePrefs["outputFormat"]; label: string }> = [
  { value: null, label: "自然" },
  { value: "markdown_structured", label: "结构化" },
  { value: "bullet_points", label: "要点列表" },
  { value: "json_friendly", label: "JSON 友好" },
];

export function RuntimePrefsPopover() {
  const active = useSession((s) => s.active);
  const setWorkflowPhase = useSession((s) => s.setWorkflowPhase);
  const setPersona = useSession((s) => s.setPersona);
  const updateRuntimePrefs = useSession((s) => s.updateRuntimePrefs);

  const [open, setOpen] = useState(false);
  const [agents, setAgents] = useState<AgentSummary[]>([]);
  const wrapRef = useRef<HTMLDivElement>(null);

  const session = active?.session ?? null;
  const rt = session?.runtime_state;
  const phase = rt?.workflowPhase ?? null;
  const personaId = rt?.activePersonaId ?? null;
  const prefs: SessionRuntimePrefs = rt?.prefs ?? {
    style: null,
    language: null,
    outputFormat: null,
    syncReaderFocus: false,
  };

  useEffect(() => {
    if (!open) return;
    let alive = true;
    void api
      .listAgents()
      .then((list) => {
        if (alive) setAgents(list.filter((a) => a.enabled));
      })
      .catch(() => {});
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
      alive = false;
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const badgeParts = useMemo(() => {
    const parts: string[] = [];
    if (phase) parts.push(phase.toUpperCase());
    if (personaId) parts.push(`@${personaId}`);
    if (prefs.style) {
      const s = STYLES.find((x) => x.value === prefs.style)?.label;
      if (s) parts.push(s);
    }
    if (prefs.syncReaderFocus) parts.push("阅读器同步");
    return parts;
  }, [phase, personaId, prefs.style, prefs.syncReaderFocus]);

  if (!session) return null;

  const patchPrefs = (patch: Partial<SessionRuntimePrefs>) => {
    void updateRuntimePrefs({ ...prefs, ...patch });
  };

  return (
    <div ref={wrapRef} className="composer-mode-wrap">
      <button
        type="button"
        className={`composer-pill ${open || badgeParts.length > 0 ? "active" : ""}`}
        onClick={() => setOpen((v) => !v)}
        title="阶段状态机 / 单线程专家接管 / 偏好热切换"
      >
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
          <path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6" />
        </svg>
        <span>{badgeParts.length > 0 ? badgeParts.join(" · ") : "运行时指令"}</span>
      </button>

      {open && (
        <div
          className="composer-mode-popover runtime-prefs-popover"
          onMouseDown={(e) => e.stopPropagation()}
        >
          <div className="runtime-prefs-section">
            <div className="runtime-prefs-title">阶段状态机（保缓存切换）</div>
            <div className="anti-drift-chips">
              {PHASES.map((p) => (
                <button
                  key={p.label}
                  type="button"
                  title={p.desc}
                  className={`anti-drift-chip ${phase === p.value ? "is-active" : ""}`}
                  onClick={() => void setWorkflowPhase(p.value)}
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>

          <div className="runtime-prefs-section">
            <div className="runtime-prefs-title">单线程专家接管（共享历史）</div>
            <select
              className="runtime-prefs-select"
              value={personaId ?? ""}
              onChange={(e) => void setPersona(e.target.value ? e.target.value : null)}
            >
              <option value="">默认主助手（不接管）</option>
              {agents.map((a) => (
                <option key={a.agent_type} value={a.agent_type}>
                  {a.agent_type}
                  {a.custom ? " (自定义)" : ""}
                </option>
              ))}
            </select>
          </div>

          <div className="runtime-prefs-section">
            <div className="runtime-prefs-title">回答风格</div>
            <div className="anti-drift-chips">
              {STYLES.map((s) => (
                <button
                  key={s.label}
                  type="button"
                  className={`anti-drift-chip ${(prefs.style ?? null) === s.value ? "is-active" : ""}`}
                  onClick={() => patchPrefs({ style: s.value })}
                >
                  {s.label}
                </button>
              ))}
            </div>
          </div>

          <div className="runtime-prefs-section">
            <div className="runtime-prefs-title">语言与格式</div>
            <div className="anti-drift-chips">
              {LANGUAGES.map((l) => (
                <button
                  key={l.label}
                  type="button"
                  className={`anti-drift-chip ${(prefs.language ?? null) === l.value ? "is-active" : ""}`}
                  onClick={() => patchPrefs({ language: l.value })}
                >
                  {l.label}
                </button>
              ))}
            </div>
            <div className="anti-drift-chips">
              {FORMATS.map((f) => (
                <button
                  key={f.label}
                  type="button"
                  className={`anti-drift-chip ${(prefs.outputFormat ?? null) === f.value ? "is-active" : ""}`}
                  onClick={() => patchPrefs({ outputFormat: f.value })}
                >
                  {f.label}
                </button>
              ))}
            </div>
          </div>

          <div className="anti-drift-toggle-row runtime-prefs-divider">
            <span className="anti-drift-label">同步右侧阅读器当前焦点文件</span>
            <button
              type="button"
              role="switch"
              aria-checked={prefs.syncReaderFocus}
              aria-label="同步右侧阅读器当前焦点文件"
              className={`settings-toggle ${prefs.syncReaderFocus ? "settings-toggle--on" : ""}`}
              onClick={() => patchPrefs({ syncReaderFocus: !prefs.syncReaderFocus })}
            >
              <span className="settings-toggle-thumb" />
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
