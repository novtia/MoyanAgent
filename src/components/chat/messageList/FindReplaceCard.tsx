import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { countWords, resolveToolFilePath } from "../../../store/reader";
import type { AssistantBlock } from "../../../types";
import { normalizeToolContent } from "../../../utils/normalizeToolContent";
import { ToolHeaderRow } from "./ToolHeaderRow";
import { extractToolErrorMessage } from "./utils";

interface FindReplaceRuleInput {
  find?: string;
  replace?: string;
  regex?: boolean;
  case_sensitive?: boolean;
  max_replacements?: number;
}

interface FindReplaceInput {
  path?: string;
  find?: string | string[];
  replace?: string;
  replacements?: FindReplaceRuleInput[];
  dry_run?: boolean;
}

interface FindReplaceMatch {
  line: number;
  before: string;
  matched: string;
  replacement: string;
  after: string;
  rule_index?: number;
}

interface FindReplaceOutput {
  success?: boolean;
  dry_run?: boolean;
  path?: string;
  replaced_count?: number;
  would_replace?: number;
  total_matches?: number;
  matches?: FindReplaceMatch[];
  listed?: number;
}

interface NormalizedRule {
  find: string;
  replace: string;
  hasReplace: boolean;
}

/** Keep only the same-line context before a match so earlier paragraphs do not wrap into the hunk. */
function sameLineBefore(raw: string): string {
  const norm = normalizeToolContent(raw);
  const nl = norm.lastIndexOf("\n");
  const slice = nl >= 0 ? norm.slice(nl + 1) : norm;
  return slice.replace(/^[\t \u3000]+/, "");
}

/** Keep only the same-line context after a match. */
function sameLineAfter(raw: string): string {
  const norm = normalizeToolContent(raw);
  const nl = norm.indexOf("\n");
  return nl >= 0 ? norm.slice(0, nl) : norm;
}

function parseInputRules(input: FindReplaceInput): NormalizedRule[] {
  if (Array.isArray(input.replacements)) {
    const out: NormalizedRule[] = [];
    for (const r of input.replacements) {
      if (!r || typeof r.find !== "string" || !r.find) continue;
      const hasReplace = typeof r.replace === "string";
      out.push({
        find: normalizeToolContent(r.find),
        replace: hasReplace ? normalizeToolContent(r.replace ?? "") : "",
        hasReplace,
      });
    }
    return out;
  }
  const hasReplace = typeof input.replace === "string";
  const replace = hasReplace ? normalizeToolContent(input.replace ?? "") : "";
  if (typeof input.find === "string" && input.find) {
    return [{ find: normalizeToolContent(input.find), replace, hasReplace }];
  }
  if (Array.isArray(input.find)) {
    return input.find
      .filter((f): f is string => typeof f === "string" && f.length > 0)
      .map((f) => ({ find: normalizeToolContent(f), replace, hasReplace }));
  }
  return [];
}

function parseOutputMatches(output: FindReplaceOutput): FindReplaceMatch[] {
  if (!Array.isArray(output.matches)) return [];
  return output.matches.filter(
    (m): m is FindReplaceMatch =>
      !!m &&
      typeof m === "object" &&
      typeof m.matched === "string" &&
      typeof m.line === "number",
  );
}

