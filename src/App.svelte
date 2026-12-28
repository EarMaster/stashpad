<!--
// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2025-2026 Nico Wiedemann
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
   import {
      DesktopStorageAdapter,
   } from "$lib/services/desktop-adapter";
   import { CloudSyncService, type SyncStatus, type SyncStatusDetail } from "$lib/services/cloud-sync";
   import { _ } from "$lib/i18n";
   import type { Settings, StashItem, Context, Attachment, LocalKeyStatus } from "$lib/types";
   import Header from "$lib/components/Header.svelte";
   import Editor from "$lib/components/Editor.svelte";
   import Queue from "$lib/components/Queue.svelte";
   import SettingsView from "$lib/components/Settings.svelte";
   import ContextManager from "$lib/components/ContextManager.svelte";
   import ContextSwitcher from "$lib/components/ContextSwitcher.svelte";
   import ConfirmationDialog from "$lib/components/ConfirmationDialog.svelte";
   import ErrorFallback from "$lib/components/ErrorFallback.svelte";
   import DeviceKeyPrompt from "$lib/components/DeviceKeyPrompt.svelte";
   import { reportError } from "$lib/utils/error-reporting";
   import { onMount, untrack } from "svelte";
   import { fly } from "svelte/transition";
   import { Sparkles } from "lucide-svelte";
   import { getCurrentWindow } from "@tauri-apps/api/window";
   import { ActiveWindow } from "$lib/stores/active-window.svelte";
   import { editDrafts } from "$lib/stores/edit-drafts.svelte";
   import { DraftKeeper, type Drafts } from "$lib/stores/draft-keeper";
   import { watchFullscreen } from "$lib/stores/window-frame.svelte";
   import { listen } from "@tauri-apps/api/event";
   import { check } from "@tauri-apps/plugin-updater";
   import { relaunch } from "@tauri-apps/plugin-process";
   import { message } from "@tauri-apps/plugin-dialog";
   import { updateChecker } from "$lib/stores/updater.svelte";
   import { APP_VERSION } from "$lib/utils/version";
   import UpdateNotice from "$lib/components/UpdateNotice.svelte";
   import { errorText } from "$lib/errors";
   import { showError } from "$lib/utils/show-error";
   import { isHeldWith, matchesShortcut } from "$lib/utils/shortcut";
   import { nowMs } from "$lib/utils/time";
   import { isComposing } from "$lib/utils/keyboard";
   import { onStashLink } from "$lib/utils/deep-link";

   import { log } from "$lib/utils/log";
   /**
    * Hand a caught render error to the reporter.
    *
    * `<svelte:boundary>` swallows the error once it has a `failed` snippet, so without
    * this the panel would appear with nothing written to the log.
    */
   function reportRenderError(error: unknown): void {
      reportError("render", error);
   }

   let transferMode = $state("Drag");
   let refreshTrigger = $state(0);
   let view = $state<"Main" | "Settings" | "Contexts">("Main");
   let navigationSource = $state<"Settings" | "Switcher">("Settings");
   let movingStash = $state<StashItem | null>(null);
   let newlyAddedStashId = $state<string | null>(null);
   let allTags = $state<string[]>([]);
   let refCandidates = $state<StashItem[]>([]);

   // What is being written, starting with what was in the editor when the app ended.
   const restored = (window as Window & { __initialDrafts__?: Drafts }).__initialDrafts__;
   delete (window as Window & { __initialDrafts__?: Drafts }).__initialDrafts__;
   let editorDraft = $state(restored?.content ?? "");
   let editorFiles = $state<Attachment[]>(restored?.files ?? []);

   /** A stash to show, from a `stashpad://` link. The queue clears it once it has. */
   let linkedStashId = $state<string | null>(null);

   let showExitConfirmation = $state(false);
   let isWin10 = $state(false);
   let showUpdateNotice = $state(false);
   let isCheckingForUpdates = $derived(updateChecker.status === "checking");

   // Cloud sync status
   let syncStatus: SyncStatus = $state("idle");
   let syncStatusMessage: string = $state("");
   // Set only where the raw message would be a technical string; the components translate
   // it and fall back to `syncStatusMessage` when it is null.
   let syncStatusDetail: SyncStatusDetail | null = $state(null);
   let showPromptReloadedToast = $state(false);

   const appWindow = getCurrentWindow();
   const adapter = new DesktopStorageAdapter();
   const draftKeeper = new DraftKeeper((drafts) => adapter.saveDrafts(drafts));

   $effect(() => {
      draftKeeper.note({
         content: editorDraft,
         files: $state.snapshot(editorFiles),
         edits: editDrafts.changed(),
      });
   });

   let localKeyStatus = $state<LocalKeyStatus>("notNeeded");
   /** The user went on without entering the passphrase. The settings can ask for it again. */
   let localKeySkipped = $state(false);
   const cloudSync = new CloudSyncService(adapter);

   updateChecker.configure({
      check: (options) => check(options),
      installationSource: () => adapter.getInstallationSource(),
      beforeInstall: () => draftKeeper.flush(),
      relaunch,
      now: () => nowMs(),
      // Mutate the shared settings object rather than replacing it: Header and Settings
      // hold bindings into this one, and a fresh object would detach them.
      persist: (patch) => {
         Object.assign(settings, patch);
         saveSettings();
      },
   });

   /**
    * Install the pending update, reporting a failure instead of swallowing it.
    *
    * Only reachable for a build we own; the store refuses anything managed by a store or
    * a package manager.
    */
   async function installUpdate() {
      try {
         await updateChecker.install();
      } catch (e) {
         await message(
            $_("settings.updates.installFailed", {
               values: { error: errorText(e) },
            }),
            { title: $_("settings.updates.updateAvailable"), kind: "error" },
         );
      }
   }

   /**
    * Open the header popover, fetching the details first if all we have is a version.
    *
    * After a restart the indicator is driven by the version remembered in settings, with
    * no release notes and no downloaded update behind it. Checking on demand fills those
    * in, so the popover never has to render a half-known update.
    */
   async function openUpdateNotice() {
      if (showUpdateNotice) {
         showUpdateNotice = false;
         return;
      }
      if (!updateChecker.available) {
         await updateChecker.check();
         if (updateChecker.lastResult === "error") {
            await message(
               $_("settings.updates.checkFailed", {
                  values: { error: updateChecker.lastError ?? "" },
               }),
               { title: $_("settings.updates.checkFailedTitle"), kind: "error" },
            );
            return;
         }
      }
      showUpdateNotice = updateChecker.available !== null;
   }

   /**
    * A check the user asked for, from the Settings panel or the menu bar.
    *
    * Where the answer appears depends on what the user can already see, because a native
    * dialog is a poor place for it: the release notes are markdown and a whole changelog,
    * which an OS alert renders as raw `**` and `###`.
    *
    *  - Settings open: the Updates section reports all three outcomes inline. No dialog.
    *  - Main view: an available update opens the header popover; the two outcomes with
    *    nothing to show get a short dialog, so a menu-bar check is never silent.
    *
    * The automatic checks say nothing at all and let the header indicator carry the news.
    */
   async function handleExplicitCheck() {
      const inSettings = view === "Settings";
      await updateChecker.check({ interactive: true });
      if (inSettings) return;

      switch (updateChecker.lastResult) {
         case "available":
            showUpdateNotice = true;
            return;
         case "up-to-date":
            await message($_("settings.updates.noUpdateMessage"), {
               title: $_("settings.updates.noUpdateTitle"),
               kind: "info",
            });
            return;
         case "error":
            // Previously this path only reached console.error, which is exactly why a
            // broken update check was indistinguishable from a dead button.
            await message(
               $_("settings.updates.checkFailed", {
                  values: { error: updateChecker.lastError ?? "" },
               }),
               { title: $_("settings.updates.checkFailedTitle"), kind: "error" },
            );
            return;
      }
   }

   onMount(() => {
      adapter.isWindows10().then((v) => (isWin10 = v));
      // Only ever resolves to something other than "notNeeded" on a machine with no OS
      // credential store, so on Windows, macOS and any desktop Linux this is one call
      // that settles to "notNeeded" and the prompt never mounts.
      adapter.localKeyStatus().then((s) => (localKeyStatus = s));
      // The automatic schedule starts from applySettings instead, once the persisted
      // last-check timestamp is actually available to read.
      const unlistenMenuUpdate = listen("menu:check-for-updates", () => {
         void handleExplicitCheck();
      });
      const stopWatchingFullscreen = watchFullscreen();
      void activeWindow.start();
      const unlisten = appWindow.onCloseRequested(async (event) => {
         if (
            editorDraft.trim() ||
            editorFiles.length > 0 ||
            editDrafts.hasChanges()
         ) {
            event.preventDefault();
            showExitConfirmation = true;
            return;
         }
         // So that a stash saved a moment ago does not come back as a draft.
         await draftKeeper.flush();
      });

      // Here rather than in the queue, which is gone while the settings are open and is
      // made anew after them.
      const unlistenStashLink = onStashLink((id) => {
         log.info(`Opening stash ${id} from a link`);
         // The name and the description of a context are saved when their field is left.
         (document.activeElement as HTMLElement | null)?.blur();
         closeContextSelector();
         view = "Main";
         linkedStashId = id;
      }).catch((e) => {
         log.error("Could not listen for stash links:", e);
         return () => {};
      });

      // A refresh that lands while the window is not on screen is deferred until it
      // is, because nothing in the webview animates while the window is hidden.
      //
      // Chromium stops producing frames for a window that is hidden or fully covered,
      // and every teardown in the UI hangs off one: a Svelte `transition:` ends when
      // its Web Animation reports finished, an `animate:flip` ticks on
      // `requestAnimationFrame`, and bits-ui unmounts a dialog from inside one. Change
      // the queue while no frames are coming and those animations start but never end,
      // so the elements they belong to are never removed and the layout is left part
      // way through a move - the window comes back looking normal but wedged, and only
      // a reload clears it. It is a sync from another machine that gets to do this,
      // since it is the one thing that redraws the queue while nobody is looking.
      //
      // Deferring costs nothing: the refresh is for a view no one can see, and it runs
      // the moment the window is back. While the window is visible this is a straight
      // pass-through, hidden or not being the only thing it tests.
      let refreshPending = false;

      const refresh = () => {
         refreshTrigger++;
         void refreshContexts();
      };

      const requestRefresh = () => {
         if (document.hidden) {
            refreshPending = true;
            return;
         }
         refresh();
      };

      const handleVisibilityChange = () => {
         if (document.hidden || !refreshPending) return;
         refreshPending = false;
         refresh();
      };

      document.addEventListener("visibilitychange", handleVisibilityChange);

      // Periodic cleanup for "after-n-days" strategy (every 5 minutes)
      const cleanupInterval = setInterval(
         () => {
            if (settings.clearCompletedStrategy === "after-n-days") {
               adapter.triggerAutoCleanup().then((removed) => {
                  // Only when something was actually deleted. This fires every five
                  // minutes and usually has nothing to clean, so refreshing regardless
                  // reloaded the whole stash list for no reason.
                  if (removed > 0) requestRefresh();
               });
            }
         },
         5 * 60 * 1000,
      ); // 5 minutes

      // Listen to sync status changes
      const unsubscribeSync = cloudSync.addListener(
         ({ status, message, appliedRemoteChanges, detail, account }) => {
            syncStatus = status;
            syncStatusMessage = message || "";
            syncStatusDetail = detail;
            // The backend's to write and ours to show. Not saved from here: the backend
            // has them already, and ignores ours.
            if (account && settings.cloudConfig) {
               Object.assign(settings.cloudConfig, account);
            }
            // Only when the sync actually wrote server data locally. Refreshing on every
            // success reloaded the entire stash list - content and attachments, over IPC,
            // followed by a full re-render - after syncs that had pulled nothing at all,
            // which is most of them.
            // Keyed on the flag alone, not on the status. A sync can pull remote data
            // down and still report 'error' because an *upload* failed; gating on
            // "success" meant those pulled stashes stayed invisible until something
            // else happened to reload the queue.
            if (appliedRemoteChanges) {
               requestRefresh();
            }
         },
      );

      // Listen for prompt reload event
      const handlePromptReloaded = () => {
         showPromptReloadedToast = true;
         setTimeout(() => (showPromptReloadedToast = false), 3000);
      };
      window.addEventListener("stashpad:prompt-reloaded", handlePromptReloaded);

      return () => {
         unlisten.then((f) => f());
         stopWatchingFullscreen();
         activeWindow.stop();
         unlistenMenuUpdate.then((f) => f());
         unlistenStashLink.then((f) => f());
         clearInterval(cleanupInterval);
         document.removeEventListener(
            "visibilitychange",
            handleVisibilityChange,
         );
         unsubscribeSync();
         cloudSync.dispose();
         updateChecker.dispose();
         window.removeEventListener(
            "stashpad:prompt-reloaded",
            handlePromptReloaded,
         );
      };
   });

   // Centralized settings state
   let settings = $state<Settings>({
      autoContextDetection: true,
      visualEffectsEnabled: undefined,
      activeContextId: "default",
      shortcuts: {
         switch_context: "CommandOrControl+P",
      },
   });

   // Centralized contexts state
   let contexts = $state<Context[]>([]);

   let currentContextId = $derived(settings.activeContextId || "default");

   const activeWindow = new ActiveWindow(adapter);
   /** Before that, saving would put the defaults above in place of what the user has set. */
   let settingsLoaded = $state(false);

   /** The title of the window the context in use was detected from. */
   let autoDetectedWindowTitle = $derived(
      settings.autoContextDetection &&
         activeWindow.current?.detectedContextId === currentContextId
         ? activeWindow.current.windowTitle
         : undefined,
   );

   // Switch to the context of the window the user went to, once for each time they do. A
   // context picked by hand in between stays until the next.
   $effect(() => {
      if (!settingsLoaded) return;
      if (!settings.autoContextDetection) {
         // Turned on again, it starts with the window the user came from.
         activeWindow.forget();
         return;
      }
      const id = activeWindow.pendingContextId;
      // Unknown: deleted, or from another device and not loaded yet.
      if (view !== "Main" || !id || !isContext(id)) return;
      activeWindow.handled();
      untrack(() => followWindow(id));
   });

   function isContext(id: string): boolean {
      return id === "default" || contexts.some((c) => c.id === id);
   }

   function followWindow(id: string) {
      if (settings.activeContextId === id) return;
      settings.activeContextId = id;
      adapter
         .saveSettings(settings)
         .catch((e) => log.error("Could not remember the detected context:", e));
      void noteContextUse(id);
   }

   let isGlass = $derived(
      settings.visualEffectsEnabled ??
         (isWin10
            ? false
            : !window.matchMedia("(prefers-reduced-transparency: reduce)")
                 .matches),
   );

   // Context Switching Logic
   let contextSelectorOpen = $state(false);
   let isCycling = $state(false); // Track if user is cycling through contexts
   let stashCounts = $state<Record<string, number>>({});

   // Load stash counts when context switcher opens
   $effect(() => {
      if (contextSelectorOpen) {
         adapter.loadStashes().then((stashes: StashItem[]) => {
            const counts: Record<string, number> = { default: 0 };
            contexts.forEach((ctx) => (counts[ctx.id] = 0));
            stashes.forEach((stash) => {
               if (!stash.completed) {
                  const ctxId = stash.contextId || "default";
                  counts[ctxId] = (counts[ctxId] || 0) + 1;
               }
            });
            stashCounts = counts;
         });
      }
   });

   let switchShortcut = $derived(
      settings.shortcuts["switch_context"] || "CommandOrControl+P",
   );

   /**
    * The one way to close it. A move that was called off by any other than its own way was
    * still pending, and the next context picked in the settings got the stash.
    */
   function closeContextSelector() {
      contextSelectorOpen = false;
      isCycling = false;
      movingStash = null;
   }

   function handleKeydown(e: KeyboardEvent) {
      if (isComposing(e)) return;
      if (matchesShortcut(e, switchShortcut)) {
         e.preventDefault();
         if (!contextSelectorOpen) {
            contextSelectorOpen = true;
            isCycling = false; // Reset cycling state on initial open
         } else {
            // Cycle selection
            selectNextContext();
            isCycling = true; // We are now cycling
         }
         return;
      }

      // Handle navigation keys when context switcher is open
      if (contextSelectorOpen) {
         if (e.key === "ArrowDown") {
            e.preventDefault();
            contextSwitcher?.next();
         } else if (e.key === "ArrowUp") {
            e.preventDefault();
            contextSwitcher?.prev();
         } else if (e.key === "Enter") {
            // A button that has the focus does what it says. A row is one, too.
            if ((e.target as Element | null)?.closest?.("button")) return;
            e.preventDefault();
            contextSwitcher?.confirm();
         } else if (e.key === "Escape") {
            e.preventDefault();
            closeContextSelector();
         }
      }
   }

   function handleKeyup(e: KeyboardEvent) {
      if (!contextSelectorOpen) return;
      // If we were cycling (i.e. pressed shortcut > 1 time), confirm on release
      if (isCycling && isHeldWith(e, switchShortcut)) {
         confirmContextSelection();
         isCycling = false;
      }
   }

   /**
    * Losing the window means losing the modifier.
    *
    * The switcher is an Alt+Tab-style hold: hold Ctrl, tap P to cycle, release Ctrl to
    * confirm. Windows never delivers the `keyup` for a key released while the window is
    * unfocused, so alt-tabbing away mid-cycle left the app believing Ctrl was still
    * down - the overlay stayed up, and the next unrelated Ctrl release, a paste or a
    * select-all, silently confirmed a context switch nobody asked for.
    *
    * Once focus is gone no modifier is knowable any more, so the pending selection is
    * cancelled rather than confirmed - the same thing Windows does to its own Alt+Tab
    * when something steals focus. A switcher opened by hand (the header button, a move
    * request) has `isCycling` false and is left alone; nothing about it hangs on a held
    * key. Editor.svelte resets its own Shift tracking the same way.
    */
   function handleWindowBlur() {
      if (isCycling) closeContextSelector();
   }

   // Component instance binding - don't use $state for bind:this
   let contextSwitcher = $state<{
      next: () => void;
      prev: () => void;
      confirm: () => void;
   } | null>(null);

   function selectNextContext() {
      contextSwitcher?.next();
   }

   function confirmContextSelection() {
      contextSwitcher?.confirm();
   }

   function selectContext(ctxId: string, shiftKey = false) {
      if (movingStash) {
         handleMoveStash(movingStash, ctxId, shiftKey);
      } else {
         if (settings.keepContextDetection === false) {
            settings.autoContextDetection = false;
         }
         settings.activeContextId = ctxId;
         // Whatever window was reported before this is older than the choice.
         activeWindow.handled();

         noteContextUse(ctxId);
         saveSettings();
      }
      closeContextSelector();
   }

   function saveSettings() {
      adapter
         .saveSettings(settings)
         .catch((e) => showError($_("settings.title"), e));
   }

   /** So that the switcher can list the contexts by when they were last used. */
   async function noteContextUse(id: string) {
      try {
         const lastUsed = await adapter.markContextUsed(id);
         const context = contexts.find((c) => c.id === id);
         if (context) context.lastUsed = lastUsed;
      } catch (e) {
         log.error("Could not note that a context was used", e);
      }
   }

   async function handleMoveStash(
      item: StashItem,
      targetId: string,
      keepCopy: boolean,
   ) {
      try {
         if (keepCopy) await adapter.duplicateStash(item.id, targetId);
         else await adapter.moveStash(item.id, targetId);
      } catch (e) {
         showError(
            $_(keepCopy ? "contextSwitcher.copyFailed" : "contextSwitcher.moveFailed"),
            e,
         );
      }
      refreshTrigger++;
   }

   function getAvailableContexts() {
      return [{ id: "default", name: "Default" }, ...contexts];
   }

   /**
    * Apply loaded settings to state after validation.
    * Extracted to reuse between initial load and async load.
    */
   function applySettings(loaded: Settings) {
      // Ensure defaults if missing
      if (!loaded.shortcuts) {
         loaded.shortcuts = {};
      }
      settings = loaded;

      settingsLoaded = true;

      // Fallback to default if active context is invalid/deleted
      const loadedId = loaded.activeContextId;
      if (!loadedId || !isContext(loadedId)) {
         settings.activeContextId = "default";
         saveSettings();
      }

      // The status it reports fills in `settings`, so not before they are here.
      if (!cloudSyncStarted) {
         cloudSyncStarted = true;
         void cloudSync.start();
      }

      // Only now is the persisted last-check timestamp readable. Starting the schedule
      // from onMount instead would see it as null on every launch and re-check each time.
      updateChecker.hydrate(settings, APP_VERSION);
      if (!autoChecksStarted) {
         autoChecksStarted = true;
         updateChecker.startAutoChecks();
      }
   }

   /** `applySettings` runs on both the preloaded and the fallback path; only schedule once. */
   let autoChecksStarted = false;
   let cloudSyncStarted = false;

   /** Whether they could be loaded. If not, the list stays as it was. */
   async function loadContexts(): Promise<boolean> {
      try {
         contexts = await adapter.getContexts();
         return true;
      } catch (e) {
         log.error("Failed to load contexts", e);
         return false;
      }
   }

   /**
    * Take over contexts that another device created, renamed or deleted.
    *
    * If the one in use is gone, the default one takes its place, or a stash saved meanwhile
    * would fail.
    */
   async function refreshContexts() {
      if (!(await loadContexts())) return;
      if (!isContext(currentContextId)) {
         settings.activeContextId = "default";
         saveSettings();
      }
   }

   async function loadSettings() {
      try {
         // Load contexts first so we can validate activeContextId
         await loadContexts();
         const loaded = await adapter.getSettings();
         applySettings(loaded);
      } catch (e) {
         log.error(e);
      }
   }

   // Use pre-loaded settings from main.ts if available (avoids duplicate Tauri call)
   let settingsInitialized = false;
   $effect(() => {
      if (settingsInitialized) return;
      settingsInitialized = true;

      const initial = (window as Window & { __initialSettings__?: Settings })
         .__initialSettings__;
      const initialContexts = (
         window as Window & { __initialContexts__?: Context[] }
      ).__initialContexts__;
      delete (window as Window & { __initialContexts__?: Context[] })
         .__initialContexts__;

      // Both preloaded: apply them now, before the splash fades, so the first frame is
      // already the context in use rather than the default one.
      if (initial && initialContexts) {
         contexts = initialContexts;
         applySettings(initial);
         delete (window as Window & { __initialSettings__?: Settings })
            .__initialSettings__;
         return;
      }

      loadContexts().then(() => {
         if (initial) {
            // Use pre-loaded settings immediately
            applySettings(initial);
            // Clear from window to free memory
            delete (window as Window & { __initialSettings__?: Settings })
               .__initialSettings__;
         } else {
            // Fallback: load settings from backend if not pre-loaded
            loadSettings();
         }
      });
   });

   function handleStash(id?: string) {
      if (id) newlyAddedStashId = id;
      refreshTrigger++;
   }

   $effect(() => {
      const theme = settings.theme || "system";
      const root = document.documentElement;

      // Both classes are set explicitly. Styles that only kick in under
      // prefers-color-scheme: dark scope themselves to :not(.light), so without the
      // light class a dark desktop keeps rendering them dark even on Theme = Light.
      const applyTheme = (isDark: boolean) => {
         root.classList.toggle("dark", isDark);
         root.classList.toggle("light", !isDark);
      };

      if (theme === "system") {
         const mediaQuery = window.matchMedia("(prefers-color-scheme: dark)");
         applyTheme(mediaQuery.matches);

         const handler = (e: MediaQueryListEvent) => {
            if (settings.theme === "system" || !settings.theme) {
               applyTheme(e.matches);
            }
         };

         mediaQuery.addEventListener("change", handler);
         return () => mediaQuery.removeEventListener("change", handler);
      } else {
         applyTheme(theme === "dark");
      }
   });

   // Only glass mode may leave the page unpainted so the native backdrop shows
   // through; see the html.glass rule in app.css.
   $effect(() => {
      document.documentElement.classList.toggle("glass", isGlass);
   });

   $effect(() => {
      const scale = settings.uiScale ?? 3;
      // 1->14px, 2->15px, 3->16px, 4->17px, 5->18px
      const fontSize = 16 + (scale - 3);
      document.documentElement.style.fontSize = `${fontSize}px`;
   });
