/**
 * Slash command registry and `/goal` prefix parser/serializer.
 *
 * Mirrors `src-tauri/src/app/generation/goal.rs` so frontend validation,
 * autocomplete, and live Goal control bar stay 100% consistent with backend.
 */

export interface SlashCommandDef {
  id: string;
  name: string;
  /** Leading token inserted on selection, e.g. `/goal `. */
  insertText: string;
  labelKey: string;
  descKey: string;
  usageKey: string;
}

export const SLASH_COMMANDS: SlashCommandDef[] = [
  {
    id: "goal",
    name: "goal",
    insertText: "/goal ",
    labelKey: "slash.goalLabel",
    descKey: "slash.goalDesc",
    usageKey: "slash.goalUsage",
  },
  {
    id: "nsfw",
    name: "nsfw",
    insertText: "/nsfw ",
    labelKey: "slash.nsfwLabel",
    descKey: "slash.nsfwDesc",
    usageKey: "slash.nsfwUsage",
  },
  {
    id: "normal",
    name: "normal",
    insertText: "/normal",
    labelKey: "slash.normalLabel",
    descKey: "slash.normalDesc",
    usageKey: "slash.normalUsage",
  },
];

export function filterSlashCommands(query: string): SlashCommandDef[] {
  const q = query.trim().toLowerCase();
  if (!q) return SLASH_COMMANDS;
  return SLASH_COMMANDS.filter(
    (cmd) =>
      cmd.name.toLowerCase().startsWith(q) || cmd.id.toLowerCase().includes(q),
  );
}

export interface ParsedGoalPrefix {
  /** `null` means infinite iterations; positive integer means max iterations. */
  maxIterations: number | null;
  /** Body text after the `/goal [N]` header. */
  body: string;
  /** Character length of the leading `/goal [N] ` header (including leading whitespace). */
  headerLength: number;
  /** Validation error when the count token is invalid (e.g. `0` or `:abc`). */
  error?: "invalid_count" | "empty_body";
}

function isInfiniteToken(tok: string): boolean {
  const lower = tok.toLowerCase();
  return (
    tok === "∞" ||
    lower === "inf" ||
    lower === "infinite" ||
    lower === "unlimited"
  );
}

/**
 * Parse a leading `/goal` command from `prompt`.
 * Returns `null` if the prompt does not start with `/goal`.
 */
