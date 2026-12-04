import { startTransition } from "react";
import { api } from "../../api/tauri";
import type { AssistantBlock, MessageAbs } from "../../types";
import {
  type PendingAskUser,
  parseAskUserInput,
} from "../../components/chat/askUser";
import { getStreamingInputFields } from "../toolRegistry";
import { askUserPendingBySession } from "./drafts";
import type { StreamBuffer, ToolEventPayload } from "./types";
import { useSession } from "./store";

export const streamingBuffers = new Map<string, StreamBuffer>();

/** Sessions the user interrupted; ignore late stream events until the invoke returns. */
export const cancellingSessions = new Set<string>();

/**
 * Sessions whose generation invoke has settled and are now reloading from DB.
 * Blocks late queued `gen://stream` / `gen://tool` IPC events during the brief
 * window before `busyBySession[sid]` flips to `false`.
 */
export const closingStreamSessions = new Set<string>();

/**
 * Append a text/thinking delta to a block list.
 * Text: merge with trailing text block, else push.
 * Thinking: merge into the current segment's thinking block (after the last
 * tool_use / agent_stage), or insert at the segment head so late-arriving
 * reasoning (common on Volcengine Responses) still appears above the answer.
 * Mutates `blocks` in place.
 */
export function appendDelta(
  blocks: AssistantBlock[],
  kind: "text" | "thinking",
  delta: string,
) {
  if (!delta) return;

  if (kind === "thinking") {
    let segmentStart = 0;
    for (let i = blocks.length - 1; i >= 0; i--) {
      const t = blocks[i].type;
      if (t === "tool_use" || t === "agent_stage" || t === "retry") {
        segmentStart = i + 1;
        break;
      }
    }
    const now = Date.now();
    for (let i = segmentStart; i < blocks.length; i++) {
      const b = blocks[i];
      if (b.type === "thinking") {
        b.content = `${b.content}${delta}`;
        // Mirrors `append_thinking_delta_block` on the Rust side, which stamps
        // the copy that gets persisted. This one only has to carry the live
        // bubble until the DB reload swaps in the authoritative blocks.
        if (b.started_at !== undefined) {
          b.duration_ms = Math.max(0, now - b.started_at);
        }
        return;
      }
    }
    blocks.splice(segmentStart, 0, {
      type: "thinking",
      content: delta,
      started_at: now,
      duration_ms: 0,
    });
    return;
  }

  const last = blocks[blocks.length - 1];
  if (last && last.type === "text") {
    last.content = `${last.content}${delta}`;
    return;
  }
  blocks.push({ type: "text", content: delta });
}

/** Accumulated raw `arguments` JSON string per streaming tool call. */
const toolCallArgBuffers = new Map<string, string>();

function toolCallArgKey(sessionId: string, id: string): string {
  return `${sessionId}:${id}`;
}

export function clearToolCallArgBuffers(sessionId: string) {
  const prefix = `${sessionId}:`;
  for (const key of toolCallArgBuffers.keys()) {
    if (key.startsWith(prefix)) toolCallArgBuffers.delete(key);
  }
}

export function clearSessionStreaming(sessionId: string) {
  cancelStreamFlushRaf(sessionId);
  streamingBuffers.delete(sessionId);
  clearToolCallArgBuffers(sessionId);
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * Extract a string-valued field from a possibly-incomplete JSON object string.
 * Returns the (partial) decoded value when the field is present, even if the
 * closing quote hasn't streamed in yet; `undefined` if the key isn't found.
 */
function extractJsonStringField(raw: string, key: string): string | undefined {
  const opener = new RegExp(`"${escapeRegExp(key)}"\\s*:\\s*"`);
  const m = opener.exec(raw);
  if (!m) return undefined;
  let i = m.index + m[0].length;
  let out = "";
  while (i < raw.length) {
    const ch = raw[i];
    if (ch === "\\") {
      const next = raw[i + 1];
      if (next === undefined) break; // dangling escape at buffer end
      switch (next) {
        case "n":
          out += "\n";
          break;
        case "t":
          out += "\t";
          break;
        case "r":
          out += "\r";
          break;
        case "b":
          out += "\b";
          break;
        case "f":
          out += "\f";
          break;
        case "/":
          out += "/";
          break;
        case '"':
          out += '"';
          break;
        case "\\":
          out += "\\";
          break;
        case "u": {
          const hex = raw.slice(i + 2, i + 6);
          if (hex.length < 4) return out; // incomplete \uXXXX at buffer end
          const code = Number.parseInt(hex, 16);
          if (!Number.isNaN(code)) out += String.fromCharCode(code);
          i += 6;
          continue;
        }
        default:
          out += next;
          break;
      }
      i += 2;
      continue;
    }
    if (ch === '"') return out; // closing quote -> complete value
    out += ch;
    i += 1;
  }
  return out; // buffer ended before closing quote -> partial value
}

/** Build a partial tool input object from the buffered arguments string. */
function buildStreamingToolInput(
  fields: readonly string[],
  raw: string,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    out[field] = extractJsonStringField(raw, field);
  }
  return out;
}

