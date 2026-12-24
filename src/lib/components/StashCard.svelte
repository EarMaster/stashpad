<!--
// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2025 Nico Wiedemann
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
  import type {
    Attachment,
    StashChange,
    StashItem,
    FilePreviewData,
    AIConfig,
    Context,
  } from "$lib/types";
  import { DesktopStorageAdapter } from "$lib/services/desktop-adapter";
  import { _, locale } from "$lib/i18n";
  import {
    formatBytes,
    calculateTotalAttachmentSize,
    checkAttachmentSizeLimits,
  } from "$lib/utils/format";
  import { fade, fly } from "svelte/transition";
  import { tick } from "svelte";
  import { highlight } from "$lib/utils/stash-search";
  import { dragHandle } from "svelte-dnd-action";
  import {
    Circle,
    Edit3,
    Trash2,
    Check,
    Copy,
    GripVertical,
    RotateCcw,
    ArrowBigRightDash,
    ArrowUpToLine,
    ArrowDownToLine,
    Paperclip,
    FolderOutput,
    Sparkles,
    Loader2,
    RefreshCw,
    ArrowLeftRight,
    X,
    Tags,
    ChevronDown,
    ChevronUp,
  } from "lucide-svelte";
  import Editor from "./Editor.svelte";
  import { getFileRefResolver } from "$lib/stores/context-folders.svelte";
  import FilePreviewTooltip from "./FilePreviewTooltip.svelte";
  import FilePreviewModal from "./FilePreviewModal.svelte";
  import ConfirmationDialog from "./ConfirmationDialog.svelte";
  import { message } from "@tauri-apps/plugin-dialog";
  import { getRelativeTime } from "$lib/utils/date";
  import {
    safeParse,
    type RefDisplay,
  } from "$lib/utils/markdown";
  import {
    refLabel,
    type ResolvedRef,
  } from "$lib/utils/stash-refs";
  import { extractTagsAndColors } from "$lib/utils/tags";
  import { attachmentSync } from "$lib/stores/attachment-sync.svelte";
  import StashRefPreview from "./StashRefPreview.svelte";
  import FileRefPreview from "./FileRefPreview.svelte";
  import ActionButton from "./ActionButton.svelte";
  import TagBadge from "./TagBadge.svelte";
  import ColorBadge from "./ColorBadge.svelte";
  import { isStashHovered } from "$lib/stores/drag-state.svelte";
  import { editDrafts, type EditDraft } from "$lib/stores/edit-drafts.svelte";
  import {
    aiService,
    type AIEnhanceContext,
  } from "$lib/services/ai-service.svelte";
  import { isAppleIntelligencePreset } from "$lib/utils/ai-presets";
  import { tooltip } from "$lib/actions/tooltip";
  import { externalLinks } from "$lib/actions/externalLinks";

  import { log } from "$lib/utils/log";
  import { showError } from "$lib/utils/show-error";
  import { errorText } from "$lib/errors";
  let {
    item,
    mode,
    showReorderHandle = true,
    isFirst = false,
    isLast = false,
    onMoveRequest,
    onMoveToTop,
    onMoveToBottom,
    onToggleComplete,
    onDelete,
    onUpdate,
    onFilesAdded,
    availableTags = [],
    aiConfig,
    currentContext,
    autoDetectedWindowTitle,
    resolveRef,
    contextName,
    onReferenceClick,
    refCandidates = [],
    searchTerms = [],
  }: {
    item: StashItem;
    mode: "Drag" | "Copy";
    showReorderHandle?: boolean;
    isFirst?: boolean;
    isLast?: boolean;
    onMoveRequest: () => void;
    onMoveToTop: () => void;
    onMoveToBottom: () => void;
    onToggleComplete: () => void;
    onDelete: (skipConfirm?: boolean) => void;
    /** Save a change to the stash. Rejects if that failed. */
    onUpdate: (change: StashChange) => Promise<void>;
    /** Files were added, which are stored already. */
    onFilesAdded: () => void;
    availableTags?: string[];
    aiConfig?: AIConfig;
    /** Current context object for AI enhancement */
    currentContext?: Context;
    /** Window title from auto-detection (only set when auto-detection matched) */
    autoDetectedWindowTitle?: string;
    /** Resolve a `stash:` reference in this stash's content */
    resolveRef?: (id: string) => ResolvedRef;
    /** Display name of a context, for references to a stash moved elsewhere */
    contextName?: (id: string) => string;
    /** Follow a reference to the stash it points at */
    onReferenceClick?: (ref: ResolvedRef) => void;
    /** Stashes the editor's `>>` picker offers */
    refCandidates?: StashItem[];
    /** Words a search matched in this stash: shown marked, and the card unclamped */
    searchTerms?: string[];
  } = $props();

  const adapter = new DesktopStorageAdapter();
  let copied = $state(false);
  let isEditing = $derived(editDrafts.get(item.id) !== undefined);
  // Only an edit that was just started takes the focus, not one that is back on screen.
  let focusEditor = $state(false);
  let cardRef = $state<HTMLElement>();
  let stashHeight = $state<number | undefined>(undefined);
  let clickTimeout: ReturnType<typeof setTimeout> | undefined = undefined; // State for click debounce

  // File preview modal state
  let previewModalOpen = $state(false);
  let selectedPreviewFilePath = $state("");

  let isLoadingPreview = $state(false);

  // Drag-drop state: check if this stash is being hovered during a Tauri drag
  let dragOver = $derived(isStashHovered(item.id));
  let totalAttachmentSize = $derived(
    calculateTotalAttachmentSize(item.attachments),
  );

  // AI Enhancement state
  let isEnhancing = $state(false);
  /** Whether to show enhanced content (true) or original (false) */
  let showEnhanced = $state(true);

  // Check if AI enhancement is available (API key is optional for local LLMs)
  // For Apple Intelligence, endpoint and model are not required
  let canEnhance = $derived(
    aiConfig?.enabled &&
      (isAppleIntelligencePreset(aiConfig?.presetId) ||
        (aiConfig?.endpoint && aiConfig?.model)) &&
      !item.completed &&
      item.content.trim().length > 0,
  );

  // Check if this item has an enhanced version
  let hasEnhancedVersion = $derived(
    !!item.enhancedContent && item.enhancedContent.trim().length > 0,
  );

  // Content to display based on view mode
  let displayContent = $derived(
    showEnhanced && hasEnhancedVersion ? item.enhancedContent! : item.content,
  );

  // Long stashes (agent plans, AI-enhanced text) are clamped to a maximum
  // height so the queue stays navigable. A stash only collapses when it is
  // clearly longer than the cap, so nobody expands a card to reveal one line.
  const COLLAPSED_MAX_PX = 192;
  const COLLAPSE_SLACK_PX = 48;
  let contentRef = $state<HTMLElement>();
  let contentHeight = $state(0);
  let expanded = $state(false);
  let isLong = $derived(contentHeight > COLLAPSED_MAX_PX + COLLAPSE_SLACK_PX);
  // A search match may sit below the fold, so a matched card shows all of itself.
  let isClamped = $derived(isLong && !expanded && searchTerms.length === 0);

  // Re-marked whenever the rendered content or the search changes; the marks go in
  // after the content is rendered, as text, never through the HTML.
  $effect(() => {
    renderedContent;
    const terms = searchTerms;
    const el = contentRef;
    if (!el) return;
    tick().then(() => highlight(el, terms));
  });

  $effect(() => {
    if (!contentRef) return;
    const el = contentRef;
    const observer = new ResizeObserver(() => {
      contentHeight = el.scrollHeight;
    });
    observer.observe(el);
    return () => observer.disconnect();
  });

  function toggleExpanded() {
    expanded = !expanded;
    // Collapsing a stash read to its end would leave the reader far below it.
    if (!expanded && cardRef && cardRef.getBoundingClientRect().top < 0) {
      cardRef.scrollIntoView({ block: "start" });
    }
  }

  // How each reference chip reads. Derived from the resolver, which reads the
  // queue's stashes, so a chip updates when its target is completed or edited.
  function displayRef(id: string): RefDisplay {
    const ref = resolveRef?.(id);
    if (!ref) return { state: "unknown" };
    if (!ref.stash) return { state: "gone", note: $_("stashRef.gone") };
    const label = refLabel(ref.stash.content) || undefined;
    if (ref.state === "other_context") {
      return {
        state: ref.state,
        label,
        note: $_("stashRef.inContext", {
          values: {
            name: contextName?.(ref.stash.contextId) ?? ref.stash.contextId,
          },
        }),
      };
    }
    return { state: ref.state, label };
  }

  // `@path`s are checked against the context's project folder, when this device has one.
  let fileResolver = $derived(getFileRefResolver(item.contextId));
  let renderedContent = $derived(safeParse(displayContent, displayRef, fileResolver));

  function refIdAt(target: EventTarget | null): string | null {
    const el = (target as HTMLElement | null)?.closest?.("[data-ref-id]");
    return el?.getAttribute("data-ref-id") ?? null;
  }

  /** Follow a clicked chip, and keep the click from copying the card. */
  function handleContentClick(e: MouseEvent) {
    const id = refIdAt(e.target);
    if (!id) return;
    e.stopPropagation();
    e.preventDefault();
    hideRefPreview();
    const ref = resolveRef?.(id);
    if (ref && ref.state !== "gone") onReferenceClick?.(ref);
  }

  function handleContentKeydown(e: KeyboardEvent) {
    if (e.key !== "Enter" && e.key !== " ") return;
    const id = refIdAt(e.target);
    if (!id) return;
    e.stopPropagation();
    e.preventDefault();
    const ref = resolveRef?.(id);
    if (ref && ref.state !== "gone") onReferenceClick?.(ref);
  }

  // One hover card per stash card, moved to whichever chip is hovered or focused.
  let hoveredRef = $state<ResolvedRef | null>(null);
  let refPreviewX = $state(0);
  let refPreviewY = $state(0);
  let refPreviewBelow = $state(false);
  let refHoverTimeout: ReturnType<typeof setTimeout> | undefined;
  let refHoverChip: Element | null = null;

  function showRefPreview(target: EventTarget | null) {
    const chip = (target as HTMLElement | null)?.closest?.("[data-ref-id]") ?? null;
    if (chip === refHoverChip) return;
    hideRefPreview();
    if (!chip) return;
    refHoverChip = chip;
    const id = chip.getAttribute("data-ref-id");
    refHoverTimeout = setTimeout(() => {
      if (!id || !resolveRef) return;
      const rect = chip.getBoundingClientRect();
      refPreviewX = rect.left + rect.width / 2;
      refPreviewBelow = rect.top < window.innerHeight / 2;
      refPreviewY = refPreviewBelow ? rect.bottom + 8 : rect.top - 8;
      hoveredRef = resolveRef(id);
    }, 300);
  }

  function hideRefPreview() {
    clearTimeout(refHoverTimeout);
    refHoverTimeout = undefined;
    refHoverChip = null;
    hoveredRef = null;
  }

  // The same for `@path` file chips, which only exist when the context has a folder here.
  let hoveredFile = $state<string | null>(null);
  let fileHoverTimeout: ReturnType<typeof setTimeout> | undefined;
  let fileHoverChip: Element | null = null;

  function showFilePreview(target: EventTarget | null) {
    const chip =
      (target as HTMLElement | null)?.closest?.("[data-file-path]") ?? null;
    if (chip === fileHoverChip) return;
    hideFilePreview();
    if (!chip) return;
    fileHoverChip = chip;
    const path = chip.getAttribute("data-file-path");
    fileHoverTimeout = setTimeout(() => {
      if (!path) return;
      const rect = chip.getBoundingClientRect();
      refPreviewX = rect.left + rect.width / 2;
      refPreviewBelow = rect.top < window.innerHeight / 2;
      refPreviewY = refPreviewBelow ? rect.bottom + 8 : rect.top - 8;
      hoveredFile = path;
    }, 300);
  }

  function hideFilePreview() {
    clearTimeout(fileHoverTimeout);
    fileHoverTimeout = undefined;
    fileHoverChip = null;
    hoveredFile = null;
  }

  function showChipPreview(target: EventTarget | null) {
    showRefPreview(target);
    showFilePreview(target);
  }

  function hideChipPreviews() {
    hideRefPreview();
    hideFilePreview();
  }

  let stashData = $derived(extractTagsAndColors(item.content));
  let stashTags = $derived(() => stashData.tags);
  let stashColors = $derived(() => stashData.colors);

  $effect(() => {
    if (!isEditing) stashHeight = undefined;
  });

  /** Write to the open edit. The editor clears its lists after the edit has ended, too. */
  function changeDraft(change: Partial<EditDraft>) {
    const draft = editDrafts.get(item.id);
    if (draft) Object.assign(draft, change);
  }

  /** Copy what the card shows. `invert` flips the setting about keeping tags. */
  async function handleCopy(invert = false) {
    try {
      await adapter.copyStash(item.id, showEnhanced, invert);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch (err) {
      log.error("Failed to copy a stash", err);
    }
  }

  /** Drag every attachment whose file is on this device. */
  async function dragAttachments(e: DragEvent) {
    e.preventDefault();
    const files = item.attachments
      .map((a) => attachmentSync.pathFor(a.id, a.filePath))
      .filter((path) => path !== "");
    if (files.length > 0) await adapter.startDrag("", files);
  }

  /** The text another device or an assistant saved while this stash was being edited. */
  let conflictText = $state("");
  let conflictOpen = $state(false);
  let answerConflict: ((overwrite: boolean) => void) | undefined;

  function askAboutConflict(): Promise<boolean> {
    conflictText = item.content;
    conflictOpen = true;
    return new Promise((resolve) => (answerConflict = resolve));
  }

  /**
   * Whether the edit is over. If it could not be saved this fails, and the editor then
   * stays open with what is in it, as it does when the user wants to go on editing.
   */
  async function saveEdit(
    content: string,
    removedAttachments: string[],
    addedAttachments: Attachment[],
  ): Promise<boolean> {
    const original = editDrafts.get(item.id)?.original ?? item.content;
    const change: StashChange = { removedAttachments, addedAttachments };
    // Only a text that was changed here. One that was changed elsewhere meanwhile would
    // otherwise be put back to how it was when the edit began.
    if (content.trim() !== original.trim() && content.trim() !== item.content.trim()) {
      if (item.content !== original && !(await askAboutConflict())) return false;
      change.content = content;
    }
    if (
      change.content !== undefined ||
      removedAttachments.length > 0 ||
      addedAttachments.length > 0
    ) {
      await onUpdate(change);
    }
    editDrafts.end(item.id);
    return true;
  }

  function cancelEdit() {
    editDrafts.end(item.id);
  }

  /**
   * Enhance the stash content using AI.
   * Stores result in enhancedContent field, preserving the original.
   */
  async function handleEnhance() {
    if (!aiConfig || !canEnhance || isEnhancing) return;

    isEnhancing = true;
    try {
      // Build AI enhancement context from current project context
      const enhanceContext: AIEnhanceContext | undefined = currentContext
        ? {
            contextName: currentContext.name,
            contextDescription: currentContext.description,
            windowTitle: autoDetectedWindowTitle,
          }
        : undefined;

      const enhanced = await aiService.enhancePrompt(
        item.content,
        aiConfig,
        enhanceContext,
      );
      // Store enhanced version separately, keep original intact
      await onUpdate({ enhancedContent: enhanced });
      showEnhanced = true;
    } catch (err) {
      await message(
        $_("stashCard.enhanceError", { values: { error: errorText(err) } }),
        { title: $_("stashCard.enhanceWithAI"), kind: "error" },
      );
    } finally {
      isEnhancing = false;
    }
  }

  /**
   * Toggle between original and enhanced content view.
   */
  function toggleVersion() {
    showEnhanced = !showEnhanced;
  }

  /**
   * Remove the enhanced version, keeping only the original.
   */
  async function removeEnhancedVersion() {
    showEnhanced = false;
    try {
      await onUpdate({ enhancedContent: "" });
    } catch (err) {
      showError($_("stashCard.saveFailed"), err);
    }
  }

  /**
   * Opens a file picker dialog and adds selected files to the stash.
   */
  async function handleAddFile() {
    try {
      // The backend opens the dialog, so it knows these files were picked - see handover.rs.
      const paths = await adapter.pickFiles($_("editor.selectFilesTitle"), true);
      if (paths.length > 0) {
        const currentTotal = calculateTotalAttachmentSize(item.attachments);
        let plannedAddition = 0;

        for (const path of paths) {
          try {
            // Check size limits
            const size = (await adapter.fileSize(path)) ?? 0;
            const results = checkAttachmentSizeLimits(
              size,
              currentTotal + plannedAddition,
            );

            if (results.exceedsSingleLimit) {
              await message(
                $_("stashCard.fileTooLarge", {
                  values: {
                    limit: formatBytes(
                      results.singleLimitBytes,
                      $locale || "en",
                    ),
                  },
                }),
                { title: $_("stashCard.limitExceeded"), kind: "error" },
              );
              continue;
            }

            if (results.exceedsStashLimit) {
              await message(
                $_("stashCard.stashSizeExceeded", {
                  values: {
                    limit: formatBytes(
                      results.stashLimitBytes,
                      $locale || "en",
                    ),
                  },
                }),
                { title: $_("stashCard.limitExceeded"), kind: "error" },
              );
              continue;
            }

            // If check passes, track the size
            plannedAddition += size;

            await adapter.attachFile(item.id, path);
          } catch (err) {
            await showError($_("stashCard.saveFailed"), err);
          }
        }
        onFilesAdded();
      }
    } catch (err) {
      log.error("Failed to open file picker", err);
    }
  }

  /**
   * Opens the file preview modal for a specific file.
   * @param filePath - The path to the file to preview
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

  function handleCardClick(e: MouseEvent) {
    // If text is selected, don't trigger copy/edit behavior (standard UX)
    const selection = window.getSelection();
    if (selection && selection.toString().length > 0) return;

    const shiftKey = e.shiftKey;
    if (clickTimeout) clearTimeout(clickTimeout);
    clickTimeout = setTimeout(() => {
      handleCopy(shiftKey);
      clickTimeout = undefined;
    }, 250);
  }

  function startEditing() {
    if (item.completed || isEditing) return;
    if (cardRef) {
      stashHeight = Math.max(200, cardRef.offsetHeight);
    }
    focusEditor = true;
    editDrafts.start(item);
  }


  function handleDoubleClick(e: MouseEvent) {
    if (clickTimeout) {
      clearTimeout(clickTimeout);
      clickTimeout = undefined;
    }
    if (item.completed) return;
    e.stopPropagation();
    startEditing();
  }
</script>

<div
  bind:this={cardRef}
  class="group relative flex flex-col gap-2 rounded-lg border border-border bg-card p-3 shadow-sm hover:shadow-md transition-all hover:border-primary/50 cursor-pointer overflow-hidden {item.completed
    ? 'opacity-60 grayscale-[0.3]'
    : ''} {dragOver ? 'border-primary border-2' : ''}"
  transition:fly={{ y: 20, duration: 300 }}
  onclick={handleCardClick}
  onkeydown={(e) => e.key === "Enter" && handleCopy(e.shiftKey)}
  role="button"
  tabindex="0"
  draggable="false"
  data-stash-id={item.id}
>
  <!-- Drop overlay -->
  {#if dragOver}
    <div
      class="absolute inset-0 bg-primary/10 rounded-lg flex items-center justify-center z-10 pointer-events-none"
    >
      <span
        class="text-primary font-bold bg-background/90 px-3 py-1.5 rounded-full shadow-sm text-xs"
        >{$_("editor.dropFiles")}</span
      >
    </div>
  {/if}
  <div class="flex items-start gap-3">
    <!-- Action Sidebar -->
    <div
      class="flex flex-col gap-1.5 shrink-0 pt-0.5"
      onclick={(e) => e.stopPropagation()}
      onkeydown={(e) => e.stopPropagation()}
      role="presentation"
    >
      <!-- Complete Toggle -->
      <ActionButton
        variant="complete"
        class={item.completed
          ? "text-green-500 bg-green-500/10 hover:bg-green-500/20 shadow-inner"
          : "text-muted-foreground bg-muted hover:bg-primary hover:text-primary-foreground"}
        onclick={(e) => {
          e.stopPropagation();
          onToggleComplete();
        }}
        title={item.completed
          ? $_("stashCard.restoreToActive")
          : $_("stashCard.markAsCompleted")}
      >
        {#if item.completed}
          <RotateCcw
            size={16}
            class="transition-transform group-hover:rotate-[-45deg]"
          />
        {:else}
          <Circle size={16} />
        {/if}
      </ActionButton>
    </div>

    <div class="flex-1 min-w-0">
      {#if isEditing}
        <div
          class="flex flex-col gap-2"
          onclick={(e) => e.stopPropagation()}
          onkeydown={(e) => e.stopPropagation()}
          role="presentation"
        >
          <Editor
            currentContextId={item.contextId}
            existingStashId={item.id}
            bind:content={
              () => editDrafts.get(item.id)?.content ?? "",
              (content) => changeDraft({ content })
            }
            bind:files={
              () => editDrafts.get(item.id)?.files ?? [],
              (files) => changeDraft({ files })
            }
            bind:addedAssets={
              () => editDrafts.get(item.id)?.added ?? [],
              (added) => changeDraft({ added })
            }
            bind:removedAssets={
              () => editDrafts.get(item.id)?.removed ?? [],
              (removed) => changeDraft({ removed })
            }
            initialFiles={item.attachments}
            onSave={saveEdit}
            onCancel={cancelEdit}
            saveLabel={$_("common.save")}
            autoFocus={focusEditor}
            {availableTags}
            {refCandidates}
            minHeight={stashHeight}
          />
        </div>
      {:else if item.content}
        <!-- Top bar: tags and enhancement controls -->
        {#if stashTags().length > 0 || hasEnhancedVersion}
          <div class="flex items-center gap-1.5 mb-1.5 flex-wrap">
            <!-- Tags list -->
            {#if stashTags().length > 0}
              <span class="text-muted-foreground/50">
                <Tags size="10" />
              </span>
              {#each stashTags() as tag}
                <TagBadge {tag} />
              {/each}
            {/if}

            <!-- Spacer -->
            <span class="flex-1"></span>

            <!-- Enhancement controls -->
            {#if hasEnhancedVersion}
              <span
                title={$_("stashCard.hasBeenEnhanced")}
                class="text-muted-foreground/50"
              >
                <Sparkles size={10} />
              </span>

              <ActionButton
                variant="top"
                active={showEnhanced}
                onclick={(e) => {
                  e.stopPropagation();
                  toggleVersion();
                }}
                title={showEnhanced
                  ? $_("stashCard.viewOriginal")
                  : $_("stashCard.viewEnhanced")}
              >
                <ArrowLeftRight size={10} />
                <span
                  >{showEnhanced
                    ? $_("stashCard.viewEnhanced").split(" ")[1]
                    : $_("stashCard.viewOriginal").split(" ")[1]}</span
                >
              </ActionButton>
              <ActionButton
                variant="top"
                onclick={(e) => {
                  e.stopPropagation();
                  handleEnhance();
                }}
                title={$_("stashCard.regenerateEnhanced")}
                disabled={isEnhancing}
              >
                {#if isEnhancing}
                  <Loader2 size={10} class="animate-spin" />
                {:else}
                  <RefreshCw size={10} />
                {/if}
              </ActionButton>
              <ActionButton
                variant="top"
                danger
                onclick={(e) => {
                  e.stopPropagation();
                  removeEnhancedVersion();
                }}
                title={$_("stashCard.removeEnhanced")}
              >
                <X size={10} />
              </ActionButton>
            {/if}
          </div>
        {/if}
        <div
          id="stash-content-{item.id}"
          class="relative {isClamped ? 'overflow-hidden' : ''}"
          style:max-height={isClamped ? `${COLLAPSED_MAX_PX}px` : undefined}
        >
          <!-- The reference hover card also opens for keyboard users: focusin is
               the bubbling form of focus, which is what reaches this container. -->
          <!-- svelte-ignore a11y_mouse_events_have_key_events -->
          <div
            bind:this={contentRef}
            class="prose dark:prose-invert prose-xs max-w-none text-sm text-foreground/90 leading-relaxed font-sans break-words {item.completed
              ? 'line-through text-muted-foreground/70'
              : ''}"
            use:externalLinks
            ondblclick={handleDoubleClick}
            onclick={handleContentClick}
            onkeydown={handleContentKeydown}
            onmouseover={(e) => showChipPreview(e.target)}
            onmouseleave={hideChipPreviews}
            onfocusin={(e) => showChipPreview(e.target)}
            onfocusout={hideChipPreviews}
            role="presentation"
          >
            {@html renderedContent}
          </div>
          {#if isClamped}
            <div
              class="pointer-events-none absolute inset-x-0 bottom-0 h-12 bg-gradient-to-t from-card to-transparent"
            ></div>
          {/if}
        </div>
        {#if isLong}
          <button
            type="button"
            class="mt-1 inline-flex items-center gap-1 rounded px-1 py-0.5 text-[10px] text-muted-foreground hover:bg-muted hover:text-foreground transition-colors"
            aria-expanded={expanded}
            aria-controls="stash-content-{item.id}"
            onclick={(e) => {
              e.stopPropagation();
              toggleExpanded();
            }}
            onkeydown={(e) => e.stopPropagation()}
          >
            {#if expanded}
              <ChevronUp size={12} />
              {$_("stashCard.showLess")}
            {:else}
              <ChevronDown size={12} />
              {$_("stashCard.showMore")}
            {/if}
          </button>
        {/if}
      {:else}
        <div class="text-xs text-muted-foreground/50 italic text-center">
          {$_("stashCard.emptyStash")}
        </div>
      {/if}

      {#if !isEditing && item.attachments.length > 0}
        <div
          class="mt-2 flex gap-1.5 items-start leading-none {item.completed
            ? 'opacity-50'
            : ''}"
          onclick={(e) => e.stopPropagation()}
          onkeydown={(e) => e.stopPropagation()}
          role="presentation"
        >
          <!-- Drag All Attachments Button -->
          <div class="inline-block">
            <button
              class="inline-flex items-center gap-1 rounded-full border border-border bg-secondary/50 px-2 py-0.5 text-[10px] text-muted-foreground hover:bg-secondary hover:text-foreground hover:border-primary/50 transition-all cursor-grab active:cursor-grabbing"
              draggable="true"
              ondragstart={dragAttachments}
              use:tooltip
              title={`${$_("stashCard.dragAllAttachments")} (${formatBytes(totalAttachmentSize, $locale || "en")})`}
            >
              <FolderOutput size={10} class="shrink-0" />
              <span class="truncate">{item.attachments.length}</span>
            </button>
          </div>
          <div class="inline-block flex flex-wrap items-center">
            {#each item.attachments as attachment}
              <FilePreviewTooltip
                filePath={attachment.filePath}
                fileName={attachment.fileName}
                attachmentId={attachment.id}
                fileSize={attachment.fileSize}
                onclick={(resolvedPath) => openFilePreview(resolvedPath)}
              />
            {/each}
          </div>
        </div>
      {/if}

      <div
        class="mt-2 text-[10px] text-muted-foreground/50 flex items-center justify-between"
      >
        <div class="flex items-center gap-0.5">
          <!-- Add File (always visible) -->
          {#if !item.completed}
            <ActionButton
              variant="instant"
              onclick={(e) => {
                e.stopPropagation();
                handleAddFile();
              }}
              title={$_("editor.addFile")}
            >
              <Paperclip size={12} />
            </ActionButton>
          {/if}
          <!-- Enhance with AI (Instant Action) -->
          {#if canEnhance}
            <ActionButton
              variant="instant"
              class={isEnhancing ? "animate-pulse" : ""}
              onclick={(e) => {
                e.stopPropagation();
                handleEnhance();
              }}
              title={isEnhancing
                ? $_("stashCard.enhancing")
                : $_("stashCard.enhanceWithAI")}
              disabled={isEnhancing}
            >
              {#if isEnhancing}
                <Loader2 size={12} class="animate-spin" />
              {:else}
                <Sparkles size={12} />
              {/if}
            </ActionButton>
          {/if}
          <!-- Copy (Instant Action) -->
          <ActionButton
            variant="instant"
            onclick={(e) => {
              e.stopPropagation();
              handleCopy(e.shiftKey);
            }}
            title={$_("stashCard.copyToClipboard")}
          >
            <Copy size={12} />
          </ActionButton>
          <span>{getRelativeTime(item.createdAt, $_)}</span>
          {#if totalAttachmentSize > 0}
            <span>•</span>
            <span
              >{$_(
                item.attachments.length === 1
                  ? "stashCard.attachment"
                  : "stashCard.attachments",
                {
                  values: {
                    count: item.attachments.length,
                    size: formatBytes(totalAttachmentSize, $locale || "en"),
                  },
                },
              )}</span
            >
          {/if}
          {#if copied}
            <span>•</span>
            <span
              class="text-green-500 font-medium animate-pulse"
              transition:fade>{$_("stashCard.copied")}</span
            >
          {/if}
        </div>

        <div class="flex items-center gap-1">
          <div
            class="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 transition-opacity"
            onclick={(e) => e.stopPropagation()}
            onkeydown={(e) => e.stopPropagation()}
            role="presentation"
          >
            <!-- Move to Top -->
            {#if !item.completed && !isFirst}
              <ActionButton
                variant="additional"
                onclick={(e) => {
                  e.stopPropagation();
                  onMoveToTop();
                }}
                title={$_("stashCard.moveToTop")}
              >
                <ArrowUpToLine size={13} />
              </ActionButton>
            {/if}

            <!-- Move to Bottom -->
            {#if !item.completed && !isLast}
              <ActionButton
                variant="additional"
                onclick={(e) => {
                  e.stopPropagation();
                  onMoveToBottom();
                }}
                title={$_("stashCard.moveToBottom")}
              >
                <ArrowDownToLine size={13} />
              </ActionButton>
            {/if}

            <!-- Edit -->
            {#if !item.completed}
              <ActionButton
                variant="additional"
                onclick={(e) => {
                  e.stopPropagation();
                  startEditing();
                }}
                title={$_("stashCard.editContent")}
              >
                <Edit3 size={13} />
              </ActionButton>
            {/if}

            <!-- Move/Context -->
            {#if !item.completed}
              <ActionButton
                variant="additional"
                onclick={(e) => {
                  e.stopPropagation();
                  onMoveRequest();
                }}
                title={$_("stashCard.moveToContext")}
              >
                <ArrowBigRightDash size={13} />
              </ActionButton>
            {/if}

            <!-- Delete -->
            <ActionButton
              variant="additional"
              danger
              onclick={(e) => {
                e.stopPropagation();
                onDelete(e.shiftKey);
              }}
              title={$_("stashCard.shiftClickDelete")}
            >
              <Trash2 size={13} />
            </ActionButton>
          </div>

          <!-- Reorder Handle -->
          {#if showReorderHandle}
            <div
              class="reorder-handle p-1 text-muted-foreground/30 group-hover:text-muted-foreground/60 cursor-grab active:cursor-grabbing transition-colors"
              title={$_("stashCard.dragToReorder")}
              use:dragHandle
              onclick={(e) => e.stopPropagation()}
              onkeydown={(e) => e.stopPropagation()}
              role="button"
              tabindex="0"
              aria-label={$_("stashCard.dragToReorder")}
            >
              <GripVertical size={16} />
            </div>
          {/if}
        </div>
      </div>
    </div>
  </div>
</div>

<FileRefPreview
  contextId={item.contextId}
  path={hoveredFile}
  resolve={fileResolver}
  visible={!!hoveredFile}
  x={refPreviewX}
  y={refPreviewY}
  position={refPreviewBelow ? "bottom" : "top"}
/>

<StashRefPreview
  ref={hoveredRef}
  visible={!!hoveredRef}
  x={refPreviewX}
  y={refPreviewY}
  position={refPreviewBelow ? "bottom" : "top"}
  {contextName}
/>

<!-- File Preview Modal -->
<FilePreviewModal
  bind:open={previewModalOpen}
  files={item.attachments.map((a) => a.filePath)}
  bind:filePath={selectedPreviewFilePath}
  onClose={closeFilePreview}
/>

<!-- The stash was changed elsewhere while it was being edited here -->
<ConfirmationDialog
  bind:open={conflictOpen}
  title={$_("stashCard.conflict.title")}
  description={$_("stashCard.conflict.description")}
  confirmText={$_("stashCard.conflict.overwrite")}
  cancelText={$_("stashCard.conflict.keepEditing")}
  variant="destructive"
  onConfirm={() => {
    answerConflict?.(true);
    conflictOpen = false;
  }}
  onCancel={() => answerConflict?.(false)}
>
  <pre
    class="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded border border-border bg-muted/50 p-2 text-xs font-mono select-text">{conflictText}</pre>
</ConfirmationDialog>
