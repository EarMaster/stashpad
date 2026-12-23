<!--
// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.
-->

<script lang="ts">
  import { DesktopStorageAdapter } from "$lib/services/desktop-adapter";
  import { showError } from "$lib/utils/show-error";
  import { nowMs } from "$lib/utils/time";
  import type { StashItem, FilePreviewData, Attachment } from "$lib/types";
  import { detectLanguage } from "$lib/utils/language-detection";
  import { _ } from "$lib/i18n";
  import {
    X,
    Paperclip,
    Image,
    Video,
    FileText,
    File as FileIcon,
    Bold,
    Italic,
    Link as LinkIcon,
    List,
    ListOrdered,
    Code,
    Heading,
    Maximize2,
    Minimize2,
    TriangleAlert,
  } from "lucide-svelte";
  import { getCaretCoordinates } from "$lib/utils/caret";
  import {
    findRefTrigger,
    makeRefLink,
    rankRefCandidates,
    refLabel,
  } from "$lib/utils/stash-refs";
  import { isHexColor, tagBeingTyped } from "$lib/utils/tags";
  import {
    findFileTrigger,
    formatFileRef,
    rankFileCandidates,
  } from "$lib/utils/file-refs";
  import {
    getContextFiles,
    loadContextFiles,
    loadContextFolders,
  } from "$lib/stores/context-folders.svelte";
  import {
    applyWrap,
    applyCode,
    applyLinePrefix,
    type FormatResult,
  } from "$lib/utils/markdown-format";
  import FilePreviewModal from "./FilePreviewModal.svelte";
  import ConfirmationDialog from "./ConfirmationDialog.svelte";
  import Tooltip from "./Tooltip.svelte";
  import { fade } from "svelte/transition";
  import { convertFileSrc, invoke } from "@tauri-apps/api/core";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { onMount, onDestroy, untrack, tick } from "svelte";

  import { findStashAtPosition, findEditorAtPosition } from "$lib/stores/drag-state.svelte";
  import type { AddedAsset } from "$lib/stores/edit-drafts.svelte";
  import { message } from "@tauri-apps/plugin-dialog";
  import {
    checkAttachmentSizeLimits,
    calculateTotalAttachmentSize,
    formatBytes,
  } from "$lib/utils/format";
  import { locale } from "$lib/i18n";
  import { tooltip } from "$lib/actions/tooltip";
  import { resizeImage, getAttachmentKind } from "$lib/utils/files";
  import { reportError } from "$lib/utils/error-reporting";
  import { errorText } from "$lib/errors";

  import { log } from "$lib/utils/log";
  let {
    onStash,
    currentContextId,
    existingStashId,
    content = $bindable(""),
    files = $bindable([]),
    addedAssets = $bindable([]),
    removedAssets = $bindable([]),
    initialFiles = [],
    onSave,
    onCancel,
    saveLabel,
    autoFocus = false,
    availableTags = [],
    refCandidates = [],
    pasteAsAttachmentThreshold = 500,
    resizeImages = true,
    minHeight,
    maxHeight,
  } = $props<{
    onStash?: (stashId?: string) => void;
    currentContextId?: string;
    /** When editing an existing stash, pass its ID for proper file storage */
    existingStashId?: string;
    content?: string;
    files?: Attachment[];
    /**
     * Files added and removed since the edit began: the added ones are deleted when it is
     * cancelled, the removed ones when it is saved.
     *
     * By id, not by path. Two attachments of one name used to share a path, so an
     * `indexOf(filePath)` lookup found whichever came first - which meant removing the
     * second one un-tracked the first, and the survivor's file was then deleted on save.
     */
    addedAssets?: AddedAsset[];
    removedAssets?: string[];
    /** Original attachments when editing - used for tracking adds/removes */
    initialFiles?: Attachment[];
    /** Save an existing stash. If this fails, the editor keeps what is in it. */
    onSave?: (
      content: string,
      removedAttachments: string[],
      addedAttachments: Attachment[],
    ) => Promise<void>;
    onCancel?: () => void;
    saveLabel?: string;
    autoFocus?: boolean;
    availableTags?: string[];
    /** Stashes of this context that `>>` can reference */
    refCandidates?: StashItem[];
    /** Number of bytes before pasted text becomes an attachment. 0 = ask user */
    pasteAsAttachmentThreshold?: number;
    resizeImages?: boolean;
    minHeight?: number | string;
    maxHeight?: number | string;
  }>();

  let minHeightValue = $derived.by(() => {
    if (typeof minHeight === 'number') return `${Math.max(200, minHeight)}px`;
    if (!minHeight) return '200px';
    return minHeight;
  });
  let maxHeightValue = $derived(
    typeof maxHeight === "number" ? `${maxHeight}px` : (maxHeight ?? "none"),
  );

  // Generate or use existing stash ID for file storage organization
  // This ensures files are stored in the correct folder structure before the stash is saved
  // Using $state so we can regenerate the ID after saving a new stash
  // A draft that is picked up again keeps the id its files were saved under.
  let stashId = $state(
    untrack(() => existingStashId ?? files[0]?.stashId) ?? crypto.randomUUID(),
  );

  $effect(() => {
    if (existingStashId && existingStashId !== stashId) {
      stashId = existingStashId;
    }
  });

  let dragOver = $state(false);
  let dragCounter = 0;
  let isSaving = $state(false);

  // Tag Autocomplete
  let showSuggestions = $state(false);
  let filteredTags = $state<string[]>([]);
  let focusedTagIndex = $state(0);
  let suggestionPosition = $state<{ top: number; left: number }>({
    top: 0,
    left: 0,
  });
  let triggerStart = $state<number | null>(null);
  let hoveringSuggestions = $state(false);

  // Stash reference picker, opened by `>>`
  let showRefSuggestions = $state(false);
  let refSuggestions = $state<StashItem[]>([]);
  let focusedRefIndex = $state(0);
  let refTriggerStart = $state<number | null>(null);

  // File picker, opened by `@` when the context has a project folder on this device
  let showFileSuggestions = $state(false);
  let fileSuggestions = $state<string[]>([]);
  let focusedFileIndex = $state(0);
  let fileTriggerStart = $state<number | null>(null);
  let projectFiles = $derived(getContextFiles(currentContextId));

  // Walk the folder again whenever an editor opens on a context, so files added since the
  // last walk are offered.
  $effect(() => {
    const contextId = currentContextId;
    if (!contextId) return;
    loadContextFolders().then(() => loadContextFiles(contextId, true));
  });

  // File preview state
  let previewModalOpen = $state(false);
  let selectedPreviewFilePath = $state("");

  let hoveringFileIndex = $state<number | null>(null);
  let hoverPreviewData = $state<FilePreviewData | null>(null);
  let isLoadingHoverPreview = $state(false);
  let hoverTimeout = $state<ReturnType<typeof setTimeout> | null>(null);

  // Paste dialog state (when threshold is 0)
  let pasteChoiceDialogOpen = $state(false);
  let pendingPasteText = $state<string | null>(null);

  // Whatever the draft of a new stash already holds when it is picked up again was added
  // to it as well.
  untrack(() => {
    if (!existingStashId) addedAssets = [...files];
  });

  // Attachments that could not be added, shown as a warning chip next to the file list.
  // Not a dialog: a failed drop must not block typing, and the chip waits until it is
  // dismissed or the stash is saved, cleared or cancelled.
  let attachmentErrors = $state<string[]>([]);

  /** Log an attachment failure and surface it on the warning chip. */
  function noteAttachmentError(err: unknown, logContext: string, message: string) {
    reportError("attachment", err, logContext);
    attachmentErrors = [...attachmentErrors, message];
  }

  /** The chip text for a file that could not be saved. */
  function saveFailedMessage(name: string, err: unknown): string {
    return $_("editor.attachmentErrors.saveFailed", { values: { name, reason: errorText(err) } });
  }

  // Clear confirmation dialog state
  let clearConfirmDialogOpen = $state(false);

  // Expand/fullscreen state
  let isExpanded = $state(false);

  /** Toggle the editor between its default size and a fullscreen overlay. */
  function toggleExpand() {
    isExpanded = !isExpanded;
  }

  // Track Shift key state for paste override (ClipboardEvent doesn't expose shiftKey).
  // Reset on blur to prevent state from getting stuck when the window loses focus.
  let isShiftPressed = false;
  function handleShiftDown(e: KeyboardEvent) {
    if (e.key === "Shift") isShiftPressed = true;
  }
  function handleShiftUp(e: KeyboardEvent) {
    if (e.key === "Shift") isShiftPressed = false;
  }
  function handleBlurReset() {
    isShiftPressed = false;
  }

  // Platform-aware modifier labels for the toolbar tooltips. macOS shows the glyphs
  // (⌘⌥⇧), everything else spells the keys out - same convention as ContextSwitcher.
  const isMacPlatform = navigator.platform.includes("Mac");
  const modLabel = isMacPlatform ? "⌘" : "Ctrl+";
  const altLabel = isMacPlatform ? "⌥" : "Alt+";
  const shiftLabel = isMacPlatform ? "⇧" : "Shift+";
  const enterLabel = isMacPlatform ? "↩" : "Enter";

  const adapter = new DesktopStorageAdapter();

  // Tauri native drag-drop event listeners
  let unlistenDrop: UnlistenFn | null = null;
  let unlistenEnter: UnlistenFn | null = null;
  let unlistenLeave: UnlistenFn | null = null;

  onMount(async () => {
    // Track modifier key state for paste override
    window.addEventListener("keydown", handleShiftDown);
    window.addEventListener("keyup", handleShiftUp);
    window.addEventListener("blur", handleBlurReset);
    window.addEventListener("resize", adjustTextareaHeight);

    // Listen for Tauri's native drag-drop events
    unlistenEnter = await listen("tauri://drag-enter", () => {
      dragOver = true;
    });

    unlistenLeave = await listen("tauri://drag-leave", () => {
      dragOver = false;
    });

    unlistenDrop = await listen<{
      paths: string[];
      position: { x: number; y: number };
    }>("tauri://drag-drop", async (event) => {
      dragOver = false;
      // Every editor hears every drop, so exactly one may take it: the editor it landed
      // in, or - for a drop outside every editor and every stash card - the main one.
      // A drop on a card outside an editor is Queue.svelte's.
      const { x, y } = event.payload.position;
      const targetEditor = findEditorAtPosition(x, y);
      if (targetEditor) {
        if (targetEditor !== rootEl) return;
      } else if (existingStashId || findStashAtPosition(x, y)) {
        return;
      }

      // A browser drop carries no file paths: its image is read back from the drag
      // and handed over as a scratch file, so it takes the same path as a Finder drop.
      let paths = event.payload.paths;
      if (paths.length === 0) {
        try {
          paths = [await adapter.readDroppedImage()];
        } catch (err) {
          noteAttachmentError(err, "Failed to read browser drop", errorText(err));
          return;
        }
      }
      for (const path of paths) {
        try {
          // Check if it's an image and we need to resize
          const isImage = /\.(jpg|jpeg|png|webp|gif|bmp)$/i.test(path);
          if (resizeImages && isImage) {
            try {
              // Read the file manually to resize it
              const data = await adapter.readHandedOverFile(path);
              const blob = new Blob([data], { type: "image/jpeg" }); // mime type guess, resizeImage handles check

              // resizeImage expects File or Blob.
              // We need to name it correct so it can detect type from name if blob type is generic?
              // Actually resizeImage checks file.type.
              // Let's try to get mime from extension or just pass a File object
              const fileName = path.split(/[\\/]/).pop() || "image.png";
              // Simple mime mapping for the file creation
              const ext = fileName.split(".").pop()?.toLowerCase();
              let mime = "application/octet-stream";
              if (ext === "png") mime = "image/png";
              else if (ext === "jpg" || ext === "jpeg") mime = "image/jpeg";
              else if (ext === "webp") mime = "image/webp";
              else if (ext === "gif") mime = "image/gif";

              const originalFile = new File([data], fileName, { type: mime });
              const resizedBlob = await resizeImage(originalFile);

              // If it was resized, it returns a Blob. If not, it returns original File.
              // We need to save it.
              // If it's the original file, we can use saveAssetFromPath (more efficient as it might copy/move?)
              // BUT saveAssetFromPath invokes rust which reads file again.
              // If we already read it, might as well use saveAsset.
              // Actually, if resizeImage returns the original object, we can strictly check reference.

              if (resizedBlob === originalFile) {
                // No resize needed, use efficient path method
                const attachment = await adapter.saveAssetFromPath(
                  path,
                  currentContextId,
                  stashId,
                );
                files = [...files, attachment];
                addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
              } else {
                // Resized, save the new blob
                // Need to convert Blob to File
                const newFile = new File([resizedBlob], fileName, {
                  type: resizedBlob.type,
                  lastModified: nowMs(),
                });

                const attachment = await adapter.saveAsset(
                  newFile,
                  currentContextId,
                  stashId,
                );
                files = [...files, attachment];
                addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
              }
            } catch (resizeErr) {
              log.warn(
                "Failed to resize image, falling back to original",
                resizeErr,
              );
              const attachment = await adapter.saveAssetFromPath(
                path,
                currentContextId,
                stashId,
              );
              files = [...files, attachment];
              addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
            }
          } else {
            const attachment = await adapter.saveAssetFromPath(
              path,
              currentContextId,
              stashId,
            );
            files = [...files, attachment];
            // Track added file for cleanup on cancel
            addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
          }
        } catch (err) {
          noteAttachmentError(err, "Failed to save dropped asset", saveFailedMessage(path.split(/[\\/]/).pop() ?? path, err));
        }
      }
    });
  });

  onDestroy(() => {
    window.removeEventListener("keydown", handleShiftDown);
    window.removeEventListener("keyup", handleShiftUp);
    window.removeEventListener("blur", handleBlurReset);
    window.removeEventListener("resize", adjustTextareaHeight);

    unlistenEnter?.();
    unlistenLeave?.();
    unlistenDrop?.();
  });

  function focusOnMount(node: HTMLTextAreaElement) {
    if (autoFocus) node.focus();
  }

  function handleInput() {
    checkForTagTrigger();
    checkForRefTrigger();
    checkForFileTrigger();
  }

  function checkForFileTrigger() {
    if (!textareaRef || !projectFiles) {
      showFileSuggestions = false;
      return;
    }

    const end = getCursorParams().end;
    const trigger = findFileTrigger(content.slice(0, end));
    if (!trigger) {
      showFileSuggestions = false;
      return;
    }

    fileSuggestions = rankFileCandidates(trigger.query, projectFiles);
    if (fileSuggestions.length === 0) {
      showFileSuggestions = false;
      return;
    }
    showSuggestions = false;
    showRefSuggestions = false;
    showFileSuggestions = true;
    focusedFileIndex = 0;
    fileTriggerStart = trigger.start;
    updateSuggestionPosition(end);
  }

  function insertFile(path: string) {
    if (!textareaRef || fileTriggerStart === null) return;

    const before = content.slice(0, fileTriggerStart);
    const after = content.slice(textareaRef.selectionEnd);
    const ref = formatFileRef(path);
    content = before + ref + " " + after;

    const newCursorPos = before.length + ref.length + 1;
    showFileSuggestions = false;

    setTimeout(() => {
      textareaRef?.focus();
      textareaRef?.setSelectionRange(newCursorPos, newCursorPos);
    }, 0);
  }

  function checkForRefTrigger() {
    if (!textareaRef) return;

    const end = getCursorParams().end;
    const trigger = findRefTrigger(content.slice(0, end));
    if (!trigger) {
      showRefSuggestions = false;
      return;
    }

    refSuggestions = rankRefCandidates(
      trigger.query,
      refCandidates,
      existingStashId,
    );
    if (refSuggestions.length === 0) {
      showRefSuggestions = false;
      return;
    }
    showSuggestions = false;
    showRefSuggestions = true;
    focusedRefIndex = 0;
    refTriggerStart = trigger.start;
    updateSuggestionPosition(end);
  }

  function insertRef(target: StashItem) {
    if (!textareaRef || refTriggerStart === null) return;

    const before = content.slice(0, refTriggerStart);
    const after = content.slice(textareaRef.selectionEnd);
    const link = makeRefLink(target);
    content = before + link + " " + after;

    const newCursorPos = before.length + link.length + 1;
    showRefSuggestions = false;

    setTimeout(() => {
      textareaRef?.focus();
      textareaRef?.setSelectionRange(newCursorPos, newCursorPos);
    }, 0);
  }

  function checkForTagTrigger() {
    if (!textareaRef) return;

    const cursorParams = getCursorParams();
    const textBeforeCursor = content.slice(0, cursorParams.end);
    const typed = tagBeingTyped(textBeforeCursor);

    if (typed) {
      const query = typed.text.slice(1).toLowerCase(); // remove #

      // A color is not a tag, so it gets no suggestions.
      if (isHexColor(typed.text)) {
        showSuggestions = false;
        return;
      }

      filteredTags = availableTags.filter((t) =>
        t.toLowerCase().startsWith("#" + query),
      );

      if (filteredTags.length > 0) {
        showSuggestions = true;
        focusedTagIndex = 0;
        triggerStart = typed.start;

        updateSuggestionPosition(cursorParams.end);
      } else {
        showSuggestions = false;
      }
    } else {
      showSuggestions = false;
    }
  }

  function insertTag(tag: string) {
    if (!textareaRef || triggerStart === null) return;

    const before = content.slice(0, triggerStart);
    const after = content.slice(textareaRef.selectionEnd);

    content = before + tag + " " + after;

    const newCursorPos = before.length + tag.length + 1; // +1 for space (tag has #)

    showSuggestions = false;

    // Restore focus and cursor
    setTimeout(() => {
      textareaRef?.focus();
      textareaRef?.setSelectionRange(newCursorPos, newCursorPos);
    }, 0);
  }

  // Helper for text area caret position
  function updateSuggestionPosition(cursorIndex: number) {
    if (!textareaRef) return;

    try {
      const coords = getCaretCoordinates(textareaRef, cursorIndex, {
        appendTo: textareaRef.parentElement || undefined,
      });

      suggestionPosition = {
        top:
          textareaRef.offsetTop +
          coords.top -
          textareaRef.scrollTop +
          (coords.lineHeight + coords.height) / 2,
        left: textareaRef.offsetLeft + coords.left - textareaRef.scrollLeft,
      };
    } catch (e) {
      log.error("Failed to calculate caret coordinates", e);
    }
  }

  function getCursorParams() {
    return {
      start: textareaRef?.selectionStart || 0,
      end: textareaRef?.selectionEnd || 0,
    };
  }

  /**
   * Handle drop events for file attachments.
   * NOTE: With dragDropEnabled=true, Tauri intercepts drops.
   * This handler is kept for fallback but primary handling is via Tauri events.
   */
  async function handleDrop(e: DragEvent) {
    e.preventDefault();
    e.stopPropagation();
    dragOver = false;
    // Tauri handles drops via tauri://drag-drop event
  }

  function handleDragEnter(e: DragEvent) {
    e.preventDefault();
    e.stopPropagation();
    // Tauri handles via tauri://drag-enter event
  }

  function handleDragOver(e: DragEvent) {
    e.preventDefault();
    e.stopPropagation();
    if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
  }

  function handleDragLeave(e: DragEvent) {
    e.preventDefault();
    e.stopPropagation();
    // Tauri handles via tauri://drag-leave event
  }

  /**
   * Handle paste events to detect files or large text.
   * Files are added as attachments.
   * Large text (exceeding the byte threshold) is converted to a text file attachment.
   * When threshold is 0, a dialog asks the user what to do.
   */
  async function handlePaste(e: ClipboardEvent) {
    const clipboardData = e.clipboardData;
    if (!clipboardData) return;

    // Shift override: force inline paste, skip attachment conversion
    const forceInline = isShiftPressed;

    // Check for files first (skip when Shift is held to force inline paste)
    if (!forceInline && clipboardData.files && clipboardData.files.length > 0) {
      e.preventDefault();
      for (let i = 0; i < clipboardData.files.length; i++) {
        const file = clipboardData.files[i];
        try {
          let fileToSave = file;

          if (resizeImages && file.type.startsWith("image/")) {
            try {
              const resizedBlob = await resizeImage(file);
              if (resizedBlob !== file) {
                fileToSave = new File([resizedBlob], file.name, {
                  type: resizedBlob.type,
                  lastModified: nowMs(),
                });
              }
            } catch (e) {
              log.warn("Failed to resize pasted image", e);
            }
          }

          const attachment = await adapter.saveAsset(
            fileToSave,
            currentContextId,
            stashId,
          );
          files = [...files, attachment];
          // Track added file for cleanup on cancel
          addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
        } catch (err) {
          noteAttachmentError(err, "Failed to save pasted file", saveFailedMessage(file.name, err));
        }
      }
      return;
    }

    // Check for text
    const pastedText = clipboardData.getData("text/plain");
    if (!pastedText) return;

    // When Shift is held, always paste as inline text
    if (forceInline) return;

    // Measure size in bytes (UTF-8 encoded length is a good proxy for content size)
    const byteCount = new TextEncoder().encode(pastedText).length;

    // If threshold is 0, ask user what to do
    if (pasteAsAttachmentThreshold === 0) {
      e.preventDefault();
      pendingPasteText = pastedText;
      pasteChoiceDialogOpen = true;
      return;
    }

    // If text exceeds the byte threshold, convert to attachment
    if (byteCount > pasteAsAttachmentThreshold) {
      e.preventDefault();
      await saveTextAsAttachment(pastedText);
      return;
    }

    // Otherwise, let the default paste behavior happen (text is pasted normally)
  }

  /**
   * Save text as a text file attachment.
   * Detects the programming language from content and uses the appropriate file extension.
   */
  async function saveTextAsAttachment(text: string) {
    // Detect language from content to determine file extension
    const detection = await detectLanguage(text);

    // Generate a filename based on first line or timestamp
    const firstLine = text.split("\n")[0].slice(0, 30).trim();
    const safeName = firstLine.replace(/[^a-zA-Z0-9_-]/g, "_") || "pasted_code";
    const timestamp = nowMs();
    // Always use .txt extension so AI agents can reliably interpret it without binary fallbacks
    const filename = `${safeName}_${timestamp}.txt`;

    const mimeType = "text/plain";

    // Create a File object from the text
    const blob = new Blob([text], { type: mimeType });
    const file = new File([blob], filename, { type: mimeType });

    try {
      const attachment = await adapter.saveAsset(
        file,
        currentContextId,
        stashId,
        detection.language ?? undefined,
      );
      files = [...files, attachment];
      // Track added file for cleanup on cancel
      addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
    } catch (err) {
      noteAttachmentError(err, "Failed to save text as attachment", saveFailedMessage(filename, err));
    }
  }

  /**
   * Handle paste confirmation (save as attachment).
   */
  function handlePasteConfirm() {
    if (pendingPasteText) {
      saveTextAsAttachment(pendingPasteText);
    }
    pendingPasteText = null;
    pasteChoiceDialogOpen = false;
  }

  /**
   * Handle paste cancel (paste as inline text).
   */
  function handlePasteCancel() {
    if (pendingPasteText) {
      // Insert text at cursor position
      if (textareaRef) {
        const start = textareaRef.selectionStart;
        const end = textareaRef.selectionEnd;
        const before = content.slice(0, start);
        const after = content.slice(end);
        content = before + pendingPasteText + after;

        // Move cursor to end of inserted text
        const newPos = start + pendingPasteText.length;
        setTimeout(() => {
          textareaRef?.focus();
          textareaRef?.setSelectionRange(newPos, newPos);
        }, 0);
      } else {
        content += pendingPasteText;
      }
    }
    pendingPasteText = null;
    pasteChoiceDialogOpen = false;
  }

  async function save(e?: Event) {
    if (isSaving || (!content.trim() && files.length === 0)) return;
    const invertPosition = (e as KeyboardEvent | MouseEvent)?.shiftKey ?? false;
    isSaving = true;
    try {
      if (onSave) {
        const added = new Set(addedAssets.map((asset: AddedAsset) => asset.id));
        await onSave(
          content,
          removedAssets,
          files.filter((file: Attachment) => added.has(file.id)),
        );
      } else {
        const created = await adapter.createStash(
          { id: stashId, contextId: currentContextId ?? "default", content, attachments: files },
          invertPosition,
        );
        content = "";
        files = [];
        // Collapse expanded editor after stashing
        isExpanded = false;
        // The next stash needs an id of its own
        stashId = crypto.randomUUID();
        onStash?.(created.id);
      }

      // Clear tracking arrays after successful save
      addedAssets = [];
      removedAssets = [];
      attachmentErrors = [];
    } catch (e) {
      // What is in the editor stays there, so nothing is lost.
      showError($_("editor.saveFailed"), e);
    } finally {
      isSaving = false;
    }
  }

  /**
   * Handle cancel - clean up any files added during this edit session.
   */
  async function handleCancel() {
    // Delete files that were added during this edit session
    for (const asset of addedAssets) {
      try {
        await adapter.deleteAsset(asset.id, asset.filePath);
      } catch (err) {
        log.error("Failed to delete added asset on cancel:", err);
      }
    }

    // Clear tracking arrays
    addedAssets = [];
    removedAssets = [];
    attachmentErrors = [];

    // Call the original onCancel callback
    onCancel?.();
  }

  /**
   * Handle clear button - shows confirmation unless shift is pressed.
   */
  function handleClear(e: MouseEvent) {
    const skipConfirm = e.shiftKey;

    // Only show clear if there's something to clear
    if (!content.trim() && files.length === 0) return;

    if (skipConfirm) {
      doClear();
    } else {
      clearConfirmDialogOpen = true;
    }
  }

  /**
   * Actually clear the editor content and attachments.
   */
  async function doClear() {
    // Delete all files that were added during this session
    for (const asset of addedAssets) {
      try {
        await adapter.deleteAsset(asset.id, asset.filePath);
      } catch (err) {
        log.error("Failed to delete asset on clear:", err);
      }
    }

    // Clear the editor and collapse
    content = "";
    files = [];
    addedAssets = [];
    removedAssets = [];
    clearConfirmDialogOpen = false;
    attachmentErrors = [];
    isExpanded = false;
  }

  function handleKeydown(e: KeyboardEvent) {
    if (showFileSuggestions && fileSuggestions.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        focusedFileIndex = (focusedFileIndex + 1) % fileSuggestions.length;
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        focusedFileIndex =
          (focusedFileIndex - 1 + fileSuggestions.length) % fileSuggestions.length;
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        if (fileSuggestions[focusedFileIndex]) {
          insertFile(fileSuggestions[focusedFileIndex]);
        }
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        showFileSuggestions = false;
        return;
      }
    }

    if (showRefSuggestions && refSuggestions.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        focusedRefIndex = (focusedRefIndex + 1) % refSuggestions.length;
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        focusedRefIndex =
          (focusedRefIndex - 1 + refSuggestions.length) % refSuggestions.length;
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        if (refSuggestions[focusedRefIndex]) {
          insertRef(refSuggestions[focusedRefIndex]);
        }
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        showRefSuggestions = false;
        return;
      }
    }

    if (showSuggestions && filteredTags.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        focusedTagIndex = (focusedTagIndex + 1) % filteredTags.length;
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        focusedTagIndex =
          (focusedTagIndex - 1 + filteredTags.length) % filteredTags.length;
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        if (filteredTags[focusedTagIndex]) {
          insertTag(filteredTags[focusedTagIndex]);
        }
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        showSuggestions = false;
        return;
      }
    }

    // On macOS the modifier is Cmd (metaKey); on Windows/Linux it is Ctrl (ctrlKey)
    const mod = isMacPlatform ? e.metaKey : e.ctrlKey;

    if (e.key === "Enter" && mod) {
      e.preventDefault();
      save(e);
      return;
    }

    // Markdown formatting shortcuts. Each one calls exactly what the matching toolbar
    // button calls, so selection handling stays identical.
    //
    // Letters are compared lowercased (Shift or Caps Lock yields "B") and require
    // !altKey: AltGr on European layouts reports as ctrlKey+altKey, so without that
    // guard AltGr+E would insert backticks instead of typing "€".
    if (mod && !e.altKey && !e.shiftKey) {
      switch (e.key.toLowerCase()) {
        case "b":
          e.preventDefault();
          insertMarkdown("**", "**");
          return;
        case "i":
          e.preventDefault();
          insertMarkdown("_", "_");
          return;
        case "k":
          e.preventDefault();
          insertMarkdown("[", "](url)", "url");
          return;
        case "e":
          e.preventDefault();
          insertCode();
          return;
      }
    }

    // Digits are matched on e.code, not e.key: with Shift held the "7" key reports
    // "&" on a US layout and "/" on a German one, but the code is always "Digit7".
    if (mod && e.altKey && !e.shiftKey && e.code === "Digit3") {
      e.preventDefault();
      toggleLinePrefix("### ");
      return;
    }
    if (mod && e.shiftKey && !e.altKey) {
      if (e.code === "Digit8") {
        e.preventDefault();
        toggleLinePrefix("- ");
        return;
      }
      if (e.code === "Digit7") {
        e.preventDefault();
        toggleLinePrefix("1. ");
        return;
      }
    }

    // Shift+Paste override: Cmd+Shift+V (macOS) / Ctrl+Shift+V (other)
    // On macOS, Cmd+Shift+V is intercepted by the system ("Paste and Match Style")
    // and never fires a JavaScript paste event, so we handle it here explicitly.
    // Uses Tauri's read_clipboard_text to avoid navigator.clipboard.readText()
    // which triggers a macOS permission prompt / context menu.
    if (e.key.toLowerCase() === "v" && mod && e.shiftKey) {
      e.preventDefault();
      invoke<string>("read_clipboard_text")
        .then((text) => {
          if (!text || !textareaRef) return;
          const start = textareaRef.selectionStart;
          const end = textareaRef.selectionEnd;
          const before = content.slice(0, start);
          const after = content.slice(end);
          content = before + text + after;

          // Restore cursor position after the inserted text
          const newPos = start + text.length;
          setTimeout(() => {
            textareaRef?.focus();
            textareaRef?.setSelectionRange(newPos, newPos);
          }, 0);
        })
        .catch((err) => {
          log.error("Failed to read clipboard text:", err);
        });
      return;
    }

    if (e.key === "Escape") {
      if (isExpanded) {
        // Collapse expanded editor first; a second Escape will cancel
        isExpanded = false;
        return;
      }
      if (onCancel) {
        handleCancel();
      }
    }
  }

  /**
   * Remove a file from the list.
   * If the file was originally part of the stash, track it for deletion on save.
   * If it was added during this session, delete it.
   */
  function removeFile(index: number) {
    const attachment = files[index];
    files = files.filter((_, i) => i !== index);

    // Check if this file was added during this edit session. Matched on the attachment
    // id: with two same-named attachments the path is not unique, and matching on it
    // un-tracked the wrong one - so the file the user meant to keep was deleted instead.
    const addedIndex = addedAssets.findIndex((a: AddedAsset) =>
      a.id && attachment.id ? a.id === attachment.id : a.filePath === attachment.filePath
    );
    if (addedIndex !== -1) {
      // Added during this session and stored already, so it goes right away
      addedAssets = addedAssets.filter((_: AddedAsset, i: number) => i !== addedIndex);
      adapter.deleteAsset(attachment.id, attachment.filePath).catch((err) => {
        log.error("Failed to delete a file that was taken out again:", err);
      });
    } else {
      // Part of the original stash: goes when the edit is saved
      removedAssets = [...removedAssets, attachment.id];
    }
  }

  /**
   * Opens the file preview modal for a specific file.
   */
  async function openFilePreview(filePath: string) {
    selectedPreviewFilePath = filePath;
    previewModalOpen = true;
  }

  /**
   * Closes the file preview modal.
   */
  function closeFilePreview() {
    previewModalOpen = false;
    selectedPreviewFilePath = "";
    selectedPreviewFilePath = "";
  }

  let tooltipX = $state(0);
  let tooltipY = $state(0);
  let showBelow = $state(false);

  function updateTooltipPosition(target: HTMLElement) {
    const rect = target.getBoundingClientRect();

    const TOOLTIP_OFFSET = 8;
    const centerX = rect.left + rect.width / 2;
    const centerY = rect.top;

    // Calculate tooltip position
    tooltipX = centerX;

    // Determine if tooltip should show below or above
    if (centerY < window.innerHeight / 2) {
      // Show below if in top half of screen
      showBelow = true;
      tooltipY = rect.bottom + TOOLTIP_OFFSET;
    } else {
      // Show above if in bottom half of screen
      showBelow = false;
      tooltipY = rect.top - TOOLTIP_OFFSET;
    }
    // Keeping it inside the window horizontally is Tooltip's job: it knows its width.
  }

  /**
   * Handle mouse enter on a file badge - start hover preview.
   */
  function handleFileMouseEnter(
    index: number,
    filePath: string,
    e: MouseEvent,
  ) {
    const target = e.currentTarget as HTMLElement;
    updateTooltipPosition(target);

    hoverTimeout = setTimeout(async () => {
      hoveringFileIndex = index;
      isLoadingHoverPreview = true;
      try {
        hoverPreviewData = await adapter.readFileForPreview(filePath);
      } catch (err) {
        log.error("Failed to load hover preview:", err);
        hoverPreviewData = null;
      } finally {
        isLoadingHoverPreview = false;
      }
    }, 300);
  }

  /**
   * Handle mouse leave - cancel hover preview.
   */
  function handleFileMouseLeave() {
    if (hoverTimeout) {
      clearTimeout(hoverTimeout);
      hoverTimeout = null;
    }
    hoveringFileIndex = null;
    hoverPreviewData = null;
  }

  /**
   * Get video source URL for preview.
   */
  function getVideoSrc(path: string): string {
    return convertFileSrc(path);
  }

  /**
   * Opens a file picker dialog and adds selected files to the stash.
   */
  let rootEl = $state<HTMLDivElement | null>(null);
  let textareaRef = $state<HTMLTextAreaElement | null>(null);

  function adjustTextareaHeight() {
    if (textareaRef) {
      textareaRef.style.height = "auto";
      const newHeight = Math.max(0, textareaRef.scrollHeight);
      textareaRef.style.height = `${newHeight}px`;
    }
  }

  $effect(() => {
    content;
    untrack(() => {
      tick().then(adjustTextareaHeight);
    });
  });

  /**
   * Put a formatting result back into the editor and restore the selection it asks for.
   *
   * The selection is set on the next tick because the textarea has not re-rendered with
   * the new content yet, and setting a range past the end of the old value clamps it.
   */
  function applyFormat(result: FormatResult) {
    content = result.content;
    setTimeout(() => {
      if (!textareaRef) return;
      textareaRef.focus();
      textareaRef.setSelectionRange(result.selectionStart, result.selectionEnd);
    }, 0);
  }

  function toggleLinePrefix(prefix: string) {
    if (!textareaRef) return;
    applyFormat(
      applyLinePrefix(
        content,
        textareaRef.selectionStart,
        textareaRef.selectionEnd,
        prefix,
      ),
    );
  }

  function insertMarkdown(
    prefix: string,
    suffix: string = "",
    suffixToSelect?: string,
  ) {
    if (!textareaRef) return;
    applyFormat(
      applyWrap(
        content,
        textareaRef.selectionStart,
        textareaRef.selectionEnd,
        prefix,
        suffix,
        suffixToSelect,
      ),
    );
  }

  /**
   * Code is its own action rather than a pair of backticks handed to insertMarkdown: a
   * selection spanning lines has to become a fenced block, and single backticks around
   * one were an inline span running across the breaks.
   */
  function insertCode() {
    if (!textareaRef) return;
    applyFormat(
      applyCode(content, textareaRef.selectionStart, textareaRef.selectionEnd),
    );
  }

  async function handleAddFile() {
    try {
      // The backend opens the dialog, so it knows these files were picked - see handover.rs.
      const paths = await adapter.pickFiles($_("editor.selectFilesTitle"), true);
      if (paths.length > 0) {
        for (const path of paths) {
          try {
            const attachment = await adapter.saveAssetFromPath(
              path,
              currentContextId,
              stashId,
            );
            files = [...files, attachment];
            // Track added file for cleanup on cancel
            addedAssets = [...addedAssets, { id: attachment.id, filePath: attachment.filePath }];
          } catch (err) {
            noteAttachmentError(err, "Failed to save picked file", saveFailedMessage(path.split(/[\\/]/).pop() ?? path, err));
          }
        }
      }
    } catch (err) {
      log.error("Failed to open file picker", err);
    }
  }
