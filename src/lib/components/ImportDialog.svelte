<!--
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) 2026 Nico Wiedemann
-->

<script lang="ts">
    import { isComposing } from "$lib/utils/keyboard";
    import { loadContextFolders } from "$lib/stores/context-folders.svelte";
    import { _ } from "$lib/i18n";
    import { compareTimestamps } from "$lib/utils/time";
    import { portal } from "$lib/actions/portal";
    import { trapFocus } from "$lib/actions/trapFocus";
    import { getCurrentWebview } from "@tauri-apps/api/webview";
    import { onDestroy } from "svelte";
    import type {
        Context,
        StashItem,
        Attachment,
        ContextRule,
    } from "$lib/types";
    import { DesktopStorageAdapter } from "$lib/services/desktop-adapter";
    import { getRelativeTime } from "$lib/utils/date";
    import { errorText } from "$lib/errors";
    import { sameRules } from "$lib/utils/rules";
    import {
        Upload,
        FileText,
        FileArchive,
        Square,
        CheckSquare,
        AlertTriangle,
        FolderOpen,
    } from "lucide-svelte";
    import { tooltip } from "$lib/actions/tooltip";

    import { log } from "$lib/utils/log";
    let {
        open = $bindable(false),
        context,
        existingStashes,
        onClose,
        onImportComplete,
    }: {
        open: boolean;
        context: Context;
        existingStashes: StashItem[];
        onClose: () => void;
        onImportComplete: () => void;
    } = $props();

    interface Metadata {
        name?: string;
        description?: string;
        rules?: ContextRule[];
    }

    // State for import workflow
    let step = $state<"select" | "preview">("select");
    let parsedStashes = $state<StashItem[]>([]);
    let selectedIds = $state<Set<string>>(new Set());
    let duplicateIds = $state<Set<string>>(new Set());
    /** Handle for the files Rust extracted; released on commit or on close. */
    let importToken = $state<string | null>(null);
    /** Counts the archives read, so that one that arrives after closing is recognised. */
    let readings = 0;
    /** Headings whose date could not be read; those stashes fall back to now. */
    let unreadableDates = $state(0);
    /** Attachments the document links to that the archive does not hold. */
    let missingAttachments = $state<string[]>([]);
    /** The folder on this device the import will link the context to. */
    let projectFolder = $state<string | undefined>();
    /** Why reading or importing failed. Both used to reach only the console. */
    let errorMessage = $state("");
    let isImporting = $state(false);
    let isParsing = $state(false);
    let importedFileName = $state("");
    let isDragging = $state(false);

    // Metadata conflict state
    let importedMetadata = $state<Metadata | null>(null);
    /** What the user takes over from the archive into the context itself. */
    let changes: Metadata = {};
    let metadataConflict = $state<{
        name: boolean;
        description: boolean;
        rules: boolean;
    }>({ name: false, description: false, rules: false });
    let conflictDialogOpen = $state(false);
    let conflictChoices = $state<Record<string, "current" | "imported">>({
        name: "current",
        description: "current",
        rules: "current",
    });

    const adapter = new DesktopStorageAdapter();
    let unlistenDrop: (() => void) | null = null;

    // Reset state when dialog opens
    let hasOpened = $state(false);
    $effect(() => {
        if (open) {
            hasOpened = true;
            step = "select";
            parsedStashes = [];
            selectedIds = new Set();
            duplicateIds = new Set();
            importToken = null;
            unreadableDates = 0;
            missingAttachments = [];
            errorMessage = "";
            isImporting = false;
            isParsing = false;
            importedFileName = "";
            isDragging = false;
            importedMetadata = null;
            changes = {};
            conflictDialogOpen = false;
        } else if (hasOpened) {
            // Ensure parent state is synchronized when dialog is closed/dismissed
            // via internal mechanisms (Esc key, backdrop click)
            onClose();
        }
    });

    // Setup drag-drop listener when in select step
    $effect(() => {
        // Only setup listener when dialog is open and in select step
        if (!open || step !== "select") {
            if (unlistenDrop) {
                unlistenDrop();
                unlistenDrop = null;
            }
            return;
        }

        // Setup Tauri file drop listener
        getCurrentWebview()
            .onDragDropEvent(async (event) => {
                if (event.payload.type === "drop") {
                    const paths = event.payload.paths;
                    if (paths && paths.length > 0) {
                        const filePath = paths[0];
                        const ext = filePath.toLowerCase().split(".").pop();
                        if (ext === "md" || ext === "zip") {
                            await loadFromPath(filePath);
                        }
                    }
                    isDragging = false;
                } else if (
                    event.payload.type === "enter" ||
                    event.payload.type === "over"
                ) {
                    isDragging = true;
                } else if (event.payload.type === "leave") {
                    isDragging = false;
                }
            })
            .then((unlisten) => {
                unlistenDrop = unlisten;
            });

        // Return cleanup function
        return () => {
            if (unlistenDrop) {
                unlistenDrop();
                unlistenDrop = null;
            }
        };
    });

    // Cleanup on destroy
    onDestroy(() => {
        if (unlistenDrop) {
            unlistenDrop();
        }
    });

    // Derived stats
    let activeStashes = $derived(
        parsedStashes
            .filter((s) => !s.completed)
            .sort(
                (a, b) => compareTimestamps(b.createdAt, a.createdAt),
            ),
    );
    let completedStashes = $derived(
        parsedStashes
            .filter((s) => s.completed)
            .sort(
                (a, b) => compareTimestamps(b.createdAt, a.createdAt),
            ),
    );
    let selectedStashes = $derived(
        parsedStashes.filter((s) => selectedIds.has(s.id)),
    );
    let attachmentCount = $derived(
        parsedStashes.reduce((sum, s) => sum + (s.files?.length || 0), 0),
    );
    let duplicateCount = $derived(
        [...selectedIds].filter((id) => duplicateIds.has(id)).length,
    );

    /**
     * Open file picker and load file
     */
    async function selectFile() {
        // The backend opens the dialog, so it knows this file was picked - see handover.rs.
        const [filePath] = await adapter.pickFiles(
            $_("contexts.importDialog.selectFile"),
            false,
            [{ name: $_("contexts.importDialog.fileFilter"), extensions: ["md", "zip"] }],
        );

        if (!filePath) return;

        await loadFromPath(filePath);
    }

    /**
     * Load and parse a file from a path
     */
    async function loadFromPath(filePath: string) {
        // One chosen earlier has unpacked its files already.
        discardImport();
        const reading = ++readings;
        isParsing = true;
        errorMessage = "";
        try {
            const fileName = filePath.split(/[\\/]/).pop() || "";
            importedFileName = fileName;

            // Rust unzips, parses and finds duplicates. Doing it here meant inflating
            // the archive on the UI thread and comparing every parsed stash against
            // every existing one in JavaScript.
            const preview = await adapter.readImportArchive(filePath, context.id);
            if (reading !== readings) {
                // Closed in the meantime.
                void adapter.discardImport(preview.token);
                return;
            }

            parsedStashes = preview.stashes;
            duplicateIds = new Set(preview.duplicateIds);
            importToken = preview.token;
            unreadableDates = preview.unreadableDates;
            missingAttachments = preview.missingAttachments ?? [];
            projectFolder = preview.metadata?.projectFolder;

            const metadata: Metadata | undefined = preview.metadata
                ? {
                      name: preview.metadata.name,
                      description: preview.metadata.description,
                      rules: preview.metadata.rules as ContextRule[],
                  }
                : undefined;

            // Check for metadata conflicts
            if (metadata) {
                importedMetadata = metadata;
                changes = {};
                conflictChoices = { name: "current", description: "current", rules: "current" };
                const hasConflicts = detectMetadataConflicts(metadata);

                if (hasConflicts) {
                    conflictDialogOpen = true;
                    // We pause here. The dialog will handle the rest.
                    // Select non-completed, non-duplicate stashes by default for preview
                    // (This will be visible behind the conflict dialog or after it closes)
                    selectedIds = new Set(
                        parsedStashes
                            .filter(
                                (s) => !s.completed && !duplicateIds.has(s.id),
                            )
                            .map((s) => s.id),
                    );
                    return; // Stop here, wait for user resolution
                }
            }


            // Select non-completed, non-duplicate stashes by default
            selectedIds = new Set(
                parsedStashes
                    .filter((s) => !s.completed && !duplicateIds.has(s.id))
                    .map((s) => s.id),
            );

            step = "preview";
        } catch (e) {
            log.error("Failed to parse file:", e);
            if (reading === readings) {
                errorMessage = errorText(e, $_("contexts.importDialog.readFailed"));
            }
        } finally {
            if (reading === readings) isParsing = false;
        }
    }

    /**
     * Detect conflicts between imported metadata and current context
     */
    function detectMetadataConflicts(metadata: Metadata): boolean {
        let hasConflict = false;
        const conflicts = { name: false, description: false, rules: false };

        // Check name
        if (metadata.name && metadata.name !== context.name) {
            conflicts.name = true;
            hasConflict = true;
        }

        // Check description (treat falsy as empty string for comparison)
        const currentDesc = context.description || "";
        const importedDesc = metadata.description || "";
        if (importedDesc !== currentDesc) {
            conflicts.description = true;
            hasConflict = true;
        }

        // Check rules, by what they do rather than by their JSON text.
        if (!sameRules(context.rules, metadata.rules)) {
            conflicts.rules = true;
            hasConflict = true;
        }

        metadataConflict = conflicts;
        return hasConflict;
    }
    /**
     * Resolve conflicts and proceed to preview
     */
    function resolveConflictAndImport() {
        if (!importedMetadata) return;

        // Kept here until the import has gone through. The context belongs to the list behind
        // this dialog: changed right away, it stayed changed when the import was called off.
        changes = {};
        if (conflictChoices.name === "imported" && importedMetadata.name) {
            changes.name = importedMetadata.name;
        }
        if (conflictChoices.description === "imported") {
            changes.description = importedMetadata.description ?? "";
        }
        if (conflictChoices.rules === "imported" && importedMetadata.rules) {
            changes.rules = importedMetadata.rules;
        }

        conflictDialogOpen = false;
        step = "preview";
    }

    /**
     * Toggle selection for a single stash
     */
    function toggleStash(id: string) {
        if (selectedIds.has(id)) {
            selectedIds.delete(id);
        } else {
            selectedIds.add(id);
        }
        selectedIds = new Set(selectedIds);
    }

    /**
     * Select all stashes
     */
    function selectAll() {
        selectedIds = new Set(parsedStashes.map((s) => s.id));
    }

    /**
     * Deselect all stashes
     */
    function deselectAll() {
        selectedIds = new Set();
    }

    /**
     * Import the selected stashes.
     *
     * One command for the lot: Rust writes every stash and moves every extracted file in
     * a single transaction. This used to be a sequential loop issuing two commands per
     * stash plus one per attachment, each of which blocked the UI thread.
     */
    async function handleImport() {
        if (selectedIds.size === 0 || !importToken) return;

        isImporting = true;
        errorMessage = "";
        try {
            await adapter.commitImport(context.id, selectedStashes, importToken);
            importToken = null;
            if (Object.keys(changes).length > 0) {
                await adapter.updateContext({ ...$state.snapshot(context), ...changes });
            }
            // The import links the archive's project folder when it exists here.
            await loadContextFolders(true);

            onImportComplete();
            open = false;
        } catch (e) {
            log.error("Import failed:", e);
            errorMessage = errorText(e, $_("contexts.importDialog.importFailed"));
        } finally {
            isImporting = false;
        }
    }


    const uid = $props.id();
    const titleId = `${uid}-title`;
    const descriptionId = `${uid}-description`;
    const conflictTitleId = `${uid}-conflict-title`;
    const conflictDescriptionId = `${uid}-conflict-description`;

    /**
     * Escape closes the conflict dialog first, since it sits on top of the import one.
     */
    function handleKeydown(event: KeyboardEvent) {
        if (event.key !== "Escape" || isComposing(event)) return;

        if (conflictDialogOpen) {
            event.preventDefault();
            conflictDialogOpen = false;
            return;
        }

        if (open) {
            event.preventDefault();
            handleClose();
        }
    }

    /**
     * Handle dialog close
     */
    function handleClose() {
        // The files are being copied from where they were unpacked. Closing removes that, and
        // the stashes came in without the ones that were still to come.
        if (isImporting) return;
        readings++;
        discardImport();
        open = false;
    }

    /** An abandoned import leaves its extracted files behind otherwise. */
    function discardImport() {
        if (!importToken) return;
        void adapter.discardImport(importToken);
        importToken = null;
    }

    /**
     * Get preview text for a stash (truncated)
     */
    function getPreviewText(stash: StashItem): string {
        const text = stash.content.trim();
        if (!text) return $_("stashCard.emptyStash");
        if (text.length > 60) return text.slice(0, 60) + "…";
        return text;
    }