/**
 * Apply a live tool-call argument fragment to the block list. Creates a pending
 * `tool_use` block on first sight (keyed by id) and refreshes its partial input
 * on every subsequent fragment. Only tools that declare `streamingInputFields`
 * in backend `ToolSpec.uiMeta` are rendered live; others surface via the
 * terminal `gen://tool` event.
 */
export function applyStreamingToolCallDelta(
  blocks: AssistantBlock[],
  sessionId: string,
  delta: { id: string; name: string; arguments: string },
) {
  const { id, name, arguments: fragment } = delta;
  if (!id || !name) return;
  const fields = getStreamingInputFields(name);
  if (!fields || fields.length === 0) return;

  const key = toolCallArgKey(sessionId, id);
  const raw = (toolCallArgBuffers.get(key) ?? "") + (fragment ?? "");
  toolCallArgBuffers.set(key, raw);

  const input = buildStreamingToolInput(fields, raw);

  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i];
    if (b.type === "tool_use" && b.id === id) {
      // Gemini synthesises `gemini-1`, `gemini-2`, … per model round.
      // A later round must not mutate a call that already finished.
      if (b.status === "success" || b.status === "error") continue;
      blocks[i] = { ...b, input, streaming: true };
      return;
    }
  }
  blocks.push({
    type: "tool_use",
    id,
    tool: name,
    input,
    status: "pending",
    streaming: true,
  });
}

function activatePendingAskUser(
  sessionId: string,
  blockId: string,
  input: unknown,
) {
  const questions = parseAskUserInput(input);
  if (questions.length === 0) return;
  const pending: PendingAskUser = {
    sessionId,
    blockId,
    questions,
    activeIndex: 0,
    answers: {},
  };
  askUserPendingBySession.set(sessionId, pending);
  const state = useSession.getState();
  if (state.activeId !== sessionId) return;
  setTimeout(() => {
    useSession.setState({
      pendingAskUser: pending,
      composer: { ...useSession.getState().composer, prompt: "" },
    });
    window.dispatchEvent(new CustomEvent("atelier:focus-composer"));
  }, 0);
}