</script>

{#if isExpanded}
  <!-- Backdrop overlay — clicking it collapses the editor. Backdrop and editor stay below the
       header and what it opens (z-50), which remain usable while the editor is expanded. -->
  <button
    class="fixed inset-0 z-30 bg-black/40 backdrop-blur-sm cursor-default"
    onclick={toggleExpand}
    tabindex="-1"
    aria-label={$_("editor.collapse")}
    type="button"
  ></button>
{/if}

<div
  bind:this={rootEl}
  data-editor-root
  class="{isExpanded
    ? 'fixed inset-x-4 top-[calc(var(--header-height)+0.5rem)] bottom-4 z-40 shadow-2xl'
    : 'relative'} flex flex-col rounded-xl border border-border bg-[var(--muted-editor)] text-card-foreground transition-all duration-200 overflow-hidden"
  style={isExpanded ? '' : `min-height: ${minHeightValue}; max-height: ${maxHeightValue};`}
  ondrop={handleDrop}
  ondragover={handleDragOver}
  ondragenter={handleDragEnter}
  ondragleave={handleDragLeave}
  role="region"
  aria-label={$_("editor.regionLabel")}
>
  <!-- Overlay for drag -->
  {#if dragOver}
    <div
      class="absolute inset-0 bg-primary/5 rounded-xl border-2 border-primary border-dashed flex items-center justify-center z-10 pointer-events-none backdrop-blur-[1px]"
    >
      <span
        class="text-primary font-bold bg-background/80 px-4 py-2 rounded-full shadow-sm"
        >{$_("editor.dropFiles")}</span
      >
    </div>
  {/if}

  <div class="flex items-center gap-0.5 p-2 pb-0 border-b border-border/50">
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => insertMarkdown("**", "**")}
      title={`${$_("editor.bold")} (${modLabel}B)`}
      use:tooltip
      tabindex="-1"
    >
      <Bold size={14} />
    </button>
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => insertMarkdown("_", "_")}
      title={`${$_("editor.italic")} (${modLabel}I)`}
      use:tooltip
      tabindex="-1"
    >
      <Italic size={14} />
    </button>
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => toggleLinePrefix("### ")}
      title={`${$_("editor.heading")} (${modLabel}${altLabel}3)`}
      use:tooltip
      tabindex="-1"
    >
      <Heading size={14} />
    </button>
    <div class="w-px h-4 bg-border/50 mx-1"></div>
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => toggleLinePrefix("- ")}
      title={`${$_("editor.list")} (${modLabel}${shiftLabel}8)`}
      use:tooltip
      tabindex="-1"
    >
      <List size={14} />
    </button>
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => toggleLinePrefix("1. ")}
      title={`${$_("editor.orderedList")} (${modLabel}${shiftLabel}7)`}
      use:tooltip
      tabindex="-1"
    >
      <ListOrdered size={14} />
    </button>
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => insertCode()}
      title={`${$_("editor.code")} (${modLabel}E)`}
      use:tooltip
      tabindex="-1"
    >
      <Code size={14} />
    </button>
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={() => insertMarkdown("[", "](url)", "url")}
      title={`${$_("editor.link")} (${modLabel}K)`}
      use:tooltip
      tabindex="-1"
    >
      <LinkIcon size={14} />
    </button>

    <!-- Spacer to push expand button to the right -->
    <div class="flex-1"></div>

    <!-- Expand / Collapse button -->
    <button
      class="p-1.5 rounded hover:bg-muted text-muted-foreground hover:text-foreground transition-all"
      onclick={toggleExpand}
      title={isExpanded ? $_("editor.collapse") : $_("editor.expand")}
      use:tooltip
      tabindex="-1"
      type="button"
    >
      {#if isExpanded}
        <Minimize2 size={14} />
      {:else}
        <Maximize2 size={14} />
      {/if}
    </button>
  </div>

  <textarea
    class="flex-1 bg-transparent resize-none outline-none text-sm p-4 placeholder:text-muted-foreground/50 font-mono min-h-full"
    placeholder={$_("editor.placeholder", { values: { shortcut: `${modLabel}${enterLabel}` } })}
    bind:value={content}
    bind:this={textareaRef}
    onkeydown={handleKeydown}
    oninput={handleInput}
    onpaste={handlePaste}
    onblur={() =>
      setTimeout(() => {
        if (!hoveringSuggestions) {
          showSuggestions = false;
          showRefSuggestions = false;
          showFileSuggestions = false;
        }
      }, 200)}
    use:focusOnMount
  ></textarea>

  {#if showSuggestions}
    <div
      class="absolute z-50 bg-popover border border-border rounded-md shadow-lg flex flex-col min-w-[120px] max-h-[200px] overflow-y-auto"
      style="top: {suggestionPosition.top}px; left: {suggestionPosition.left}px;"
      onmouseenter={() => (hoveringSuggestions = true)}
      onmouseleave={() => (hoveringSuggestions = false)}
      role="presentation"
    >
      {#each filteredTags as tag, i}
        <button
          class="text-xs px-2 py-1.5 text-left hover:bg-muted transition-colors {i ===
          focusedTagIndex
            ? 'bg-primary/10 text-primary'
            : ''}"
          onclick={() => {
            insertTag(tag);
            hoveringSuggestions = false;
          }}
        >
          {tag}
        </button>
      {/each}
    </div>
  {/if}

  {#if showRefSuggestions}
    <div
      class="absolute z-50 bg-popover border border-border rounded-md shadow-lg flex flex-col w-64 max-h-[220px] overflow-y-auto"
      style="top: {suggestionPosition.top}px; left: {suggestionPosition.left}px;"
      onmouseenter={() => (hoveringSuggestions = true)}
      onmouseleave={() => (hoveringSuggestions = false)}
      role="listbox"
      aria-label={$_("editor.referenceStash")}
      tabindex="-1"
    >
      {#each refSuggestions as candidate, i (candidate.id)}
        <button
          type="button"
          role="option"
          aria-selected={i === focusedRefIndex}
          class="flex items-center gap-1.5 text-xs px-2 py-1.5 text-left hover:bg-muted transition-colors {i ===
          focusedRefIndex
            ? 'bg-primary/10 text-primary'
            : ''}"
          onclick={() => {
            insertRef(candidate);
            hoveringSuggestions = false;
          }}
        >
          <span class="shrink-0 opacity-60">{candidate.completed ? "✓" : "→"}</span>
          <span class="truncate {candidate.completed ? 'text-green-500' : ''}"
            >{refLabel(candidate.content)}</span
          >
        </button>
      {/each}
    </div>
  {/if}

  {#if showFileSuggestions}
    <div
      class="absolute z-50 bg-popover border border-border rounded-md shadow-lg flex flex-col w-80 max-h-[220px] overflow-y-auto"
      style="top: {suggestionPosition.top}px; left: {suggestionPosition.left}px;"
      onmouseenter={() => (hoveringSuggestions = true)}
      onmouseleave={() => (hoveringSuggestions = false)}
      role="listbox"
      aria-label={$_("editor.referenceFile")}
      tabindex="-1"
    >
      {#each fileSuggestions as path, i (path)}
        {@const slash = path.lastIndexOf("/")}
        <button
          type="button"
          role="option"
          aria-selected={i === focusedFileIndex}
          class="flex items-baseline gap-1.5 text-xs px-2 py-1.5 text-left font-mono hover:bg-muted transition-colors {i ===
          focusedFileIndex
            ? 'bg-primary/10 text-primary'
            : ''}"
          onclick={() => {
            insertFile(path);
            hoveringSuggestions = false;
          }}
        >
          <span class="shrink-0">{path.slice(slash + 1)}</span>
          {#if slash > 0}
            <span class="truncate opacity-50">{path.slice(0, slash)}</span>
          {/if}
        </button>
      {/each}
    </div>
  {/if}

  <div
    class="flex items-start justify-between p-2 border-t border-border bg-muted/30 rounded-b-xl"
  >
    <div class="flex gap-2 items-start flex-1 min-w-0">
      <!-- Add file button -->
      <button
        class="shrink-0 flex items-center gap-1 bg-background px-2 py-0.5 rounded text-[10px] border border-border text-muted-foreground hover:text-foreground hover:border-primary/50 transition-colors shadow-sm"
        onclick={handleAddFile}
        title={$_("editor.addFile")}
        use:tooltip
        type="button"
      >
        <Paperclip size={10} />
        <span>{$_("editor.addFile")}</span>
      </button>

      <div class="flex gap-2 flex-wrap items-center">
        {#each files as file, i}
          <div
            class="relative group/file bg-background px-2 py-0.5 rounded text-[10px] border border-border flex items-center gap-1 shadow-sm shrink-0 cursor-pointer hover:border-primary/50 transition-colors"
            title={$_("filePreview.clickToPreview")}
            onmouseenter={(e) => handleFileMouseEnter(i, file.filePath, e)}
            onmouseleave={handleFileMouseLeave}
            onclick={() => openFilePreview(file.filePath)}
            onkeydown={(e) =>
              e.key === "Enter" && openFilePreview(file.filePath)}
            role="button"
            tabindex="0"
          >
            <!-- File type icon -->
            {#if getAttachmentKind(file.fileName) === "image"}
              <Image size={10} class="shrink-0 text-muted-foreground" />
            {:else if getAttachmentKind(file.fileName) === "video"}
              <Video size={10} class="shrink-0 text-muted-foreground" />
            {:else if getAttachmentKind(file.fileName) === "text"}
              <FileText size={10} class="shrink-0 text-muted-foreground" />
            {:else}
              <FileIcon size={10} class="shrink-0 text-muted-foreground" />
            {/if}
            <span class="truncate max-w-[100px]">{file.fileName}</span>
            <button
              class="text-muted-foreground hover:text-destructive transition-colors"
              onclick={(e) => {
                e.stopPropagation();
                removeFile(i);
              }}
              aria-label={$_("editor.removeFile")}
            >
              <X size={10} />
            </button>

            <!-- Hover Preview Tooltip -->
            <Tooltip
              visible={hoveringFileIndex === i}
              x={tooltipX}
              y={tooltipY}
              position={showBelow ? "bottom" : "top"}
            >
              {#snippet children()}
                {#if isLoadingHoverPreview}
                  <div
                    class="flex items-center justify-center w-32 h-24 bg-muted/50 p-2"
                  >
                    <div class="animate-pulse text-xs text-muted-foreground">
                      {$_("common.loading")}
                    </div>
                  </div>
                {:else if hoverPreviewData}
                  <div class="p-2">
                    {#if hoverPreviewData.fileType === "image"}
                      <img
                        src={hoverPreviewData.content}
                        alt={hoverPreviewData.fileName}
                        class="block max-w-[180px] max-h-[150px] object-contain rounded"
                      />
                    {:else if hoverPreviewData.fileType === "video"}
                      <!-- svelte-ignore a11y_media_has_caption -->
                      <video
                        src={getVideoSrc(hoverPreviewData.content)}
                        class="block max-w-[180px] max-h-[150px] object-contain rounded"
                        muted
                        autoplay
                        loop
                        playsinline
                      ></video>
                    {:else if hoverPreviewData.fileType === "text"}
                      <pre
                        class="w-28 h-20 overflow-hidden bg-muted/50 p-2 text-[8px] font-mono text-foreground whitespace-pre-wrap break-words rounded">{hoverPreviewData.content.slice(
                          0,
                          300,
                        )}</pre>
                    {:else}
                      <div
                        class="flex items-center justify-center w-28 h-20 bg-muted/50 rounded"
                      >
                        <FileIcon size={20} class="text-muted-foreground" />
                      </div>
                    {/if}
                  </div>

                  <!-- File Name Footer -->
                  <div class="px-2 pb-2 pt-0">
                    <div
                      class="text-[9px] text-muted-foreground truncate text-center"
                      title={hoverPreviewData.fileName}
                    >
                      {hoverPreviewData.fileName}
                    </div>
                  </div>
                {/if}
              {/snippet}
            </Tooltip>
          </div>
        {/each}
        {#if attachmentErrors.length > 0}
          <button
            type="button"
            class="shrink-0 flex items-center gap-1 px-2 py-0.5 rounded text-[10px] border border-[var(--amber)]/50 bg-[var(--amber)]/10 text-[var(--amber)] hover:bg-[var(--amber)]/20 transition-colors shadow-sm"
            title={[
              $_("editor.attachmentErrors.label", { values: { count: attachmentErrors.length } }),
              ...attachmentErrors,
              $_("editor.attachmentErrors.dismiss"),
            ].join("\n")}
            aria-label={$_("editor.attachmentErrors.label", { values: { count: attachmentErrors.length } })}
            use:tooltip={{ layout: "list" }}
            onclick={() => (attachmentErrors = [])}
          >
            <TriangleAlert size={10} />
            <span>{attachmentErrors.length}</span>
          </button>
        {/if}
        {#if files.length === 0 && attachmentErrors.length === 0}
          <span class="text-[10px] text-muted-foreground/60 italic"
            >{$_("editor.dragFilesHere")}</span
          >
        {/if}
      </div>
    </div>

    <div class="flex gap-2">
      {#if onCancel}
        <button
          class="bg-muted text-muted-foreground hover:bg-muted/80 px-3 py-1.5 rounded-md font-medium text-xs transition-colors shadow-sm"
          onclick={handleCancel}
        >
          {$_("common.cancel")}
        </button>
      {:else}
        <button
          class="bg-muted text-muted-foreground hover:bg-muted/80 px-3 py-1.5 rounded-md font-medium text-xs transition-colors shadow-sm disabled:opacity-50"
          onclick={handleClear}
          disabled={!content.trim() && files.length === 0}
          title={$_("contexts.shiftClickToSkip")}
          use:tooltip
        >
          {$_("editor.clear")}
        </button>
      {/if}
      <button
        class="bg-primary text-primary-foreground hover:bg-primary/90 px-3 py-1.5 rounded-md font-medium text-xs transition-colors shadow-sm disabled:opacity-50"
        onclick={save}
        disabled={isSaving || (!content && files.length === 0)}
      >
        {isSaving ? $_("editor.saving") : saveLabel || $_("editor.addStash")}
      </button>
    </div>
  </div>
</div>

<!-- File Preview Modal -->
<FilePreviewModal
  bind:open={previewModalOpen}
  {files}
  bind:filePath={selectedPreviewFilePath}
  onClose={closeFilePreview}
/>

<!-- Paste Choice Dialog (when threshold is 0) -->
<ConfirmationDialog
  bind:open={pasteChoiceDialogOpen}
  title={$_("editor.pasteChoice.title")}
  description={$_("editor.pasteChoice.description")}
  confirmText={$_("editor.pasteChoice.attachment")}
  cancelText={$_("editor.pasteChoice.inline")}
  onConfirm={handlePasteConfirm}
  onCancel={handlePasteCancel}
/>

<!-- Clear Confirmation Dialog -->
<ConfirmationDialog
  bind:open={clearConfirmDialogOpen}
  title={$_("editor.clearConfirm.title")}
  description={$_("editor.clearConfirm.description")}
  confirmText={$_("common.clear")}
  onConfirm={doClear}
  onCancel={() => (clearConfirmDialogOpen = false)}
/>
