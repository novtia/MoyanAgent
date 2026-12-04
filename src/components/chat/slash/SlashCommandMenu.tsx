import { type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import type { SlashCommandDef } from "./commands";

export interface SlashCommandMenuProps {
  commands: SlashCommandDef[];
  activeIndex: number;
  style?: CSSProperties;
  onSelect: (cmd: SlashCommandDef) => void;
  onHover: (index: number) => void;
}

export function SlashCommandMenu({
  commands,
  activeIndex,
  style,
  onSelect,
  onHover,
}: SlashCommandMenuProps) {
  const { t } = useTranslation();

  if (commands.length === 0) return null;

  return (
    <div
      className="composer-slash-popover"
      style={style}
      role="listbox"
      aria-label={t("slash.menuLabel")}
      onMouseDown={(e) => {
        e.preventDefault();
        e.stopPropagation();
      }}
    >
      <div className="composer-slash-header">{t("slash.menuLabel")}</div>
      {commands.map((cmd, idx) => {
        const selected = idx === activeIndex;
        return (
          <button
            key={cmd.id}
            type="button"
            role="option"
            aria-selected={selected}
            className={`composer-slash-item ${selected ? "active" : ""}`}
            onMouseEnter={() => onHover(idx)}
            onClick={() => onSelect(cmd)}
          >
            <div className="composer-slash-item-top">
              <span className="composer-slash-name">/{cmd.name}</span>
              <span className="composer-slash-usage">{t(cmd.usageKey)}</span>
            </div>
            <span className="composer-slash-desc">{t(cmd.descKey)}</span>
          </button>
        );
      })}
    </div>
  );
}