export function applyToolEvent(
  blocks: AssistantBlock[],
  event: ToolEventPayload,
  sessionId?: string,
) {
  if (event.type === "tool_use") {
    // Reconcile with a block that was pre-created while its input streamed in:
    // replace the partial input with the authoritative one and stop streaming.
    if (sessionId) toolCallArgBuffers.delete(toolCallArgKey(sessionId, event.id));
    for (let i = blocks.length - 1; i >= 0; i--) {
      const b = blocks[i];
      if (b.type === "tool_use" && b.id === event.id) {
        // Skip settled cards: Gemini reuses `gemini-N` each agent loop
        // round, so a new Read must append instead of replacing ListFiles.
        if (b.status === "success" || b.status === "error") continue;
        const prevInput =
          b.input && typeof b.input === "object"
            ? (b.input as Record<string, unknown>)
            : {};
        const nextInput =
          event.input && typeof event.input === "object"
            ? (event.input as Record<string, unknown>)
            : {};
        const input = { ...prevInput, ...nextInput };
        // Keep streamed doc fields when the final payload fails validation
        // (e.g. content sent as non-string) so the UI can still show them.
        if (
          event.tool === "CreateDoc" &&
          typeof input.content !== "string" &&
          typeof prevInput.content === "string"
        ) {
          input.content = prevInput.content;
        }
        if (
          event.tool === "CreateDoc" &&
          typeof input.title !== "string" &&
          typeof prevInput.title === "string"
        ) {
          input.title = prevInput.title;
        }
        if (event.tool === "Edit") {
          if (
            typeof input.old_string !== "string" &&
            typeof prevInput.old_string === "string"
          ) {
            input.old_string = prevInput.old_string;
          }
          if (
            typeof input.new_string !== "string" &&
            typeof prevInput.new_string === "string"
          ) {
            input.new_string = prevInput.new_string;
          }
          if (
            typeof input.path !== "string" &&
            typeof prevInput.path === "string"
          ) {
            input.path = prevInput.path;
          }
        }
        blocks[i] = {
          ...b,
          tool: event.tool,
          input,
          status: "pending",
          streaming: false,
        };
        if (sessionId && event.tool === "AskUser") {
          activatePendingAskUser(sessionId, event.id, input);
        }
        return;
      }
    }
    blocks.push({
      type: "tool_use",
      id: event.id,
      tool: event.tool,
      input: event.input,
      status: "pending",
    });
    if (sessionId && event.tool === "AskUser") {
      activatePendingAskUser(sessionId, event.id, event.input);
    }
    return;
  }
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i];
    if (b.type === "tool_use" && b.id === event.id) {
      const outObj =
        event.output && typeof event.output === "object"
          ? (event.output as Record<string, unknown>)
          : null;
      const keepPending =
        !!event.keep_pending ||
        (event.tool === "Agent" &&
          !event.is_error &&
          outObj?.status === "running");
      if (keepPending) {
        blocks[i] = {
          ...b,
          status: "pending",
          output: event.output,
        };
        const childId =
          typeof outObj?.child_session_id === "string"
            ? outObj.child_session_id
            : null;
        if (childId) {
          markChildSessionBusy(childId, true);
        }
        return;
      }
      blocks[i] = {
        ...b,
        status: event.is_error ? "error" : "success",
        output: event.output,
        is_error: event.is_error || undefined,
      };
      if (b.tool === "Agent") {
        const prevOut =
          b.output && typeof b.output === "object"
            ? (b.output as Record<string, unknown>)
            : null;
        const childId =
          (typeof outObj?.child_session_id === "string"
            ? outObj.child_session_id
            : null) ||
          (typeof prevOut?.child_session_id === "string"
            ? prevOut.child_session_id
            : null);
        if (childId) {
          // Preserve child_session_id on error payloads so the card stays openable.
          const cur = blocks[i];
          if (
            event.is_error &&
            outObj &&
            typeof outObj.child_session_id !== "string" &&
            cur.type === "tool_use"
          ) {
            blocks[i] = {
              ...cur,
              output: { ...outObj, child_session_id: childId },
            };
          }
          markChildSessionBusy(childId, false);
          void reloadSessionIfViewing(childId);
        }
      }
      if (b.tool === "AskUser" && sessionId) {
        askUserPendingBySession.delete(sessionId);
        const state = useSession.getState();
        if (
          state.pendingAskUser?.sessionId === sessionId &&
          state.pendingAskUser.blockId === event.id
        ) {
          useSession.setState({ pendingAskUser: null });
        }
      }
      return;
    }
  }
}

/** Mark a temp child session busy so switchTo can restore its stream buffer. */
function markChildSessionBusy(sessionId: string, busy: boolean) {
  useSession.setState((state) => {
    const busyBySession = { ...state.busyBySession };
    if (busy) busyBySession[sessionId] = true;
    else delete busyBySession[sessionId];
    const generationPhaseBySession = { ...state.generationPhaseBySession };
    if (!busy) delete generationPhaseBySession[sessionId];
    return {
      busyBySession,
      generationPhaseBySession,
      busy: state.activeId ? !!busyBySession[state.activeId] : false,
    };
  });
}

