import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AssistantBlock } from "../../../types";
import { ToolHeaderRow } from "./ToolHeaderRow";
import { extractToolErrorMessage } from "./utils";

export function ReadUserInputCard({
  block,
}: {
  block: Extract<AssistantBlock, { type: "tool_use" }>;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const status = block.status;

  const fileName = useMemo(() => {
    const inp =
      block.input && typeof block.input === "object"
        ? (block.input as Record<string, unknown>)
        : null;
    const out =
      block.output && typeof block.output === "object"
        ? (block.output as Record<string, unknown>)
        : null;
    const raw =
      (typeof inp?.file === "string" && inp.file.trim()) ||
      (typeof out?.file === "string" && out.file.trim()) ||
      "input.txt";
    return raw;
  }, [block.input, block.output]);

  const bodyText = useMemo(() => {
    const out = block.output;
    if (!out || typeof out !== "object") return "";
    const content = (out as { content?: unknown }).content;
    return typeof content === "string" ? content : "";
  }, [block.output]);

  const meta = useMemo(() => {
    if (!bodyText) return "";
    return `${bodyText.length}${t("message.createDocCharsUnit")}`;
  }, [bodyText, t]);

  const hasDetail = bodyText.length > 0;
  const errorMessage =
    status === "error" ? extractToolErrorMessage(block.output) : "";

  return (
    <ToolHeaderRow
      tool="ReadUserInput"
      name={fileName}
      meta={meta}
      status={status}
      amended={block.amended}
      bare
      open={open && hasDetail}
      expandable={hasDetail}
      onToggle={() => setOpen((v) => !v)}
      errorMessage={errorMessage || undefined}
    >
      <pre className="doc-prose doc-prose--scroll">{bodyText}</pre>
    </ToolHeaderRow>
  );
}
