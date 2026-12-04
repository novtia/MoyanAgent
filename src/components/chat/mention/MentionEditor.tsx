import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
} from "react";
import { useFileExplorer } from "../../../store/fileExplorer";
import {
  isMultiLineReaderSelection,
  isPathInProject,
  isReaderSelectionForProject,
  matchRememberedReaderSelection,
  parseReaderSelectionHtml,
  READER_SELECTION_MIME,
  type ReaderSelectionPayload,
} from "../../../utils/readerSelection";
import {
  buildMentionNodes,
  collectMentions,
  createMentionNode,
  ensureCaretInTextNode,
  mediaMentionDisplayLabel,
  mediaMentionIndex,
  mediaMentionKind,
  mediaMentionLabel,
  moveCaretToEnd,
  normalizeMentionPath,
  normalizeMentionRange,
  parseMentionAt,
  serializeMentions,
  type MediaMentionKind,
  type MentionMediaRenderData,
  type MentionRange,
} from "./core";
import { createSkillCiteNode, type SkillCiteRef } from "./skillCite";

export interface MentionEditorHandle {
  focus: () => void;
  insertMention: (
    absPath: string,
    isDir?: boolean,
    range?: MentionRange,
  ) => void;
  insertMediaMention: (kind: MediaMentionKind) => string | null;
  insertSkillCite: (ref: SkillCiteRef) => void;
  replaceMentionTrigger: (
    absPath: string,
    isDir?: boolean,
    moveExisting?: boolean,
  ) => void;
  replaceSkillCiteTrigger: (ref: SkillCiteRef) => void;
  replaceSlashTrigger: (replacement: string) => void;
  removeMention: (path: string, notify?: boolean) => boolean;
  removeAllMentions: (path: string, notify?: boolean) => boolean;
  rememberSelection: () => void;
}

export interface MentionTriggerAnchor {
  left: number;
  top: number;
  bottom: number;
}

export interface SlashTriggerAnchor {
  left: number;
  top: number;
  bottom: number;
  query: string;
}

export interface MentionEditorProps {
  /** Plain text value, mentions serialized as `@<path>`. */
  value: string;
  /** Mention paths present in `value`, for unambiguous chip rebuilds. */
  mentions: string[];
  onChange: (text: string, mentions: string[]) => void;
  onSubmit?: () => void;
  placeholder: string;
  disabled?: boolean;
  className?: string;
  autoFocus?: boolean;
  onRemoveMention?: (path: string, hasRemaining: boolean) => void;
  onMentionTrigger?: (anchor: MentionTriggerAnchor | null) => void;
  onSlashTrigger?: (anchor: SlashTriggerAnchor | null) => void;
  /** Return true if the key event was handled by an open slash menu. */
  onSlashKeyDown?: (e: React.KeyboardEvent<HTMLDivElement>) => boolean;
  mediaByPath?: Record<string, MentionMediaRenderData>;
}

/**
 * Controlled contenteditable field with inline `@file` mention chips.
 *
 * `value` (plain text, chips serialized as `@<path>`) plus `mentions` (paths,
 * for unambiguous rebuild) are the source of truth. Local typing serializes to
 * `onChange` without rewriting the DOM (keeps the caret stable); external value
 * changes rebuild the DOM from text + mentions.
 */