</script>

<svelte:window
   onkeydown={handleKeydown}
   onkeyup={handleKeyup}
   onblur={handleWindowBlur}
/>

<main
   class="absolute inset-0 flex flex-col overflow-hidden font-sans select-none {isGlass
      ? 'bg-background/60'
      : 'bg-background text-foreground'}"
>
   <!--
      Any error thrown while rendering a view - or from an effect it owns - is caught
      here. Without this, the error escapes Svelte's flush, the batch is never
      committed, and the DOM silently stops updating: handlers still fire and state
      still changes, but nothing repaints. That reads as a frozen window recoverable
      only by a webview reload, which is how an unquoted class ternary in the
      cloud-usage bar went unnoticed for two releases.
   -->
   <svelte:boundary onerror={reportRenderError}>
      {#if contextSelectorOpen}
         <ContextSwitcher
            bind:this={contextSwitcher}
            {contexts}
            {currentContextId}
            {stashCounts}
            autoContextDetection={settings.autoContextDetection}
            mode={movingStash ? "move" : "switch"}
            onSelect={(ctx, shift) => selectContext(ctx.id, shift)}
            onCreate={async (name) => {
               try {
                  const created = await adapter.createContext(name);
                  contexts = [...contexts, created];
                  selectContext(created.id);
               } catch (e) {
                  showError($_("contexts.saveFailed"), e);
               }
            }}
            onAutoContextToggle={(enabled) => {
               settings.autoContextDetection = enabled;
               saveSettings();
            }}
            onManageContexts={() => {
               navigationSource = "Switcher";
               view = "Contexts";
            }}
            onClose={closeContextSelector}
         />
      {/if}

      {#if view === "Main"}
         <Header
            bind:transferMode
            onOpenSettings={() => {
               closeContextSelector();
               view = "Settings";
            }}
            {settings}
            {contexts}
            {currentContextId}
            windowTitle={activeWindow.current?.windowTitle}
            onOpenContextSwitcher={() => {
               contextSelectorOpen = true;
               isCycling = false;
            }}
            {syncStatus}
            {syncStatusMessage}
            {syncStatusDetail}
            updateAvailable={updateChecker.showIndicator}
            updateVersion={updateChecker.indicatorVersion ?? undefined}
            onShowUpdateNotice={() => void openUpdateNotice()}
         />

         {#if showUpdateNotice && updateChecker.showIndicator && updateChecker.available}
            <UpdateNotice
               update={updateChecker.available}
               busy={updateChecker.status === "installing"}
               onInstall={() => installUpdate()}
               onSkip={() => {
                  showUpdateNotice = false;
                  updateChecker.skipVersion();
               }}
               onRemindLater={() => {
                  showUpdateNotice = false;
                  updateChecker.remindLater();
               }}
               onClose={() => (showUpdateNotice = false)}
            />
         {/if}

         <div class="flex-1 flex flex-col min-h-0">
            <div class="p-4 shrink-0">
               <Editor
                  onStash={handleStash}
                  {currentContextId}
                  bind:content={editorDraft}
                  bind:files={editorFiles}
                  availableTags={allTags}
                  {refCandidates}
                  pasteAsAttachmentThreshold={settings.pasteAsAttachmentThreshold ??
                     500}
                  resizeImages={settings.resizeImages ?? true}
               />
            </div>

            <Queue
               {transferMode}
               {refreshTrigger}
               {currentContextId}
               {contexts}
               newStashId={newlyAddedStashId}
               onStashHandled={() => (newlyAddedStashId = null)}
               onMoveRequest={(stash) => {
                  movingStash = stash;
                  contextSelectorOpen = true;
               }}
               bind:allTags
               bind:refCandidates
               onSwitchContext={(id) => selectContext(id)}
               aiConfig={settings.aiConfig}
               {autoDetectedWindowTitle}
               bind:linkedStashId
            />
         </div>
      {:else if view === "Settings"}
         <SettingsView
            bind:settings
            {syncStatus}
            syncStatusMessage={syncStatusMessage}
            {syncStatusDetail}
            onBack={() => {
               view = "Main";
               // No need to reload, we are bound. But safe to keep or remove.
               // loadSettings();
            }}
            onOpenContexts={() => {
               navigationSource = "Settings";
               view = "Contexts";
            }}
            onCheckForUpdates={() => handleExplicitCheck()}
            onTriggerSync={() => cloudSync.sync()}
            onAuthChanged={() => cloudSync.authenticated()}
            deviceKeyStatus={localKeyStatus}
            onEnterPassphrase={() => (localKeySkipped = false)}
            {isCheckingForUpdates}
            updateInfo={updateChecker.available}
            updateVersion={updateChecker.indicatorVersion}
            updateCheckResult={updateChecker.lastResult}
            updateSittingOut={updateChecker.isSittingOut}
            isInstallingUpdate={updateChecker.status === "installing"}
            onShowUpdateAgain={() => updateChecker.showAgain()}
            onAutoUpdateChecksChanged={(enabled) =>
               updateChecker.setAutoChecks(enabled)}
            onInstallUpdate={() => installUpdate()}
            onSkipUpdate={() => updateChecker.skipVersion()}
            onRemindUpdateLater={() => updateChecker.remindLater()}
         />
      {:else if view === "Contexts"}
         <ContextManager
            onBack={() => {
               if (navigationSource === "Switcher") {
                  view = "Main";
                  contextSelectorOpen = true; // Re-open switcher
               } else {
                  view = "Settings";
               }
               loadSettings();
            }}
            onSelect={async (id) => {
               await loadContexts();
               selectContext(id);
               view = "Main";
            }}
         />
      {/if}

      <ConfirmationDialog
         bind:open={showExitConfirmation}
         title={$_("exitDialog.title")}
         description={$_("exitDialog.description")}
         confirmText={$_("exitDialog.discardAndExit")}
         variant="destructive"
         onConfirm={async () => {
            const files = [...editorFiles, ...editDrafts.discardAll()];
            editorDraft = "";
            editorFiles = [];
            for (const { id, filePath } of files) {
               await adapter
                  .deleteAsset(id, filePath)
                  .catch((e) => log.error("Could not delete a file of a discarded draft:", e));
            }
            // The effect that notes the drafts has run by now. Closing writes them.
            appWindow.close();
         }}
      />

      <!-- Prompt Reloaded Notification -->
      {#if showPromptReloadedToast}
         <div
            class="fixed bottom-6 left-1/2 -translate-x-1/2 z-[100] px-4 py-2.5 rounded-full bg-primary text-primary-foreground shadow-lg border border-primary/20 flex items-center gap-2 text-sm font-medium"
            transition:fly={{ y: 20, duration: 250 }}
         >
            <Sparkles size={16} />
            {$_("settings.aiEnhancement.systemPrompt.reloaded")}
         </div>
      {/if}

      <!-- Device passphrase. Blocks the app only on a machine with no key store, and
           only until the user has chosen once. -->
      {#if localKeyStatus === "unset" || (localKeyStatus === "locked" && !localKeySkipped)}
         <DeviceKeyPrompt
            status={localKeyStatus}
            onResolved={async () => {
               localKeyStatus = await adapter.localKeyStatus();
               // The account and the AI key were waiting for the passphrase.
               await loadSettings();
            }}
            onSkip={() => (localKeySkipped = true)}
         />
      {/if}

      {#snippet failed(error, reset)}
         <ErrorFallback {error} {reset} />
      {/snippet}
   </svelte:boundary>
</main>
