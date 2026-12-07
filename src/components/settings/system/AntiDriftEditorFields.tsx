import type { AntiDriftConfig, AntiDriftMode } from "../../../types";

export const DEFAULT_ANTI_DRIFT_CONFIG: AntiDriftConfig = {
  enabled: true,
  intervalTurns: 8,
  minContextTokens: 0,
  mode: "both",
  customPrompt: "",
  refreshBeforeFinal: true,
};

interface AntiDriftEditorFieldsProps {
  value: AntiDriftConfig;
  onChange: (next: AntiDriftConfig) => void;
  compact?: boolean;
}

const MODE_OPTIONS: Array<{ value: AntiDriftMode; label: string; hint: string }> = [
  {
    value: "both",
    label: "自动提取 + 自定义",
    hint: "同时重申基础系统提示词核心约束与下方自定义内容",
  },
  {
    value: "auto_extract",
    label: "仅自动提取",
    hint: "自动从顶部系统提示词提取关键规则，无需手写",
  },
  {
    value: "custom",
    label: "仅自定义锚点",
    hint: "仅在刷新时注入下方手写的锚点规则",
  },
];

export function AntiDriftEditorFields({
  value,
  onChange,
  compact = false,
}: AntiDriftEditorFieldsProps) {
  const update = (patch: Partial<AntiDriftConfig>) => {
    onChange({ ...value, ...patch });
  };

  return (
    <div className={`anti-drift-fields ${compact ? "is-compact" : ""}`}>
      <div className="anti-drift-toggle-row">
        <div>
          <div className="anti-drift-toggle-title">启用长对话防指令漂移</div>
          {!compact && (
            <div className="anti-drift-toggle-desc">
              每隔 N 轮在中途注入轻量加固指令，不修改顶部系统提示词，保持前缀缓存命中。
            </div>
          )}
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={value.enabled}
          aria-label="启用长对话防指令漂移"
          className={`settings-toggle ${value.enabled ? "settings-toggle--on" : ""}`}
          onClick={() => update({ enabled: !value.enabled })}
        >
          <span className="settings-toggle-thumb" />
        </button>
      </div>

      {value.enabled && (
        <>
          <div className="anti-drift-grid">
            <label className="anti-drift-field">
              <span className="anti-drift-label">刷新间隔（轮）</span>
              <input
                type="number"
                min={1}
                max={100}
                value={value.intervalTurns}
                onChange={(e) => {
                  const n = Number.parseInt(e.target.value, 10);
                  if (Number.isFinite(n) && n >= 1) {
                    update({ intervalTurns: Math.min(n, 100) });
                  }
                }}
              />
            </label>

            <label className="anti-drift-field">
              <span className="anti-drift-label">最小上下文（Tokens）</span>
              <input
                type="number"
                min={0}
                step={1000}
                value={value.minContextTokens}
                onChange={(e) => {
                  const n = Number.parseInt(e.target.value, 10);
                  if (Number.isFinite(n) && n >= 0) {
                    update({ minContextTokens: n });
                  }
                }}
              />
            </label>
          </div>

          <div className="anti-drift-field">
            <span className="anti-drift-label">加固模式</span>
            <div className="anti-drift-chips">
              {MODE_OPTIONS.map((opt) => (
                <button
                  key={opt.value}
                  type="button"
                  title={opt.hint}
                  className={`anti-drift-chip ${value.mode === opt.value ? "is-active" : ""}`}
                  onClick={() => update({ mode: opt.value })}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          {value.mode !== "auto_extract" && (
            <label className="anti-drift-field">
              <div className="anti-drift-field-head">
                <span className="anti-drift-label">自定义防漂移锚点提示词</span>
                {value.customPrompt.trim() && (
                  <button
                    type="button"
                    className="chat-font-reset"
                    onClick={() => update({ customPrompt: "" })}
                  >
                    清空
                  </button>
                )}
              </div>
              <textarea
                rows={compact ? 3 : 4}
                placeholder="例如：始终用简体中文回复；先给结论再展开细节；严格遵守项目代码规范。"
                value={value.customPrompt}
                onChange={(e) => update({ customPrompt: e.target.value })}
              />
            </label>
          )}

          <div className="anti-drift-toggle-row">
            <span className="anti-drift-label">长工具链收尾前自动加固一次</span>
            <button
              type="button"
              role="switch"
              aria-checked={value.refreshBeforeFinal}
              aria-label="长工具链收尾前自动加固一次"
              className={`settings-toggle ${value.refreshBeforeFinal ? "settings-toggle--on" : ""}`}
              onClick={() => update({ refreshBeforeFinal: !value.refreshBeforeFinal })}
            >
              <span className="settings-toggle-thumb" />
            </button>
          </div>
        </>
      )}
    </div>
  );
}