export const MentionEditor = forwardRef<MentionEditorHandle, MentionEditorProps>(
  function MentionEditor(
    {
      value,
      mentions,
      onChange,
      onSubmit,
      placeholder,
      disabled,
      className,
      autoFocus,
      onRemoveMention,
      onMentionTrigger,
      onSlashTrigger,
      onSlashKeyDown,
      mediaByPath = {},
    },
    forwardedRef,
  ) {
    const rootRef = useRef<HTMLDivElement | null>(null);
    const lastSerializedRef = useRef<string>("");
    const lastMentionsRef = useRef<string[]>([]);
    const didInitRef = useRef(false);
    const savedRangeRef = useRef<Range | null>(null);
    const triggerRangeRef = useRef<Range | null>(null);
    const slashTriggerRangeRef = useRef<Range | null>(null);

    const updateEmptyState = useCallback((root: HTMLElement, text: string) => {
      root.setAttribute("data-empty", text.length === 0 ? "true" : "false");
    }, []);

    const syncFromDom = useCallback(() => {
      const root = rootRef.current;
      if (!root) return;
      const text = serializeMentions(root);
      const nextMentions = collectMentions(root);
      lastSerializedRef.current = text;
      lastMentionsRef.current = nextMentions;
      updateEmptyState(root, text);
      onChange(text, nextMentions);
    }, [onChange, updateEmptyState]);

    const rememberSelection = useCallback(() => {
      const root = rootRef.current;
      const selection = window.getSelection();
      if (
        !root ||
        !selection ||
        selection.rangeCount === 0 ||
        !root.contains(selection.anchorNode)
      ) {
        return;
      }
      savedRangeRef.current = selection.getRangeAt(0).cloneRange();
    }, []);

    const updateMentionTrigger = useCallback(() => {
      const root = rootRef.current;
      const selection = window.getSelection();
      const close = () => {
        if (triggerRangeRef.current) {
          triggerRangeRef.current = null;
          onMentionTrigger?.(null);
        }
      };
      if (
        !root ||
        !selection ||
        selection.rangeCount === 0 ||
        !selection.isCollapsed ||
        !root.contains(selection.anchorNode)
      ) {
        close();
        return;
      }

      const caret = selection.getRangeAt(0);
      const container = caret.startContainer;
      const offset = caret.startOffset;
      if (
        container.nodeType !== Node.TEXT_NODE ||
        offset < 1 ||
        container.textContent?.charAt(offset - 1) !== "@"
      ) {
        close();
        return;
      }

      const triggerRange = document.createRange();
      triggerRange.setStart(container, offset - 1);
      triggerRange.setEnd(container, offset);
      triggerRangeRef.current = triggerRange;
      savedRangeRef.current = caret.cloneRange();

      const triggerRect = triggerRange.getBoundingClientRect();
      const caretRect = caret.getBoundingClientRect();
      const rect =
        triggerRect.width || triggerRect.height ? triggerRect : caretRect;
      onMentionTrigger?.({
        left: rect.right || rect.left,
        top: rect.top,
        bottom: rect.bottom,
      });
    }, [onMentionTrigger]);

    const updateSlashTrigger = useCallback(() => {
      if (!onSlashTrigger) return;
      const root = rootRef.current;
      const selection = window.getSelection();
      const close = () => {
        if (slashTriggerRangeRef.current) {
          slashTriggerRangeRef.current = null;
          onSlashTrigger(null);
        }
      };
      if (
        !root ||
        !selection ||
        selection.rangeCount === 0 ||
        !selection.isCollapsed ||
        !root.contains(selection.anchorNode)
      ) {
        close();
        return;
      }
      const caret = selection.getRangeAt(0);
      const container = caret.startContainer;
      const offset = caret.startOffset;
      if (container.nodeType !== Node.TEXT_NODE || offset < 1) {
        close();
        return;
      }
      // Only trigger when the slash token is at the very start of the editor
      // (no preceding non-empty text or chip nodes before this text node).
      let prev = container.previousSibling;
      while (prev) {
        if ((prev.textContent ?? "").length > 0 || prev.nodeType === Node.ELEMENT_NODE) {
          close();
          return;
        }
        prev = prev.previousSibling;
      }
      if (container.parentNode !== root) {
        close();
        return;
      }
      const beforeCaret = (container.textContent ?? "").slice(0, offset);
      const match = beforeCaret.match(/^\/([a-zA-Z]*)$/);
      if (!match) {
        close();
        return;
      }
      const slashRange = document.createRange();
      slashRange.setStart(container, 0);
      slashRange.setEnd(container, offset);
      slashTriggerRangeRef.current = slashRange;
      savedRangeRef.current = caret.cloneRange();

      const slashRect = slashRange.getBoundingClientRect();
      const caretRect = caret.getBoundingClientRect();
      const rect = slashRect.width || slashRect.height ? slashRect : caretRect;
      onSlashTrigger({
        left: rect.left,
        top: rect.top,
        bottom: rect.bottom,
        query: match[1] ?? "",
      });
    }, [onSlashTrigger]);

    const insertMentionAtSelection = useCallback(
      (
        rawPath: string,
        isDir?: boolean,
        media?: MentionMediaRenderData,
        mentionRange?: MentionRange | null,
      ): string | null => {
        const root = rootRef.current;
        if (!root) return null;
        const cleanPath = normalizeMentionPath(rawPath);
        const selection = window.getSelection();
        const liveRange =
          selection &&
          selection.rangeCount > 0 &&
          root.contains(selection.anchorNode)
            ? selection.getRangeAt(0)
            : null;
        root.focus();
        const savedRange = savedRangeRef.current;
        let range: Range;
        if (
          liveRange &&
          root.contains(liveRange.commonAncestorContainer)
        ) {
          range = liveRange;
        } else if (
          savedRange &&
          root.contains(savedRange.commonAncestorContainer)
        ) {
          range = savedRange.cloneRange();
        } else {
          range = document.createRange();
          range.selectNodeContents(root);
          range.collapse(false);
        }
        range.deleteContents();
        const space = document.createTextNode(" ");
        const mention = createMentionNode(
          cleanPath,
          isDir,
          media,
          mentionRange,
        );
        range.insertNode(space);
        range.insertNode(mention);
        range.setStartAfter(space);
        range.collapse(true);
        selection?.removeAllRanges();
        selection?.addRange(range);
        savedRangeRef.current = range.cloneRange();
        syncFromDom();
        return cleanPath;
      },
      [syncFromDom],
    );

    const insertSkillCiteAtSelection = useCallback(
      (ref: SkillCiteRef): void => {
        const root = rootRef.current;
        if (!root) return;
        const selection = window.getSelection();
        const liveRange =
          selection &&
          selection.rangeCount > 0 &&
          root.contains(selection.anchorNode)
            ? selection.getRangeAt(0)
            : null;
        root.focus();
        const savedRange = savedRangeRef.current;
        let range: Range;
        if (
          liveRange &&
          root.contains(liveRange.commonAncestorContainer)
        ) {
          range = liveRange;
        } else if (
          savedRange &&
          root.contains(savedRange.commonAncestorContainer)
        ) {
          range = savedRange.cloneRange();
        } else {
          range = document.createRange();
          range.selectNodeContents(root);
          range.collapse(false);
        }
        range.deleteContents();
        const space = document.createTextNode(" ");
        const chip = createSkillCiteNode(ref);
        range.insertNode(space);
        range.insertNode(chip);
        range.setStartAfter(space);
        range.collapse(true);
        selection?.removeAllRanges();
        selection?.addRange(range);
        savedRangeRef.current = range.cloneRange();
        syncFromDom();
      },
      [syncFromDom],
    );

    const tryInsertReaderSelection = useCallback(
      (payload: ReaderSelectionPayload): boolean => {
        if (!isMultiLineReaderSelection(payload)) return false;
        // Never turn another project's file into a card; paste as plain text.
        if (
          !isReaderSelectionForProject(
            payload,
            useFileExplorer.getState().projectRoot,
            useFileExplorer.getState().sessionId,
          )
        ) {
          return false;
        }
        const range = normalizeMentionRange({
          from: payload.paragraphFrom,
          to: payload.paragraphTo,
        });
        if (!range) return false;
        const path = normalizeMentionPath(payload.path);
        insertMentionAtSelection(path, false, mediaByPath[path], range);
        return true;
      },
      [insertMentionAtSelection, mediaByPath],
    );

    const compactMediaMentionIndexes = useCallback(
      (root: HTMLElement, removedPath: string) => {
        const kind = mediaMentionKind(removedPath);
        const removedIndex = mediaMentionIndex(removedPath);
        if (!kind || !removedIndex) return;
        root
          .querySelectorAll<HTMLElement>(".composer-mention")
          .forEach((mention) => {
            const path = mention.dataset.path;
            if (!path || mediaMentionKind(path) !== kind) return;
            const index = mediaMentionIndex(path);
            if (!index || index <= removedIndex) return;
            const nextPath = mediaMentionLabel(kind, index - 1);
            const displayLabel = mediaMentionDisplayLabel(nextPath);
            mention.dataset.path = nextPath;
            mention.setAttribute("title", displayLabel);
            const label = mention.querySelector<HTMLElement>(
              ".composer-mention-label",
            );
            if (label) label.textContent = displayLabel;
          });
      },
      [],
    );

    // Seed the DOM on mount (with optional autofocus), then rebuild only when
    // the external value diverges from what we last serialized.
    useEffect(() => {
      const root = rootRef.current;
      if (!root) return;
      if (!didInitRef.current) {
        didInitRef.current = true;
        root.replaceChildren(
          ...buildMentionNodes(value, mentions, mediaByPath),
        );
        savedRangeRef.current = null;
        lastMentionsRef.current = collectMentions(root);
        lastSerializedRef.current = value;
        updateEmptyState(root, value);
        if (autoFocus) {
          root.focus();
          moveCaretToEnd(root);
        }
        return;
      }
      if (value === lastSerializedRef.current) return;
      root.replaceChildren(
        ...buildMentionNodes(value, mentions, mediaByPath),
      );
      savedRangeRef.current = null;
      lastMentionsRef.current = collectMentions(root);
      lastSerializedRef.current = value;
      updateEmptyState(root, value);
      if (document.activeElement === root) moveCaretToEnd(root);
    }, [value, mentions, mediaByPath, autoFocus, updateEmptyState]);

    useImperativeHandle(
      forwardedRef,
      () => ({
        focus: () => {
          const root = rootRef.current;
          if (!root) return;
          root.focus();
          moveCaretToEnd(root);
          rememberSelection();
        },
        insertMention: (
          absPath: string,
          isDir?: boolean,
          range?: MentionRange,
        ) => {
          const root = rootRef.current;
          if (!root) return;
          const cleanPath = normalizeMentionPath(absPath);
          insertMentionAtSelection(
            cleanPath,
            isDir,
            mediaByPath[cleanPath],
            range,
          );
        },
        insertMediaMention: (kind: MediaMentionKind) => {
          const root = rootRef.current;
          if (!root) return null;
          const maxIndex = collectMentions(root).reduce((max, path) => {
            if (mediaMentionKind(path) !== kind) return max;
            return Math.max(max, mediaMentionIndex(path) ?? 0);
          }, 0);
          const label = mediaMentionLabel(kind, maxIndex + 1);
          return insertMentionAtSelection(
            label,
            undefined,
            mediaByPath[label],
          );
        },
        insertSkillCite: (ref: SkillCiteRef) => {
          insertSkillCiteAtSelection(ref);
        },
        replaceMentionTrigger: (
          absPath: string,
          isDir?: boolean,
          moveExisting = false,
        ) => {
          const root = rootRef.current;
          const cleanPath = normalizeMentionPath(absPath);
          const triggerRange = triggerRangeRef.current;
          if (
            !root ||
            !triggerRange ||
            !root.contains(triggerRange.commonAncestorContainer)
          ) {
            insertMentionAtSelection(
              cleanPath,
              isDir,
              mediaByPath[cleanPath],
            );
            onMentionTrigger?.(null);
            return;
          }

          if (moveExisting) {
            const existing = Array.from(
              root.querySelectorAll<HTMLElement>(".composer-mention"),
            ).find((item) => item.dataset.path === cleanPath);
            if (existing) {
              const trailing = existing.nextSibling;
              existing.remove();
              if (
                trailing?.nodeType === Node.TEXT_NODE &&
                trailing.textContent?.startsWith(" ")
              ) {
                trailing.textContent = trailing.textContent.slice(1);
                if (!trailing.textContent) trailing.remove();
              }
            }
          }

          triggerRange.deleteContents();
          triggerRange.collapse(true);
          root.focus();
          const selection = window.getSelection();
          selection?.removeAllRanges();
          selection?.addRange(triggerRange);
          savedRangeRef.current = triggerRange.cloneRange();
          triggerRangeRef.current = null;
          insertMentionAtSelection(
            cleanPath,
            isDir,
            mediaByPath[cleanPath],
          );
          onMentionTrigger?.(null);
        },
        replaceSkillCiteTrigger: (ref: SkillCiteRef) => {
          const root = rootRef.current;
          const triggerRange = triggerRangeRef.current;
          if (
            !root ||
            !triggerRange ||
            !root.contains(triggerRange.commonAncestorContainer)
          ) {
            insertSkillCiteAtSelection(ref);
            onMentionTrigger?.(null);
            return;
          }
          const sel = window.getSelection();
          sel?.removeAllRanges();
          sel?.addRange(triggerRange);
          triggerRange.deleteContents();
          triggerRangeRef.current = null;
          savedRangeRef.current = triggerRange.cloneRange();
          insertSkillCiteAtSelection(ref);
          onMentionTrigger?.(null);
        },
        replaceSlashTrigger: (replacement: string) => {
          const root = rootRef.current;
          if (!root) return;
          const slashRange = slashTriggerRangeRef.current;
          root.focus();
          const sel = window.getSelection();
          let range: Range;
          if (slashRange && root.contains(slashRange.commonAncestorContainer)) {
            range = slashRange;
            range.deleteContents();
          } else {
            range = document.createRange();
            range.selectNodeContents(root);
            range.collapse(true);
          }
          const textNode = document.createTextNode(replacement);
          range.insertNode(textNode);
          range.setStartAfter(textNode);
          range.collapse(true);
          sel?.removeAllRanges();
          sel?.addRange(range);
          slashTriggerRangeRef.current = null;
          savedRangeRef.current = range.cloneRange();
          syncFromDom();
          onSlashTrigger?.(null);
        },
        removeMention: (path: string, notify = true) => {
          const root = rootRef.current;
          if (!root) return false;
          const mention = Array.from(
            root.querySelectorAll<HTMLElement>(".composer-mention"),
          ).find((item) => item.dataset.path === path);
          if (!mention) return false;
          mention.remove();
          const hasRemaining = Array.from(
            root.querySelectorAll<HTMLElement>(".composer-mention"),
          ).some((item) => item.dataset.path === path);
          syncFromDom();
          if (notify) onRemoveMention?.(path, hasRemaining);
          rememberSelection();
          return true;
        },
        removeAllMentions: (path: string, notify = true) => {
          const root = rootRef.current;
          if (!root) return false;
          const matching = Array.from(
            root.querySelectorAll<HTMLElement>(".composer-mention"),
          ).filter((item) => item.dataset.path === path);
          for (const mention of matching) mention.remove();
          compactMediaMentionIndexes(root, path);
          syncFromDom();
          if (notify) onRemoveMention?.(path, false);
          rememberSelection();
          return matching.length > 0;
        },
        rememberSelection,
      }),
      [
        insertMentionAtSelection,
        insertSkillCiteAtSelection,
        compactMediaMentionIndexes,
        mediaByPath,
        onMentionTrigger,
        onSlashTrigger,
        onRemoveMention,
        rememberSelection,
        syncFromDom,
      ],
    );

    return (
      <div
        ref={rootRef}
        className={className ?? "composer-editor"}
        contentEditable={!disabled}
        role="textbox"
        aria-multiline="true"
        spellCheck={false}
        data-empty="true"
        data-placeholder={placeholder}
        suppressContentEditableWarning
        onInput={() => {
          const root = rootRef.current;
          const currentMentions = root ? collectMentions(root) : [];
          const removed = Array.from(
            new Set(
              lastMentionsRef.current.filter(
                (path) => !currentMentions.includes(path),
              ),
            ),
          );
          syncFromDom();
          for (const path of removed) onRemoveMention?.(path, false);
          rememberSelection();
          updateMentionTrigger();
          updateSlashTrigger();
        }}
        onBlur={rememberSelection}
        onCompositionStart={() => {
          if (rootRef.current) ensureCaretInTextNode(rootRef.current);
        }}
        onKeyUp={() => {
          rememberSelection();
          updateMentionTrigger();
          updateSlashTrigger();
        }}
        onMouseUp={() => {
          rememberSelection();
          updateMentionTrigger();
          updateSlashTrigger();
        }}
        onClick={(e) => {
          const target = e.target as HTMLElement;
          const removeBtn = target.closest(".composer-mention-remove");
          if (removeBtn) {
            e.preventDefault();
            const chip = removeBtn.closest<HTMLElement>(
              ".composer-mention, .composer-role-cite",
            );
            const path = chip?.dataset.path;
            chip?.remove();
            const hasRemaining =
              !!path &&
              Array.from(
                rootRef.current!.querySelectorAll<HTMLElement>(
                  ".composer-mention",
                ),
              ).some((item) => item.dataset.path === path);
            syncFromDom();
            if (path) onRemoveMention?.(path, hasRemaining);
            rememberSelection();
          }
        }}
        onPaste={(e) => {
          e.preventDefault();
          const mimeRaw = e.clipboardData.getData(READER_SELECTION_MIME);
          if (mimeRaw) {
            try {
              const payload = JSON.parse(mimeRaw) as ReaderSelectionPayload;
              if (tryInsertReaderSelection(payload)) return;
            } catch {
              // fall through
            }
          }
          const fromHtml = parseReaderSelectionHtml(
            e.clipboardData.getData("text/html") || "",
          );
          if (fromHtml && tryInsertReaderSelection(fromHtml)) return;

          const text = e.clipboardData.getData("text/plain");
          if (!text) return;
          // Host clipboard may have stripped custom MIME; match last reader copy text.
          const remembered = matchRememberedReaderSelection(text);
          if (remembered && tryInsertReaderSelection(remembered)) return;

          // Chip copied from composer may paste as @"path"#P003-P007.
          const trimmed = text.trim();
          if (trimmed.startsWith("@") && !trimmed.includes("\n")) {
            const parsed = parseMentionAt(trimmed, 0);
            if (
              parsed &&
              parsed.length === trimmed.length &&
              parsed.range &&
              parsed.range.to > parsed.range.from &&
              isPathInProject(
                parsed.path,
                useFileExplorer.getState().projectRoot,
              )
            ) {
              insertMentionAtSelection(
                parsed.path,
                false,
                mediaByPath[parsed.path],
                parsed.range,
              );
              return;
            }
          }
          document.execCommand("insertText", false, text);
        }}
        onKeyDown={(e) => {
          if (
            rootRef.current &&
            !e.ctrlKey &&
            !e.metaKey &&
            !e.altKey &&
            (e.key.length === 1 || e.keyCode === 229) &&
            !e.nativeEvent.isComposing
          ) {
            ensureCaretInTextNode(rootRef.current);
          }
          if (e.nativeEvent.isComposing || e.keyCode === 229) return;
          if (slashTriggerRangeRef.current && onSlashKeyDown?.(e)) {
            return;
          }
          if (e.key === "Escape" && triggerRangeRef.current) {
            e.preventDefault();
            e.stopPropagation();
            triggerRangeRef.current = null;
            onMentionTrigger?.(null);
            return;
          }
          if (e.key === "Enter" && !e.shiftKey && onSubmit) {
            e.preventDefault();
            onSubmit();
          }
        }}
      />
    );
  },
);