export async function reloadSessionIfViewing(sessionId: string) {
  clearSessionStreaming(sessionId);
  const state = useSession.getState();
  if (state.activeId !== sessionId) return;
  try {
    const persisted =
      state.active?.messages.filter((m) => !m.id.startsWith("tmp-")) ?? [];
    const aroundId =
      persisted.length > 0 ? persisted[persisted.length - 1].id : null;
    const [data, outline, media] = await Promise.all([
      api.loadSessionWindow(sessionId, aroundId, 60),
      api.listMessageOutline(sessionId).catch(() => state.outline),
      api.listSessionMedia(sessionId).catch(() => state.sessionMedia),
    ]);
    if (useSession.getState().activeId !== sessionId) return;
    useSession.setState({
      active: data,
      outline,
      sessionMedia: media,
      messagesWindowHasMoreBefore:
        outline.length >
        data.messages.filter((m) => !m.id.startsWith("tmp-")).length,
      busy: !!useSession.getState().busyBySession[sessionId],
    });
  } catch (e) {
    console.warn(e);
  }
}

/** Apply a stream buffer as a temporary assistant message into active messages. */
export function applyStreamBufferToMessages(
  messages: MessageAbs[],
  sessionId: string,
  buf: StreamBuffer,
): MessageAbs[] {
  const messageId = `tmp-assistant-${buf.requestId}`;
  const kept = messages.filter(
    (m) => m.id === messageId || !m.id.startsWith("tmp-assistant-"),
  );
  const idx = kept.findIndex((m) => m.id === messageId);
  const text = buf.blocks
    .filter((b): b is { type: "text"; content: string } => b.type === "text")
    .map((b) => b.content)
    .join("");
  const thinking = buf.blocks
    .filter(
      (b): b is { type: "thinking"; content: string } => b.type === "thinking",
    )
    .map((b) => b.content)
    .join("");
  const tmpMsg: MessageAbs = {
    id: messageId,
    session_id: sessionId,
    role: "assistant",
    text: text || null,
    params: {
      ...(thinking ? { thinking_content: thinking } : {}),
      blocks: buf.blocks.map((b) => ({ ...b })),
    },
    created_at: Date.now(),
    images: [],
  };
  if (idx >= 0) {
    const next = [...kept];
    next[idx] = tmpMsg;
    return next;
  }
  return [...kept, tmpMsg];
}

/**
 * Mutate the live `active.messages` slot for a session so the streaming
 * tmp-assistant message reflects the latest StreamBuffer. Both listeners
 * funnel through this so they always agree on the message shape.
 */
function syncStreamingMessage(sessionId: string) {
  // Low-priority update so clicks, drags, and session switches stay responsive.
  startTransition(() => {
    const state = useSession.getState();
    if (state.activeId !== sessionId || !state.active) return;
    const buf = streamingBuffers.get(sessionId);
    if (!buf) return;
    const messages = applyStreamBufferToMessages(
      state.active.messages,
      sessionId,
      buf,
    );
    useSession.setState({
      active: {
        ...state.active,
        messages,
      },
    });
  });
}

/** Coalesce high-frequency stream deltas to one React commit per animation frame. */
const streamFlushRafBySession = new Map<string, number>();

export function cancelStreamFlushRaf(sessionId: string) {
  const rafId = streamFlushRafBySession.get(sessionId);
  if (rafId != null) {
    cancelAnimationFrame(rafId);
    streamFlushRafBySession.delete(sessionId);
  }
}

export function scheduleStreamingMessageSync(sessionId: string) {
  if (streamFlushRafBySession.has(sessionId)) return;
  const rafId = requestAnimationFrame(() => {
    streamFlushRafBySession.delete(sessionId);
    if (streamingBuffers.has(sessionId)) syncStreamingMessage(sessionId);
  });
  streamFlushRafBySession.set(sessionId, rafId);
}

/** Flush any pending frame batch immediately (stop, cancel, session restore). */
function flushStreamingMessageSync(sessionId: string) {
  cancelStreamFlushRaf(sessionId);
  if (streamingBuffers.has(sessionId)) syncStreamingMessage(sessionId);
}

/** Stop streaming indicators and freeze in-flight tool cards the moment the user hits Stop. */
export function freezeStreamingUi(sessionId: string) {
  const buf = streamingBuffers.get(sessionId);
  if (!buf) return;
  const nextBlocks = buf.blocks.map((b) => {
    if (b.type === "tool_use" && b.status === "pending") {
      return {
        ...b,
        status: "error" as const,
        is_error: true,
        output: "Cancelled",
      };
    }
    return { ...b };
  });
  const next: StreamBuffer = { ...buf, blocks: nextBlocks };
  streamingBuffers.set(sessionId, next);
  flushStreamingMessageSync(sessionId);
}
