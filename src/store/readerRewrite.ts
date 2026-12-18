import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../api/tauri";
import type { ModelProvider } from "../types";
import { normalizeReaderPath } from "./reader";
import { useSettings } from "./settings";

export type RewriteMode = "rewrite" | "expand" | "pipeline";
export type RewriteStage = "rewrite" | "expand";
export type RewriteItemStatus = "queued" | "running" | "done" | "error" | "cancelled";

export interface RewriteItem {
  id: string;
  token: string;
  label: string;
  shortLabel: string;
  chunkId?: string;
  chunkIndex?: number;
  mode: RewriteMode;
  status: RewriteItemStatus;
  stage: RewriteStage | null;
  index: number;
  total: number;
  sourceText: string;
  startLine?: number;
  endLine?: number;
  text: string;
  thinking: string;
  error: string | null;
  applied: boolean;
  skipAutoChunk: boolean;
  providerId: string;
  modelId: string;
}

export interface RewriteSession {
  view: "rewrite" | "files";
  mode: RewriteMode;
  selectedId: string | null;
  items: RewriteItem[];
}

export interface EnqueueRewriteInput {
  id?: string;
  label: string;
  shortLabel: string;
  chunkId?: string;
  chunkIndex?: number;
  mode: RewriteMode;
  sourceText: string;
  startLine?: number;
  endLine?: number;
  skipAutoChunk: boolean;
  providerId: string;
  modelId: string;
}

interface ProgressEvent {
  path: string;
  clientToken: string;
  kind: "stage" | "delta" | "thinking" | "done" | "error" | "cancelled";
  stage?: string | null;
  index?: number | null;
  total?: number | null;
  text?: string | null;
  message?: string | null;
}

export interface RewriteModelOption {
  providerId: string;
  modelId: string;
  name: string;
  sdk: string;
}

export function rewriteModelKey(providerId: string, modelId: string) {
  return `${providerId}\u0000${modelId}`;
}

export function rewriteModelOptions(providers: ModelProvider[]): RewriteModelOption[] {
  const out: RewriteModelOption[] = [];
  for (const provider of providers) {
    if (provider.enabled === false) continue;
    for (const model of provider.models) {
      if (!model.capabilities?.includes("rewrite")) continue;
      out.push({
        providerId: provider.id,
        modelId: model.id,
        name: model.name || model.id,
        sdk: provider.sdk ?? "",
      });
    }
  }
  return out;
}