export function parseGoalPrefix(prompt: string): ParsedGoalPrefix | null {
  const leadMatch = prompt.match(/^\s*/);
  const leadLen = leadMatch ? leadMatch[0].length : 0;
  const trimmed = prompt.slice(leadLen);
  if (trimmed.length < 5 || trimmed.slice(0, 5).toLowerCase() !== "/goal") {
    return null;
  }

  const afterCmd = trimmed.slice(5);
  if (afterCmd.length === 0) {
    return {
      maxIterations: null,
      body: "",
      headerLength: prompt.length,
      error: "empty_body",
    };
  }

  const firstCh = afterCmd[0];
  if (firstCh === ":" || firstCh === "=") {
    const afterSep = afterCmd.slice(1);
    const wsIdx = afterSep.search(/\s/);
    const tok = wsIdx === -1 ? afterSep : afterSep.slice(0, wsIdx);
    const rest = wsIdx === -1 ? "" : afterSep.slice(wsIdx);
    const restLead = rest.match(/^\s*/)?.[0].length ?? 0;
    const headerLength = leadLen + 5 + 1 + tok.length + restLead;
    const body = rest.slice(restLead).trim();

    if (!tok) {
      return {
        maxIterations: null,
        body,
        headerLength,
        error: "invalid_count",
      };
    }
    if (isInfiniteToken(tok)) {
      return {
        maxIterations: null,
        body,
        headerLength,
        error: body ? undefined : "empty_body",
      };
    }
    if (/^\d+$/.test(tok)) {
      const n = Number.parseInt(tok, 10);
      if (!Number.isSafeInteger(n) || n < 1 || n > 1_000_000) {
        return {
          maxIterations: null,
          body,
          headerLength,
          error: "invalid_count",
        };
      }
      return {
        maxIterations: n,
        body,
        headerLength,
        error: body ? undefined : "empty_body",
      };
    }
    return {
      maxIterations: null,
      body,
      headerLength,
      error: "invalid_count",
    };
  }

  if (!/\s/.test(firstCh)) {
    // e.g. `/goals ...` — not `/goal`
    return null;
  }

  const wsAfterCmd = afterCmd.match(/^\s+/)?.[0].length ?? 0;
  const rest = afterCmd.slice(wsAfterCmd);
  if (!rest) {
    return {
      maxIterations: null,
      body: "",
      headerLength: leadLen + 5 + wsAfterCmd,
      error: "empty_body",
    };
  }

  const nextWs = rest.search(/\s/);
  const firstTok = nextWs === -1 ? rest : rest.slice(0, nextWs);
  const tail = nextWs === -1 ? "" : rest.slice(nextWs);
  const tailLead = tail.match(/^\s*/)?.[0].length ?? 0;

  if (isInfiniteToken(firstTok)) {
    const body = tail.slice(tailLead).trim();
    return {
      maxIterations: null,
      body,
      headerLength: leadLen + 5 + wsAfterCmd + firstTok.length + tailLead,
      error: body ? undefined : "empty_body",
    };
  }

  if (/^\d+$/.test(firstTok)) {
    const n = Number.parseInt(firstTok, 10);
    const body = tail.slice(tailLead).trim();
    const headerLength = leadLen + 5 + wsAfterCmd + firstTok.length + tailLead;
    if (!Number.isSafeInteger(n) || n < 1 || n > 1_000_000) {
      return {
        maxIterations: null,
        body,
        headerLength,
        error: "invalid_count",
      };
    }
    return {
      maxIterations: n,
      body,
      headerLength,
      error: body ? undefined : "empty_body",
    };
  }

  const body = rest.trim();
  return {
    maxIterations: null,
    body,
    headerLength: leadLen + 5 + wsAfterCmd,
    error: body ? undefined : "empty_body",
  };
}

/**
 * Rewrite the leading `/goal [N] ` header while preserving the rest of the
 * prompt verbatim (including serialized `@"..."` mention chips).
 */
export function rewriteGoalHeader(
  prompt: string,
  maxIterations: number | null,
): string {
  const parsed = parseGoalPrefix(prompt);
  const prefix =
    maxIterations !== null && maxIterations >= 1
      ? `/goal ${Math.trunc(maxIterations)} `
      : "/goal ";
  if (!parsed) {
    return `${prefix}${prompt}`;
  }
  const suffix = prompt.slice(parsed.headerLength);
  return `${prefix}${suffix}`;
}

/** Remove the leading `/goal [N] ` header, leaving only the body. */
export function stripGoalHeader(prompt: string): string {
  const parsed = parseGoalPrefix(prompt);
  if (!parsed) return prompt;
  return prompt.slice(parsed.headerLength);
}

export type DraftNsfwCmd =
  | { kind: "none" }
  | { kind: "enable" }
  | { kind: "enable_with_content"; content: string }
  | { kind: "disable" };

/**
 * Parse `/nsfw` / `/normal` draft commands, mirroring
 * `src-tauri/src/app/generation/nsfw.rs`.
 */
export function parseDraftNsfwCommand(raw: string): DraftNsfwCmd {
  const trimmed = raw.trim();
  if (!trimmed) return { kind: "none" };
  const lower = trimmed.toLowerCase();
  if (lower === "/normal") return { kind: "disable" };
  if (lower === "/nsfw") return { kind: "enable" };
  if (lower.startsWith("/nsfw") && /\s/.test(trimmed.charAt(5))) {
    const arg = trimmed.slice(5).trim();
    const argLower = arg.toLowerCase();
    if (!arg || argLower === "on" || arg === "开" || arg === "开启") {
      return { kind: "enable" };
    }
    if (argLower === "off" || arg === "关" || arg === "关闭") {
      return { kind: "disable" };
    }
    return { kind: "enable_with_content", content: arg };
  }
  return { kind: "none" };
}