</script>

<svelte:window onkeydown={handleKeydown} />

<!--
  Plain `{#if}` overlays rather than bits-ui Dialogs, here and for the conflict dialog
  below. See the note in CloudAuthModal: bits-ui unmounts a dialog from inside a
  `requestAnimationFrame` that waits on the panel's animations to settle, and a window
  that is not painting frames never gets there - the closed dialog stays in the DOM with
  `pointer-events: none` still on `<body>`, so the app looks fine and ignores every click
  until a reload. This dialog hands the foreground to the OS file picker partway through,
  which is exactly when a window stops being painted, so it is a close that can land in
  that gap. `{#if}` tears the panel down synchronously, painted or not, and the entry
  animation is gone because one that starts at `opacity: 0` would leave the panel
  invisible for as long as the window is hidden.
-->
{#if open}
    <div
        use:portal={"body"}
        class="fixed inset-0 z-[100] bg-black/50 backdrop-blur-sm"
        role="presentation"
        onclick={handleClose}
    ></div>

    <div
        use:portal={"body"}
        use:trapFocus
        class="fixed dialog-below-header z-[100] w-full max-w-2xl outline-none px-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descriptionId}
        tabindex="-1"
    >
            <div
                class="bg-popover text-popover-foreground border-border border shadow-lg rounded-lg flex flex-col overflow-y-auto"
            >
                <!-- Header -->
                <div class="px-4 py-3 border-b border-border shrink-0">
                    <h2
                        id={titleId}
                        class="text-base font-semibold block tracking-tight"
                    >
                        {$_("contexts.importDialog.title")}: {context.name}
                    </h2>
                    <p
                        id={descriptionId}
                        class="text-xs text-muted-foreground mt-0.5"
                    >
                        {step === "select"
                            ? $_("contexts.importDialog.selectFileDesc")
                            : $_("contexts.importDialog.selectStashes")}
                    </p>
                </div>

                {#if step === "select"}
                    <!-- File Selection Step -->
                    <div
                        class="p-8 flex flex-col items-center gap-4 border-2 border-dashed rounded-lg m-4 transition-colors
                            {isDragging
                            ? 'border-primary bg-primary/5'
                            : 'border-muted'}"
                        role="region"
                        aria-label={$_("contexts.importDialog.dropZone")}
                    >
                        <div
                            class="w-16 h-16 rounded-full bg-muted flex items-center justify-center"
                        >
                            <FolderOpen
                                size={32}
                                class="text-muted-foreground"
                            />
                        </div>
                        <p class="text-sm text-muted-foreground text-center">
                            {$_("contexts.importDialog.supportedFormats")}
                        </p>
                        <button
                            type="button"
                            class="bg-primary text-primary-foreground hover:bg-primary/90 px-4 py-2 text-sm font-medium rounded-md transition-colors flex items-center gap-2"
                            onclick={selectFile}
                            disabled={isParsing}
                        >
                            <Upload size={16} />
                            {isParsing
                                ? $_("contexts.importDialog.parsing")
                                : $_("contexts.importDialog.chooseFile")}
                        </button>
                        <p class="text-xs text-muted-foreground">
                            {$_("contexts.importDialog.dropToImport")}
                        </p>
                        {#if errorMessage}
                            <p class="text-xs text-destructive text-center" role="alert">
                                {errorMessage}
                            </p>
                        {/if}
                    </div>
                {:else}
                    <!-- Preview Step -->
                    <div class="flex-1 overflow-y-auto px-4 py-2 max-h-[50vh]">
                        {#if duplicateCount > 0}
                            <div
                                class="flex items-center gap-2 p-2 rounded-lg bg-amber-500/10 border border-amber-500/30 text-amber-600 dark:text-amber-400 text-xs mb-3"
                            >
                                <AlertTriangle size={14} />
                                <span>
                                    {$_(
                                        "contexts.importDialog.duplicatesFound",
                                        {
                                            values: { count: duplicateCount },
                                        },
                                    )}
                                </span>
                            </div>
                        {/if}

                        <!-- Active Stashes -->
                        {#if activeStashes.length > 0}
                            <div class="mb-3">
                                <div
                                    class="text-[10px] uppercase tracking-wider text-muted-foreground font-medium mb-1.5 px-1"
                                >
                                    {$_("queue.active")} ({activeStashes.length})
                                </div>
                                <div class="space-y-0.5">
                                    {#each activeStashes as stash (stash.id)}
                                        <button
                                            type="button"
                                            class="w-full flex items-center gap-2 px-2 py-1.5 rounded transition-colors text-left
                                                {selectedIds.has(stash.id)
                                                ? 'bg-primary/10'
                                                : 'hover:bg-muted/50'}"
                                            onclick={() =>
                                                toggleStash(stash.id)}
                                        >
                                            <div class="shrink-0">
                                                {#if selectedIds.has(stash.id)}
                                                    <CheckSquare
                                                        size={14}
                                                        class="text-primary"
                                                    />
                                                {:else}
                                                    <Square
                                                        size={14}
                                                        class="text-muted-foreground"
                                                    />
                                                {/if}
                                            </div>
                                            <span
                                                class="flex-1 text-sm truncate"
                                                >{getPreviewText(stash)}</span
                                            >
                                            <span
                                                class="text-[10px] text-muted-foreground shrink-0"
                                                >{getRelativeTime(
                                                    stash.createdAt,
                                                    $_,
                                                )}</span
                                            >
                                            {#if duplicateIds.has(stash.id)}
                                                <span
                                                    class="text-[10px] text-amber-500 shrink-0 cursor-help"
                                                    title={$_(
                                                        "contexts.importDialog.duplicateTooltip",
                                                    )}
                                                    use:tooltip>⚠️</span
                                                >
                                            {/if}
                                            {#if stash.files && stash.files.length > 0}
                                                <span
                                                    class="text-[10px] text-muted-foreground shrink-0"
                                                    >📎{stash.files
                                                        .length}</span
                                                >
                                            {/if}
                                        </button>
                                    {/each}
                                </div>
                            </div>
                        {/if}

                        <!-- Completed Stashes -->
                        {#if completedStashes.length > 0}
                            <div>
                                <div
                                    class="text-[10px] uppercase tracking-wider text-muted-foreground font-medium mb-1.5 px-1"
                                >
                                    {$_("queue.completed")} ({completedStashes.length})
                                </div>
                                <div class="space-y-0.5">
                                    {#each completedStashes as stash (stash.id)}
                                        <button
                                            type="button"
                                            class="w-full flex items-center gap-2 px-2 py-1.5 rounded transition-colors text-left opacity-60
                                                {selectedIds.has(stash.id)
                                                ? 'bg-primary/10'
                                                : 'hover:bg-muted/50'}"
                                            onclick={() =>
                                                toggleStash(stash.id)}
                                        >
                                            <div class="shrink-0">
                                                {#if selectedIds.has(stash.id)}
                                                    <CheckSquare
                                                        size={14}
                                                        class="text-primary"
                                                    />
                                                {:else}
                                                    <Square
                                                        size={14}
                                                        class="text-muted-foreground"
                                                    />
                                                {/if}
                                            </div>
                                            <span
                                                class="flex-1 text-sm truncate line-through"
                                                >{getPreviewText(stash)}</span
                                            >
                                            <span
                                                class="text-[10px] text-muted-foreground shrink-0"
                                                >{getRelativeTime(
                                                    stash.createdAt,
                                                    $_,
                                                )}</span
                                            >
                                            {#if duplicateIds.has(stash.id)}
                                                <span
                                                    class="text-[10px] text-amber-500 shrink-0 cursor-help"
                                                    title={$_(
                                                        "contexts.importDialog.duplicateTooltip",
                                                    )}
                                                    use:tooltip>⚠️</span
                                                >
                                            {/if}
                                            {#if stash.files && stash.files.length > 0}
                                                <span
                                                    class="text-[10px] text-muted-foreground shrink-0"
                                                    >📎{stash.files
                                                        .length}</span
                                                >
                                            {/if}
                                        </button>
                                    {/each}
                                </div>
                            </div>
                        {/if}

                        {#if parsedStashes.length === 0}
                            <div
                                class="text-center py-8 text-muted-foreground text-sm"
                            >
                                {$_("contexts.importDialog.noStashesFound")}
                            </div>
                        {/if}
                    </div>

                    <!-- Footer -->
                    <div class="p-4 border-t border-border space-y-4 shrink-0">
                        <!-- Selection controls -->
                        <div class="flex items-center justify-between text-xs">
                            <div class="flex gap-2">
                                <button
                                    type="button"
                                    class="text-primary hover:underline"
                                    onclick={selectAll}
                                >
                                    {$_("contexts.exportDialog.selectAll")}
                                </button>
                                <span class="text-muted-foreground">|</span>
                                <button
                                    type="button"
                                    class="text-primary hover:underline"
                                    onclick={deselectAll}
                                >
                                    {$_("contexts.exportDialog.deselectAll")}
                                </button>
                            </div>
                            <div class="text-muted-foreground">
                                {selectedIds.size} / {parsedStashes.length}
                            </div>
                        </div>

                        <!-- File info -->
                        <div
                            class="flex items-center gap-2 text-xs text-muted-foreground"
                        >
                            {#if importedFileName.endsWith(".zip")}
                                <FileArchive size={14} />
                            {:else}
                                <FileText size={14} />
                            {/if}
                            <span class="truncate">{importedFileName}</span>
                            {#if attachmentCount > 0}
                                <span class="text-muted-foreground">
                                    {$_(
                                        attachmentCount === 1
                                            ? "contexts.importDialog.attachment"
                                            : "contexts.importDialog.attachments",
                                        { values: { count: attachmentCount } },
                                    )}
                                </span>
                            {/if}
                        </div>

                        {#if unreadableDates > 0}
                            <div class="text-xs text-amber-600 dark:text-amber-500">
                                {$_("contexts.importDialog.unreadableDates", {
                                    values: { count: unreadableDates },
                                })}
                            </div>
                        {/if}

                        {#if missingAttachments.length > 0}
                            <div class="text-xs text-amber-600 dark:text-amber-500">
                                {$_("contexts.importDialog.missingAttachments", {
                                    values: {
                                        count: missingAttachments.length,
                                        names: missingAttachments.join(", "),
                                    },
                                })}
                            </div>
                        {/if}

                        {#if projectFolder}
                            <div class="text-xs text-muted-foreground break-all">
                                {$_("contexts.importDialog.projectFolder", {
                                    values: { path: projectFolder },
                                })}
                            </div>
                        {/if}

                        {#if errorMessage}
                            <div class="text-xs text-destructive" role="alert">
                                {errorMessage}
                            </div>
                        {/if}

                        <!-- Action buttons -->
                        <div class="flex justify-end gap-2">
                            <button
                                type="button"
                                class="px-3 py-2 text-sm font-medium hover:bg-muted rounded-md transition-colors"
                                onclick={handleClose}
                                disabled={isImporting}
                            >
                                {$_("common.cancel")}
                            </button>
                            <button
                                type="button"
                                class="bg-primary text-primary-foreground hover:bg-primary/90 px-4 py-2 text-sm font-medium rounded-md transition-colors flex items-center gap-2 disabled:opacity-50 disabled:cursor-not-allowed"
                                onclick={handleImport}
                                disabled={selectedIds.size === 0 || isImporting}
                            >
                                <Upload size={16} />
                                {isImporting
                                    ? $_("common.loading")
                                    : $_("contexts.importDialog.import")}
                            </button>
                        </div>
                    </div>
                {/if}
            </div>
    </div>
{/if}

{#if conflictDialogOpen && importedMetadata}
    <div
        use:portal={"body"}
        class="fixed inset-0 z-[200] bg-black/50 backdrop-blur-sm"
        role="presentation"
        onclick={() => (conflictDialogOpen = false)}
    ></div>

    <div
        use:portal={"body"}
        use:trapFocus
        class="fixed dialog-below-header z-[200] w-full max-w-2xl outline-none px-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby={conflictTitleId}
        aria-describedby={conflictDescriptionId}
        tabindex="-1"
    >
                <div
                    class="bg-background text-foreground border-border border shadow-lg rounded-lg flex flex-col overflow-hidden"
                >
                    <div class="px-6 py-4 border-b border-border">
                        <h2 id={conflictTitleId} class="text-lg font-semibold">
                            {$_("contexts.importDialog.conflictTitle")}
                        </h2>
                        <p
                            id={conflictDescriptionId}
                            class="text-sm text-muted-foreground"
                        >
                            {$_("contexts.importDialog.conflictDescription")}
                        </p>
                    </div>

                    <div class="p-6 space-y-6 overflow-y-auto">
                        <!-- Metadata Fields -->
                        {#each ["name", "description", "rules"] as field}
                            {#if metadataConflict[field as keyof Metadata]}
                                <div
                                    class="grid grid-cols-2 gap-4 items-stretch"
                                >
                                    <!-- Current Value -->
                                    <button
                                        class="p-4 rounded-lg border-2 text-left transition-all relative h-full flex flex-col {conflictChoices[
                                            field
                                        ] === 'current'
                                            ? 'border-primary bg-primary/5 ring-1 ring-primary/20'
                                            : 'border-border bg-muted/30 opacity-60 hover:opacity-80 hover:border-primary/50'}"
                                        onclick={() =>
                                            (conflictChoices[field] =
                                                "current")}
                                    >
                                        <div
                                            class="text-xs font-semibold text-muted-foreground mb-2 uppercase tracking-wider flex items-center justify-between"
                                        >
                                            {$_("common.current")}
                                            {#if conflictChoices[field] === "current"}
                                                <div
                                                    class="w-2 h-2 rounded-full bg-primary shadow-[0_0_8px_rgba(var(--primary),0.5)]"
                                                ></div>
                                            {/if}
                                        </div>
                                        <div
                                            class="font-medium text-sm break-words whitespace-pre-wrap"
                                        >
                                            {field === "rules"
                                                ? JSON.stringify(
                                                      context.rules,
                                                      null,
                                                      2,
                                                  )
                                                : context[
                                                      field as keyof Context
                                                  ] || "—"}
                                        </div>
                                    </button>

                                    <!-- Imported Value -->
                                    <button
                                        class="p-4 rounded-lg border-2 text-left transition-all relative h-full flex flex-col {conflictChoices[
                                            field
                                        ] === 'imported'
                                            ? 'border-primary bg-primary/5 ring-1 ring-primary/20'
                                            : 'border-border bg-muted/30 opacity-60 hover:opacity-80 hover:border-primary/50'}"
                                        onclick={() =>
                                            (conflictChoices[field] =
                                                "imported")}
                                    >
                                        <div
                                            class="text-xs font-semibold text-muted-foreground mb-2 uppercase tracking-wider flex items-center justify-between"
                                        >
                                            {$_("common.imported")}
                                            {#if conflictChoices[field] === "imported"}
                                                <div
                                                    class="w-2 h-2 rounded-full bg-primary shadow-[0_0_8px_rgba(var(--primary),0.5)]"
                                                ></div>
                                            {/if}
                                        </div>
                                        <div
                                            class="font-medium text-sm break-words whitespace-pre-wrap"
                                        >
                                            {field === "rules"
                                                ? JSON.stringify(
                                                      importedMetadata.rules,
                                                      null,
                                                      2,
                                                  )
                                                : importedMetadata[
                                                      field as keyof Metadata
                                                  ] || "—"}
                                        </div>
                                    </button>
                                </div>
                            {/if}
                        {/each}
                    </div>

                    <div
                        class="px-6 py-4 border-t border-border bg-muted/20 flex justify-end gap-2"
                    >
                        <button
                            class="px-4 py-2 text-sm font-medium hover:bg-muted rounded-md transition-colors"
                            onclick={() => (conflictDialogOpen = false)}
                        >
                            {$_("common.cancel")}
                        </button>
                        <button
                            class="bg-primary text-primary-foreground hover:bg-primary/90 px-4 py-2 text-sm font-medium rounded-md transition-colors"
                            onclick={resolveConflictAndImport}
                        >
                            {$_("contexts.importDialog.confirmImport")}
                        </button>
                    </div>
                </div>
    </div>
{/if}