function makeToken(): string {
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

function makeItemId(): string {
  return `rw-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
}

function getConfiguredConcurrency(): number {
  const raw = useSettings.getState().settings?.rewrite?.concurrency ?? 3;
  return Math.max(1, Math.min(16, Math.round(Number.isFinite(raw) ? raw : 3)));
}

export function sessionHasActiveWork(session: RewriteSession | undefined): boolean {
  if (!session) return false;
  return session.items.some((it) => it.status === "running" || it.status === "queued");
}

let listening = false;

export function ensureRewriteEvents() {
  if (listening) return;
  listening = true;
  void listen<ProgressEvent>("rewrite://progress", (event) => {
    useReaderRewrite.getState().apply(event.payload);
  });
}

interface ReaderRewriteState {
  mode: RewriteMode;
  modelKey: string;
  byPath: Record<string, RewriteSession>;
  setMode: (mode: RewriteMode) => void;
  setModelKey: (key: string) => void;
  setView: (path: string, view: "rewrite" | "files") => void;
  selectItem: (path: string, itemId: string) => void;
  /** Enqueue or replace a single item (e.g. one chunk or selection) without cancelling other items. */
  enqueueSingle: (path: string, input: EnqueueRewriteInput) => string;
  /** Replace the session with a full batch of items (e.g. one-click full-text rewrite). */
  replaceWithBatch: (path: string, mode: RewriteMode, inputs: EnqueueRewriteInput[]) => void;
  /** Retry a single item (resets it to queued and pumps concurrency). */
  retryItem: (path: string, itemId: string, overrideModel?: { providerId: string; modelId: string }) => void;
  /** Cancel a single item. */
  cancelItem: (path: string, itemId: string) => void;
  /** Cancel all queued and running items for a path. */
  cancelAll: (path: string) => void;
  /** Clear finished session for a path. */
  clearSession: (path: string) => void;
  /** Allow editing rewritten text directly in the right panel before applying. */
  updateItemText: (path: string, itemId: string, text: string) => void;
  /** Mark one or more items as applied to original. */
  markApplied: (path: string, itemIds: string[]) => void;
  /** Unmark applied state when local rewrite diffs are rejected/undone. */
  unmarkApplied: (path: string, itemIds?: string[], chunkIds?: string[]) => void;
  /** Pump queued items up to configured concurrency. */
  pump: (path: string) => void;
  /** Handle backend `rewrite://progress` events. */
  apply: (event: ProgressEvent) => void;
}

export const useReaderRewrite = create<ReaderRewriteState>((set, get) => ({
  mode: "rewrite",
  modelKey: "",
  byPath: {},

  setMode: (mode) => set({ mode }),
  setModelKey: (modelKey) => set({ modelKey }),

  setView: (path, view) => {
    const key = normalizeReaderPath(path);
    const current = get().byPath[key];
    if (!current) return;
    set({ byPath: { ...get().byPath, [key]: { ...current, view } } });
  },

  selectItem: (path, itemId) => {
    const key = normalizeReaderPath(path);
    const current = get().byPath[key];
    if (!current) return;
    set({
      byPath: {
        ...get().byPath,
        [key]: { ...current, selectedId: itemId, view: "rewrite" },
      },
    });
  },

  enqueueSingle: (path, input) => {
    const key = normalizeReaderPath(path);
    const existingSession = get().byPath[key];
    const items = existingSession ? existingSession.items.slice() : [];

    // If re-running the same frozen chunk, cancel its previous running token (if any) and replace in place.
    const existingIdx =
      input.chunkId != null
        ? items.findIndex((it) => it.chunkId === input.chunkId)
        : -1;
    if (existingIdx >= 0 && items[existingIdx].status === "running") {
      void api.cancelReaderRewrite(items[existingIdx].token).catch(() => {});
    }

    const id = existingIdx >= 0 ? items[existingIdx].id : input.id ?? makeItemId();
    const nextItem: RewriteItem = {
      id,
      token: makeToken(),
      label: input.label,
      shortLabel: input.shortLabel,
      chunkId: input.chunkId,
      chunkIndex: input.chunkIndex,
      mode: input.mode,
      status: "queued",
      stage: null,
      index: 0,
      total: 0,
      sourceText: input.sourceText,
      startLine: input.startLine,
      endLine: input.endLine,
      text: "",
      thinking: "",
      error: null,
      applied: false,
      skipAutoChunk: input.skipAutoChunk,
      providerId: input.providerId,
      modelId: input.modelId,
    };

    if (existingIdx >= 0) {
      items[existingIdx] = nextItem;
    } else {
      items.push(nextItem);
      // Keep chunk items ordered by chunkIndex when all are chunk-based
      if (items.every((it) => it.chunkIndex != null)) {
        items.sort((a, b) => (a.chunkIndex ?? 0) - (b.chunkIndex ?? 0));
      }
    }

    set({
      byPath: {
        ...get().byPath,
        [key]: {
          view: "rewrite",
          mode: input.mode,
          selectedId: id,
          items,
        },
      },
    });
    get().pump(path);
    return id;
  },

  replaceWithBatch: (path, mode, inputs) => {
    const key = normalizeReaderPath(path);
    const prev = get().byPath[key];
    if (prev) {
      for (const it of prev.items) {
        if (it.status === "running") {
          void api.cancelReaderRewrite(it.token).catch(() => {});
        }
      }
    }
    const items: RewriteItem[] = inputs.map((input) => ({
      id: input.id ?? makeItemId(),
      token: makeToken(),
      label: input.label,
      shortLabel: input.shortLabel,
      chunkId: input.chunkId,
      chunkIndex: input.chunkIndex,
      mode: input.mode,
      status: "queued",
      stage: null,
      index: 0,
      total: 0,
      sourceText: input.sourceText,
      startLine: input.startLine,
      endLine: input.endLine,
      text: "",
      thinking: "",
      error: null,
      applied: false,
      skipAutoChunk: input.skipAutoChunk,
      providerId: input.providerId,
      modelId: input.modelId,
    }));
    set({
      byPath: {
        ...get().byPath,
        [key]: {
          view: "rewrite",
          mode,
          selectedId: items[0]?.id ?? null,
          items,
        },
      },
    });
    get().pump(path);
  },

  retryItem: (path, itemId, overrideModel) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session) return;
    const target = session.items.find((it) => it.id === itemId);
    if (!target) return;
    if (target.status === "running") {
      void api.cancelReaderRewrite(target.token).catch(() => {});
    }
    const nextItems = session.items.map((it) =>
      it.id === itemId
        ? {
            ...it,
            token: makeToken(),
            status: "queued" as const,
            stage: null,
            index: 0,
            total: 0,
            text: "",
            thinking: "",
            error: null,
            applied: false,
            providerId: overrideModel?.providerId ?? it.providerId,
            modelId: overrideModel?.modelId ?? it.modelId,
          }
        : it,
    );
    set({
      byPath: {
        ...get().byPath,
        [key]: { ...session, selectedId: itemId, view: "rewrite", items: nextItems },
      },
    });
    get().pump(path);
  },

  cancelItem: (path, itemId) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session) return;
    const target = session.items.find((it) => it.id === itemId);
    if (!target) return;
    if (target.status === "running") {
      void api.cancelReaderRewrite(target.token).catch(() => {});
    }
    if (target.status !== "running" && target.status !== "queued") return;
    const nextItems = session.items.map((it) =>
      it.id === itemId ? { ...it, status: "cancelled" as const } : it,
    );
    set({
      byPath: {
        ...get().byPath,
        [key]: { ...session, items: nextItems },
      },
    });
    get().pump(path);
  },

  cancelAll: (path) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session) return;
    for (const it of session.items) {
      if (it.status === "running") {
        void api.cancelReaderRewrite(it.token).catch(() => {});
      }
    }
    const nextItems = session.items.map((it) =>
      it.status === "running" || it.status === "queued"
        ? { ...it, status: "cancelled" as const }
        : it,
    );
    set({
      byPath: {
        ...get().byPath,
        [key]: { ...session, items: nextItems },
      },
    });
  },

  clearSession: (path) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (session) {
      for (const it of session.items) {
        if (it.status === "running") {
          void api.cancelReaderRewrite(it.token).catch(() => {});
        }
      }
    }
    const next = { ...get().byPath };
    delete next[key];
    set({ byPath: next });
  },

  updateItemText: (path, itemId, text) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session) return;
    set({
      byPath: {
        ...get().byPath,
        [key]: {
          ...session,
          items: session.items.map((it) =>
            it.id === itemId ? { ...it, text, applied: false } : it,
          ),
        },
      },
    });
  },

  markApplied: (path, itemIds) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session || itemIds.length === 0) return;
    const idSet = new Set(itemIds);
    set({
      byPath: {
        ...get().byPath,
        [key]: {
          ...session,
          items: session.items.map((it) =>
            idSet.has(it.id) ? { ...it, applied: true } : it,
          ),
        },
      },
    });
  },

  unmarkApplied: (path, itemIds, chunkIds) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session) return;
    const idSet = itemIds && itemIds.length > 0 ? new Set(itemIds) : null;
    const chunkSet = chunkIds && chunkIds.length > 0 ? new Set(chunkIds) : null;
    if (!idSet && !chunkSet) return;
    let changed = false;
    const nextItems = session.items.map((it) => {
      const matched =
        (idSet != null && idSet.has(it.id)) ||
        (chunkSet != null && it.chunkId != null && chunkSet.has(it.chunkId));
      if (matched && it.applied) {
        changed = true;
        return { ...it, applied: false };
      }
      return it;
    });
    if (!changed) return;
    set({
      byPath: {
        ...get().byPath,
        [key]: {
          ...session,
          items: nextItems,
        },
      },
    });
  },

  pump: (path) => {
    const key = normalizeReaderPath(path);
    const session = get().byPath[key];
    if (!session) return;
    const concurrency = getConfiguredConcurrency();
    let runningCount = session.items.filter((it) => it.status === "running").length;
    if (runningCount >= concurrency) return;

    const toLaunch: RewriteItem[] = [];
    const nextItems = session.items.map((it) => {
      if (it.status === "queued" && runningCount < concurrency) {
        runningCount += 1;
        const launched: RewriteItem = {
          ...it,
          status: "running",
          error: null,
        };
        toLaunch.push(launched);
        return launched;
      }
      return it;
    });

    if (toLaunch.length === 0) return;

    set({
      byPath: {
        ...get().byPath,
        [key]: { ...session, items: nextItems },
      },
    });

    for (const item of toLaunch) {
      const trimmed = item.sourceText.trim();
      void api
        .startReaderRewrite({
          path,
          text: trimmed,
          mode: item.mode,
          providerId: item.providerId,
          modelId: item.modelId,
          clientToken: item.token,
          skipAutoChunk: item.skipAutoChunk,
        })
        .catch((err) => {
          const curSession = get().byPath[key];
          if (!curSession) return;
          const curItem = curSession.items.find(
            (x) => x.id === item.id && x.token === item.token,
          );
          if (!curItem || curItem.status !== "running") return;
          set({
            byPath: {
              ...get().byPath,
              [key]: {
                ...curSession,
                items: curSession.items.map((x) =>
                  x.id === item.id && x.token === item.token
                    ? { ...x, status: "error", error: String(err) }
                    : x,
                ),
              },
            },
          });
          get().pump(path);
        });
    }
  },

  apply: (event) => {
    const key = normalizeReaderPath(event.path);
    const session = get().byPath[key];
    if (!session) return;
    const idx = session.items.findIndex((it) => it.token === event.clientToken);
    if (idx < 0) return;
    const current = session.items[idx];

    let updated: RewriteItem | null = null;
    let shouldPump = false;

    if (event.kind === "stage") {
      const stage: RewriteStage | null =
        event.stage === "expand" || event.stage === "rewrite"
          ? event.stage
          : current.stage;
      updated = {
        ...current,
        status: "running",
        stage,
        index: event.index ?? current.index,
        total: event.total ?? current.total,
        error: null,
      };
    } else if (event.kind === "thinking") {
      const piece = event.text ?? "";
      if (!piece) return;
      updated = { ...current, thinking: current.thinking + piece };
    } else if (event.kind === "delta") {
      updated = { ...current, text: current.text + (event.text ?? "") };
    } else if (event.kind === "done") {
      updated = {
        ...current,
        status: "done",
        text: event.text ?? current.text,
        error: null,
      };
      shouldPump = true;
    } else if (event.kind === "error") {
      updated = {
        ...current,
        status: "error",
        error: event.message?.trim() || "改文失败",
      };
      shouldPump = true;
    } else if (event.kind === "cancelled") {
      updated = {
        ...current,
        status: "cancelled",
      };
      shouldPump = true;
    }

    if (!updated) return;
    const nextItems = session.items.slice();
    nextItems[idx] = updated;
    set({
      byPath: {
        ...get().byPath,
        [key]: { ...session, items: nextItems },
      },
    });
    if (shouldPump) {
      get().pump(event.path);
    }
  },
}));
