import type { ComponentType } from "react";
import type { AssistantBlock } from "../../../types";
import { AgentToolCard } from "./AgentToolCard";
import { AskUserChip } from "./AskUserChip";
import { BashToolCard } from "./BashToolCard";
import { ConsultRolesChip } from "./ConsultRolesChip";
import { DeleteDocCard } from "./DeleteDocCard";
import { FindReplaceCard } from "./FindReplaceCard";
import { FixToolCallCard } from "./FixToolCallCard";
import { GoalCompleteCard } from "./GoalCompleteCard";
import { GrepToolCard } from "./GrepToolCard";
import { ListFilesCard } from "./ListFilesCard";
import { NovelAIToolCard } from "./NovelAIToolCard";
import { ReadToolCard } from "./ReadToolCard";
import { ReadUserInputCard } from "./ReadUserInputCard";
import { RenameDocCard } from "./RenameDocCard";
import { SplitDocCard } from "./SplitDocCard";
import { RoleStateChip } from "./RoleStateChip";
import { StreamingDocCard } from "./StreamingDocCard";
import { ToolCallBlock } from "./ToolCallBlock";
import { WebFetchToolCard } from "./WebFetchToolCard";
import { WebSearchToolCard } from "./WebSearchToolCard";

export type ToolBlock = Extract<AssistantBlock, { type: "tool_use" }>;

type ToolCardProps = { block: ToolBlock };

const TOOL_REGISTRY: Record<string, ComponentType<ToolCardProps>> = {
  CreateDoc: StreamingDocCard,
  FixToolCall: FixToolCallCard,
  Edit: StreamingDocCard,
  FindReplace: FindReplaceCard,
  Write: StreamingDocCard,
  Read: ReadToolCard,
  ReadUserInput: ReadUserInputCard,
  Delete: DeleteDocCard,
  Rename: RenameDocCard,
  SplitDoc: SplitDocCard,
  ListFiles: ListFilesCard,
  Bash: BashToolCard,
  Grep: GrepToolCard,
  WebSearch: WebSearchToolCard,
  WebFetch: WebFetchToolCard,
  NovelAI: NovelAIToolCard,
  Agent: AgentToolCard,
  RoleState: RoleStateChip,
  ConsultRoles: ConsultRolesChip,
  AskUser: AskUserChip,
  GoalComplete: GoalCompleteCard,
};

export function resolveToolComponent(
  tool: string,
): ComponentType<ToolCardProps> {
  return TOOL_REGISTRY[tool] ?? ToolCallBlock;
}