export function FindReplaceCard({
  block,
}: {
  block: Extract<AssistantBlock, { type: "tool_use" }>;
}) {
  const { t } = useTranslation();
  const status = block.status;
  const streaming = block.streaming === true;
  const [open, setOpen] = useState(status === "pending" || streaming);

  const input = (block.input ?? {}) as FindReplaceInput;
  const output = (block.output ?? {}) as FindReplaceOutput;

  const isDryRun = output.dry_run === true || input.dry_run === true;
  const rules = useMemo(() => parseInputRules(input), [input]);
  const matches = useMemo(() => parseOutputMatches(output), [output]);

  const path = resolveToolFilePath(block.input, block.output);
  const baseName = path ? path.split(/[\\/]/).pop() || path : "";
  const name = baseName || t("message.streamDocEditUntitled");

  const replacedCount =
    typeof output.replaced_count === "number"
      ? output.replaced_count
      : typeof output.would_replace === "number"
        ? output.would_replace
        : undefined;
  const totalMatches =
    typeof output.total_matches === "number" ? output.total_matches : undefined;

  const meta = useMemo(() => {
    const parts: string[] = [];
    if (status === "pending") {
      parts.push(t("message.findReplaceRunning"));
      if (rules.length > 1) {
        parts.push(t("message.findReplaceRules", { count: rules.length }));
      }
      return parts.join(" · ");
    }
    if (isDryRun) {
      parts.push(t("message.findReplacePreview"));
      if (totalMatches != null) {
        parts.push(t("message.findReplaceMatches", { count: totalMatches }));
      }
      return parts.join(" · ");
    }
    if (status === "success") {
      parts.push(t("message.findReplaceDone"));
    }
    if (replacedCount != null) {
      parts.push(t("message.streamDocReplaced", { count: replacedCount }));
    } else if (rules.length > 0) {
      parts.push(t("message.findReplaceRules", { count: rules.length }));
    }
    return parts.filter(Boolean).join(" · ");
  }, [status, isDryRun, totalMatches, replacedCount, rules.length, t]);

  const hasAnyReplace = useMemo(() => {
    if (!isDryRun) return true;
    return rules.some((r) => r.hasReplace);
  }, [isDryRun, rules]);

  const { removed, added } = useMemo(() => {
    if (matches.length > 0) {
      let del = 0;
      let add = 0;
      for (const m of matches) {
        del += countWords(m.matched);
        if (hasAnyReplace) add += countWords(m.replacement ?? "");
      }
      return { removed: del, added: add };
    }
    let del = 0;
    let add = 0;
    for (const r of rules) {
      del += countWords(r.find);
      if (r.hasReplace) add += countWords(r.replace);
    }
    return { removed: del, added: add };
  }, [matches, rules, hasAnyReplace]);

  const hasContent = matches.length > 0 || rules.length > 0;
  const errorMessage =
    status === "error" ? extractToolErrorMessage(block.output) : "";

  useEffect(() => {
    if (streaming) setOpen(true);
  }, [streaming]);

  useEffect(() => {
    if (status === "error" && hasContent) setOpen(true);
  }, [status, hasContent]);

  const hiddenCount =
    replacedCount != null && matches.length > 0 && replacedCount > matches.length
      ? replacedCount - matches.length
      : 0;

  return (
    <ToolHeaderRow
      tool={block.tool}
      name={name}
      meta={meta}
      status={status}
      amended={block.amended}
      streaming={streaming}
      open={open && hasContent}
      expandable={hasContent}
      onToggle={() => setOpen((v) => !v)}
      errorMessage={errorMessage || undefined}
      tail={
        !isDryRun && (added > 0 || removed > 0) ? (
          <span className="tool-call-diff-chips" aria-hidden>
            {removed > 0 && (
              <span className="chip del">
                −{removed}
                {t("message.createDocCharsUnit")}
              </span>
            )}
            {added > 0 && (
              <span className="chip add">
                +{added}
                {t("message.createDocCharsUnit")}
              </span>
            )}
          </span>
        ) : null
      }
    >
      <div className="diff-view find-replace-diff">
        {matches.length > 0
          ? matches.map((m, idx) => {
              const before = sameLineBefore(m.before ?? "");
              const after = sameLineAfter(m.after ?? "");
              const matched = normalizeToolContent(m.matched);
              const replacement = normalizeToolContent(m.replacement ?? "");
              const ruleHasReplace =
                !isDryRun ||
                (typeof m.rule_index === "number"
                  ? (rules[m.rule_index]?.hasReplace ?? false)
                  : hasAnyReplace);

              return (
                <div key={`${m.line}-${idx}`} className="find-replace-hunk">
                  <div className="find-replace-loc">L{m.line}</div>
                  <div className="diff-line del">
                    <span className="gutter">−</span>
                    <span className="txt">
                      {before && <span className="find-replace-ctx">{before}</span>}
                      <span className="find-replace-mark">{matched}</span>
                      {after && <span className="find-replace-ctx">{after}</span>}
                    </span>
                  </div>
                  {ruleHasReplace && (
                    <div className="diff-line add">
                      <span className="gutter">+</span>
                      <span className="txt">
                        {before && <span className="find-replace-ctx">{before}</span>}
                        {replacement ? (
                          <span className="find-replace-mark">{replacement}</span>
                        ) : null}
                        {after && <span className="find-replace-ctx">{after}</span>}
                      </span>
                    </div>
                  )}
                </div>
              );
            })
          : rules.map((r, idx) => (
              <div key={idx} className="find-replace-hunk">
                <div className="diff-line del">
                  <span className="gutter">−</span>
                  <span className="txt">{r.find}</span>
                </div>
                {r.hasReplace && (
                  <div className="diff-line add">
                    <span className="gutter">+</span>
                    <span className="txt">{r.replace}</span>
                  </div>
                )}
              </div>
            ))}
        {hiddenCount > 0 && (
          <div className="find-replace-more">
            {t("message.findReplaceMore", { count: hiddenCount })}
          </div>
        )}
      </div>
    </ToolHeaderRow>
  );
}
