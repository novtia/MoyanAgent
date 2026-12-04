import { listen } from "@tauri-apps/api/event";
import {
  appendDelta,
  applyStreamingToolCallDelta,
  applyToolEvent,
  cancellingSessions,
  clearSessionStreaming,
  closingStreamSessions,
  reloadSessionIfViewing,
  scheduleStreamingMessageSync,
  streamingBuffers,
} from "./streaming";
import type {
  GenerationStatusPayload,
  GenerationStreamPayload,
  StreamBuffer,
  SummarySessionPayload,
  ToolEventPayload,
} from "./types";
import { useSession } from "./store";

let generationStreamListenerStarted = false;
let generationStatusListenerStarted = false;
let toolEventListenerStarted = false;
let sessionTitleListenerStarted = false;
let summarySessionListenerStarted = false;

export function ensureGenerationStreamListener() {
  if (!generationStatusListenerStarted) {
    generationStatusListenerStarted = true;
    listen<GenerationStatusPayload>("gen://status", (event) => {
      const sessionId = event.payload?.session_id;
      const phase = event.payload?.phase;
      if (!sessionId || !phase) return;
      const state = useSession.getState();
      const next = { ...state.generationPhaseBySession };
      if (phase === "response") delete next[sessionId];
      else if (
        phase === "retrying" &&
        event.payload?.attempt !== undefined &&
        event.payload?.max_retries !== undefined
      ) {
        next[sessionId] = `retrying:${event.payload.attempt}:${event.payload.max_retries}`;
      } else if (
        phase === "goal_iterating" &&
        event.payload?.iteration !== undefined
      ) {
        const cap = event.payload.max_iterations ?? "inf";
        next[sessionId] = `goal_iterating:${event.payload.iteration}:${cap}`;
      } else if (event.payload?.elapsed_secs !== undefined && (phase === "batch_queued" || phase === "batch_running")) {
        next[sessionId] = `${phase}:${event.payload.elapsed_secs}`;
      } else {
        next[sessionId] = phase;
      }
      useSession.setState({ generationPhaseBySession: next });
    }).catch((error) => {
      generationStatusListenerStarted = false;
      console.warn(error);
    });
  }

  if (!generationStreamListenerStarted) {
    generationStreamListenerStarted = true;
    listen<GenerationStreamPayload>("gen://stream", (event) => {
      const payload = event.payload;
      const sessionId = payload.session_id;
      if (
        !sessionId ||
        cancellingSessions.has(sessionId) ||
        closingStreamSessions.has(sessionId) ||
        !useSession.getState().busyBySession[sessionId]
      ) {
        return;
      }
      const textDelta = payload.text_delta ?? payload.delta ?? "";
      const thinkingDelta = payload.thinking_delta ?? "";
      const stage = payload.stage;
      const goalIteration = payload.goal_iteration ?? null;
      const retry = payload.retry ?? null;
      const toolCallDelta = payload.tool_call_delta ?? null;
      if (
        !textDelta &&
        !thinkingDelta &&
        !stage &&
        !goalIteration &&
        !retry &&
        !toolCallDelta
      )
        return;

      if (textDelta || thinkingDelta || toolCallDelta) {
        const curPhase = useSession.getState().generationPhaseBySession[sessionId];
        if (curPhase?.startsWith("retrying:")) {
          const nextPhase = { ...useSession.getState().generationPhaseBySession };
          delete nextPhase[sessionId];
          useSession.setState({ generationPhaseBySession: nextPhase });
        }
      }

      const requestId = payload.request_message_id || sessionId;
      // A buffer left over from a previous request (e.g. a generation that
      // finished while another session was active) must not leak into this
      // one — start from a clean slate when the requestId doesn't match.
      const existing = streamingBuffers.get(sessionId);
      const prev =
        existing && existing.requestId === requestId
          ? existing
          : { blocks: [], requestId };
      // Always work on a fresh array so React sees a new reference.
      const nextBlocks = prev.blocks.map((b) => ({ ...b }));
      if (stage) {
        nextBlocks.push({
          type: "agent_stage",
          agent_type: stage.agent_type,
          name: stage.name,
          index: stage.index,
        });
      }
      if (goalIteration) {
        nextBlocks.push({
          type: "goal_iteration",
          iteration: goalIteration.iteration,
          max_iterations: goalIteration.max_iterations ?? null,
        });
      }
      if (retry) {
        const retryBlock = {
          type: "retry" as const,
          attempt: retry.attempt,
          max_retries: retry.max_retries,
          delay_ms: retry.delay_ms,
          reason: retry.reason,
        };
        const last = nextBlocks[nextBlocks.length - 1];
        if (last && last.type === "retry") {
          nextBlocks[nextBlocks.length - 1] = retryBlock;
        } else {
          nextBlocks.push(retryBlock);
        }
      }
      if (thinkingDelta) appendDelta(nextBlocks, "thinking", thinkingDelta);
      if (textDelta) appendDelta(nextBlocks, "text", textDelta);
      if (toolCallDelta)
        applyStreamingToolCallDelta(nextBlocks, sessionId, toolCallDelta);
      const next: StreamBuffer = { blocks: nextBlocks, requestId };
      streamingBuffers.set(sessionId, next);
      scheduleStreamingMessageSync(sessionId);
    }).catch((e) => {
      generationStreamListenerStarted = false;
      console.warn(e);
    });
  }

  if (!toolEventListenerStarted) {
    toolEventListenerStarted = true;
    listen<ToolEventPayload>("gen://tool", (event) => {
      const payload = event.payload;
      const sessionId = payload.session_id;
      if (
        !sessionId ||
        cancellingSessions.has(sessionId) ||
        closingStreamSessions.has(sessionId) ||
        !useSession.getState().busyBySession[sessionId]
      ) {
        return;
      }
      const curPhase = useSession.getState().generationPhaseBySession[sessionId];
      if (curPhase?.startsWith("retrying:")) {
        const nextPhase = { ...useSession.getState().generationPhaseBySession };
        delete nextPhase[sessionId];
        useSession.setState({ generationPhaseBySession: nextPhase });
      }
      const requestId = payload.request_message_id || sessionId;
      // Same stale-buffer guard as the gen://stream listener above.
      const existing = streamingBuffers.get(sessionId);
      const prev =
        existing && existing.requestId === requestId
          ? existing
          : { blocks: [], requestId };
      const nextBlocks = prev.blocks.map((b) => ({ ...b }));
      applyToolEvent(nextBlocks, payload, sessionId);
      const next: StreamBuffer = { blocks: nextBlocks, requestId };
      streamingBuffers.set(sessionId, next);
      scheduleStreamingMessageSync(sessionId);
    }).catch((e) => {
      toolEventListenerStarted = false;
      console.warn(e);
    });
  }

  if (!sessionTitleListenerStarted) {
    sessionTitleListenerStarted = true;
    listen<{ session_id: string; title: string }>("session://title", (event) => {
      const sessionId = event.payload?.session_id;
      const title = event.payload?.title;
      if (!sessionId || !title) return;
      const state = useSession.getState();
      useSession.setState({
        sessions: state.sessions.map((s) =>
          s.id === sessionId ? { ...s, title } : s,
        ),
      });
      if (state.activeId === sessionId && state.active) {
        const a = state.active;
        useSession.setState({
          active: { ...a, session: { ...a.session, title } },
        });
      }
    }).catch((e) => {
      sessionTitleListenerStarted = false;
      console.warn(e);
    });
  }

  if (!summarySessionListenerStarted) {
    summarySessionListenerStarted = true;
    listen<SummarySessionPayload>("summary://session", (event) => {
      const payload = event.payload;
      const parentId = payload?.parent_session_id;
      const messageId = payload?.message_id;
      const childId = payload?.child_session_id;
      const status = payload?.status;
      if (!parentId || !messageId || !childId || !status) return;

      useSession.setState((state) => {
        const busyBySession = { ...state.busyBySession };
        const generationPhaseBySession = { ...state.generationPhaseBySession };
        if (status === "running" || status === "refresh") {
          busyBySession[childId] = true;
          generationPhaseBySession[childId] = "request";
        } else {
          delete busyBySession[childId];
          delete generationPhaseBySession[childId];
        }
        let active = state.active;
        if (
          active &&
          state.activeId === parentId &&
          status !== "refresh"
        ) {
          const messages = active.messages.map((m) => {
            if (m.id !== messageId) return m;
            const prev = m.params?.context_summary;
            const nextStatus =
              status === "failed" || status === "completed" || status === "running"
                ? status
                : prev?.status;
            return {
              ...m,
              params: {
                ...(m.params ?? {}),
                context_summary: {
                  text: prev?.text ?? "",
                  created_at: prev?.created_at ?? Date.now(),
                  tokens: prev?.tokens,
                  child_session_id: childId,
                  status: nextStatus,
                },
              },
            };
          });
          active = { ...active, messages };
        }
        return {
          busyBySession,
          generationPhaseBySession,
          busy: state.activeId ? !!busyBySession[state.activeId] : false,
          active,
        };
      });

      if (status === "refresh" || status === "completed" || status === "failed") {
        if (useSession.getState().activeId === childId) {
          clearSessionStreaming(childId);
          void reloadSessionIfViewing(childId);
        }
      }
    }).catch((e) => {
      summarySessionListenerStarted = false;
      console.warn(e);
    });
  }
}
