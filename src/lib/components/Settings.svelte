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
  import { DesktopStorageAdapter } from "$lib/services/desktop-adapter";
  import { fromEpochMs } from "$lib/utils/time";
  import type { SyncStatus, SyncStatusDetail } from "$lib/services/cloud-sync";
  import type { Settings, AIConfig, CloudUsage, LocalKeyStatus } from "$lib/types";
  import EncryptionPanel from "$lib/components/EncryptionPanel.svelte";
  import {
    _,
    locale,
    setLocale,
    SUPPORTED_LOCALES,
    LOCALE_DISPLAY_NAMES,
    type SupportedLocale,
  } from "$lib/i18n";
  import ShortcutInput from "./ShortcutInput.svelte";
  import CloudAuthModal from "./CloudAuthModal.svelte";
  import ConfirmationDialog from "./ConfirmationDialog.svelte";
  import {
    applySignOutFolderChoice,
    hasLinksToKeepOnSignOut,
  } from "$lib/stores/context-folders.svelte";
  import { fade } from "svelte/transition";
  import { onDestroy, onMount } from "svelte";
  import { APP_VERSION } from "$lib/utils/version";
  import { formatBytes } from "$lib/utils/format";
  import {
    AI_PROVIDER_PRESETS,
    getPresetById,
    getDefaultAIConfig,
    isAppleIntelligencePreset,
  } from "$lib/utils/ai-presets";
  import { aiService } from "$lib/services/ai-service.svelte";
  import {
    Eye,
    EyeOff,
    Loader2,
    Sparkles,
    X,
    AlertCircle,
    ExternalLink,
    FileText,
    RefreshCw,
    Trash2,
    TriangleAlert,
  } from "lucide-svelte";
  import TagBadge from "./TagBadge.svelte";
  import SettingsButton from "./SettingsButton.svelte";
  import UpdateDetails from "./UpdateDetails.svelte";
  import ViewHeader from "./ViewHeader.svelte";
  import type { UpdateInfo } from "$lib/stores/updater.svelte";
  import { tooltip } from "$lib/actions/tooltip";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import {
    waitlistUrl,
    websiteOriginFromEndpoint,
  } from "$lib/utils/cloud-urls";

  import { getRelativeTime } from "$lib/utils/date";
  import { createSyncDisplay } from "$lib/utils/sync-display.svelte";
  import { errorText } from "$lib/errors";

  import { log } from "$lib/utils/log";
  let {
    settings = $bindable(),
    syncStatus,
    syncStatusMessage,
    syncStatusDetail = null,
    onBack,
    onOpenContexts,
    onCheckForUpdates,
    onTriggerSync,
    onAuthChanged,
    deviceKeyStatus = "notNeeded",
    onEnterPassphrase,
    isCheckingForUpdates = false,
    updateInfo,
    updateVersion,
    updateCheckResult = "none",
    updateSittingOut = false,
    isInstallingUpdate = false,
    onShowUpdateAgain,
    onAutoUpdateChecksChanged,
    onInstallUpdate,
    onSkipUpdate,
    onRemindUpdateLater,
  }: {
    settings: Settings;
    syncStatus: SyncStatus;
    syncStatusMessage?: string;
    syncStatusDetail?: SyncStatusDetail | null;
    onBack: () => void;
    onOpenContexts: () => void;
    onCheckForUpdates: () => void;
    onTriggerSync?: () => void;
    /** Fired after login/logout so the sync service can start or stop immediately. */
    onAuthChanged?: () => void | Promise<void>;
    /**
     * Device passphrase. Stays "notNeeded" - and what the settings say about it hidden - on
     * every machine with a working OS credential store, which is all of Windows, macOS and any
     * desktop Linux with a keyring service.
     */
    deviceKeyStatus?: LocalKeyStatus;
    /** Ask for the passphrase again, after the user went on without it. */
    onEnterPassphrase?: () => void;
    isCheckingForUpdates?: boolean;
    /** A verified update from a check this session - has notes and is installable */
    updateInfo?: UpdateInfo | null;
    /** The newer version to name, whether verified this session or remembered from a previous one */
    updateVersion?: string | null;
    updateCheckResult?: "none" | "up-to-date" | "available" | "error";
    /** An update exists but is hidden by "skip this version" or "remind me later" */
    updateSittingOut?: boolean;
    isInstallingUpdate?: boolean;
    onShowUpdateAgain?: () => void;
    onAutoUpdateChecksChanged?: (enabled: boolean) => void;
    onInstallUpdate?: () => void;
    onSkipUpdate?: () => void;
    onRemindUpdateLater?: () => void;
  } = $props();

  const adapter = new DesktopStorageAdapter();

  /** Trailing delay for `saveSoon`. Long enough to collapse a typing burst. */
  const SAVE_DEBOUNCE_MS = 400;
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  /** What is set works until the next start only. */
  let saveError = $state("");

  // Why the show/hide shortcut is not active. Only what the OS reports is shown: on macOS a
  // combination another app holds registers without complaint, so there is nothing to say.
  let globalShortcutError = $state<string | null>(null);

  async function refreshGlobalShortcutError() {
    try {
      const error = await adapter.getGlobalShortcutError();
      globalShortcutError = error ? errorText(error) : null;
    } catch (e) {
      log.warn("Could not read the global shortcut status", e);
    }
  }

  async function save() {
    // A pending debounced save is now redundant - this call carries the same state.
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
    try {
      const saved = await adapter.saveSettings(settings);
      if (settings.aiConfig) settings.aiConfig.hasApiKey = saved.hasApiKey;
      saveError = "";
    } catch (e) {
      log.error("Failed to save settings", e);
      saveError = errorText(e);
    }
  }

  /** An empty field leaves the saved key alone, so removing it takes a step of its own. */
  async function removeApiKey() {
    if (!settings.aiConfig) return;
    // A key typed a moment ago is still waiting to be saved.
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
    try {
      await adapter.removeApiKey();
      settings.aiConfig.apiKey = "";
      settings.aiConfig.hasApiKey = false;
      connectionTestResult = null;
      saveError = "";
    } catch (e) {
      log.error("Failed to remove the API key", e);
      saveError = errorText(e);
    }
  }

  /**
   * Save after the user stops typing.
   *
   * Text inputs fire on every keystroke, and each `save_settings` writes the whole
   * settings file and can reach the OS credential store. Ten characters used to mean
   * ten concurrent commands, each blocking a Tokio worker, until nothing in the app
   * could answer an `invoke` any more. Discrete controls - toggles, selects, shortcut
   * pickers - still call `save()` directly, because they fire once per interaction.
   */
  function saveSoon() {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = null;
      void save();
    }, SAVE_DEBOUNCE_MS);
  }

  /**
   * Paste-as-attachment threshold, in bytes.
   *
   * A byte count is stored, but a bare five-digit number is hard to read, so the
   * field shows a formatted size ("4.9 KB") at rest and swaps to the exact byte
   * figure the moment it is focused for editing. That means a text input - a
   * number input cannot render "4.9 KB" - so the range is enforced here rather
   * than by min/max attributes.
   */
  const PASTE_THRESHOLD_DEFAULT = 500;
  /** Keep in step with MAX_PASTE_AS_ATTACHMENT_THRESHOLD in src-tauri/src/settings.rs. */
  const PASTE_THRESHOLD_MAX = 100000;

  let pasteThresholdFocused = $state(false);
  /** Raw text held while the field is focused, so a half-typed value is not reformatted. */
  let pasteThresholdDraft = $state("");

  let pasteThresholdBytes = $derived(
    settings.pasteAsAttachmentThreshold ?? PASTE_THRESHOLD_DEFAULT,
  );
  let pasteThresholdDisplay = $derived(
    pasteThresholdFocused
      ? pasteThresholdDraft
      : formatBytes(pasteThresholdBytes, $locale || "en"),
  );

  function onPasteThresholdFocus(e: FocusEvent & { currentTarget: HTMLInputElement }) {
    pasteThresholdDraft = String(pasteThresholdBytes);
    pasteThresholdFocused = true;
    // Select on the next tick - the value only becomes the raw number once the
    // derived display has re-rendered.
    const input = e.currentTarget;
    queueMicrotask(() => input.select());
  }

  function onPasteThresholdInput(e: Event & { currentTarget: HTMLInputElement }) {
    const text = e.currentTarget.value;
    pasteThresholdDraft = text;
    const val = parseInt(text, 10);
    // An empty or half-typed field leaves the stored value alone; blur restores it.
    if (isNaN(val) || val < 0) return;
    settings.pasteAsAttachmentThreshold = Math.min(val, PASTE_THRESHOLD_MAX);
    saveSoon();
  }

  function onPasteThresholdBlur() {
    pasteThresholdFocused = false;
    pasteThresholdDraft = "";
  }

  // Leaving the panel mid-burst must not discard the last keystroke.
  onDestroy(() => {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
      void adapter.saveSettings(settings).catch((e) => {
        log.error("Failed to save settings", e);
      });
    }
  });

  /**
   * Parses text and splits by #tag patterns.
   * Returns array of { type: 'text' | 'tag', value: string }
   */
  function parseTextWithTags(
    text: string,
  ): Array<{ type: "text" | "tag"; value: string }> {
    const parts: Array<{ type: "text" | "tag"; value: string }> = [];
    const regex = /#[\w-]+/g;
    let lastIndex = 0;
    let match;

    while ((match = regex.exec(text)) !== null) {
      // Add text before the match
      if (match.index > lastIndex) {
        parts.push({ type: "text", value: text.slice(lastIndex, match.index) });
      }
      // Add the tag
      parts.push({ type: "tag", value: match[0] });
      lastIndex = regex.lastIndex;
    }

    // Add remaining text
    if (lastIndex < text.length) {
      parts.push({ type: "text", value: text.slice(lastIndex) });
    }

    return parts;
  }

  let isWin10 = $state(false);

  // macOS Screen Recording permission state
  const isMac = navigator.platform.includes("Mac");
  let hasScreenRecordingPermission = $state(true);

  /**
   * Whether this install is actually on cloud sync - the same condition the header
   * uses for its sync indicator. False for everyone outside the closed beta, and
   * also for a beta member who has not linked this device yet, which is why the
   * notice below sits alongside the enable button rather than replacing it.
   */
  let inCloudBeta = $derived(
    !!settings.cloudConfig?.enabled && !!settings.cloudConfig?.userId,
  );

  /**
   * Displayed sync state. Short syncs never surface, so the rows below hold still
   * instead of reflowing every few seconds. The raw syncStatus still drives the
   * manual sync button, which has to know the truth.
   */
  const syncDisplay = createSyncDisplay(() => syncStatus);

  /** Opens the cloud sync waitlist on the website. */
  function openWaitlist() {
    openUrl(waitlistUrl(settings.cloudConfig?.endpoint)).catch((err) => {
      log.error("Failed to open the waitlist:", err);
    });
  }

  /** Cloud storage usage, fetched when the panel opens. Null until it arrives. */
  let cloudUsage = $state<CloudUsage | null>(null);

  /** Matches `MAX_CLEAR_COMPLETED_DAYS` in `settings.rs`. */
  const CLEAR_COMPLETED_DAYS_MAX = 365;

  let deviceKeyRemembered = $state(false);

  async function refreshDeviceKey() {
    deviceKeyRemembered = await adapter.localKeyIsRemembered();
  }

  async function stopRemembering() {
    await adapter.setLocalKeyRemembered(false);
    await refreshDeviceKey();
  }

  /** Clamped so an account past its allowance shows a full bar, not an overflowing one. */
  let usagePercent = $derived(
    cloudUsage && cloudUsage.quotaBytes > 0
      ? Math.min(100, (cloudUsage.attachmentBytes / cloudUsage.quotaBytes) * 100)
      : 0,
  );

  /**
   * Fetch cloud storage usage for the signed-in account.
   *
   * Called on mount and again after a login: it used to run only on mount, so signing
   * in from an open panel left the usage block missing until the panel was reopened.
   */
  async function loadCloudUsage() {
    // Only subscribers have cloud storage to report; everyone else is local-only and
    // bounded by their own disk, so there is nothing to show.
    const config = settings.cloudConfig;
    if (!config?.enabled || !config.userId || config.subscriptionTier === "free") {
      cloudUsage = null;
      return;
    }
    try {
      cloudUsage = await adapter.fetchCloudUsage();
    } catch (e) {
      // Usage is informational; failing to fetch it must not disturb the panel.
      log.warn("[Settings] Could not fetch cloud usage:", e);
    }
  }

  onMount(loadCloudUsage);
  onMount(refreshDeviceKey);
  onMount(refreshGlobalShortcutError);

  onMount(async () => {
    isWin10 = await adapter.isWindows10();

    // Check macOS Screen Recording permission on mount
    if (isMac) {
      try {
        hasScreenRecordingPermission =
          await adapter.checkScreenRecordingPermission();
      } catch (e) {
        log.error("Failed to check screen recording permission:", e);
      }
    }

    // Load current autostart status
    try {
      const autostartEnabled = await adapter.getAutostartEnabled();
      if (settings.autostart !== autostartEnabled) {
        settings.autostart = autostartEnabled;
        save();
      }
    } catch (e) {
      log.error("Failed to get autostart status:", e);
    }
  });

  /**
   * Opens macOS System Settings to grant Screen Recording permission.
   */
  async function handleGrantScreenRecordingPermission() {
    try {
      await adapter.openMacosScreenRecordingSettings();
    } catch (e) {
      log.error("Failed to open screen recording settings:", e);
    }
  }

  // AI Enhancement state
  let showApiKey = $state(false);
  let testingConnection = $state(false);
  let connectionTestResult = $state<{
    success: boolean;
    message: string;
  } | null>(null);

  // Apple Intelligence availability state
  let appleIntelligenceAvailable = $state(false);

  // Initialize aiConfig if not present
  $effect(() => {
    if (!settings.aiConfig) {
      settings.aiConfig = getDefaultAIConfig();
    }
  });

  onMount(async () => {
    // Check if Apple Intelligence is available on this machine
    try {
      appleIntelligenceAvailable =
        await adapter.checkAppleIntelligenceAvailable();

      // If the user previously selected Apple Intelligence and it's no longer available
      if (
        settings.aiConfig &&
        isAppleIntelligencePreset(settings.aiConfig.presetId) &&
        !appleIntelligenceAvailable
      ) {
        settings.aiConfig.presetId = "openai"; // fallback
        const preset = getPresetById("openai");
        if (preset) {
          settings.aiConfig.endpoint = preset.endpoint;
          settings.aiConfig.model = preset.defaultModel;
        }
        save();
      }
    } catch (e) {
      log.error("Failed to check Apple Intelligence availability:", e);
    }
  });

  /**
   * Handle provider preset selection.
   * Auto-fills endpoint and model from the selected preset.
   */
  function handlePresetChange(presetId: string) {
    const preset = getPresetById(presetId);
    if (preset && settings.aiConfig) {
      // A key belongs to the provider it was entered for.
      if (settings.aiConfig.endpoint !== preset.endpoint) {
        settings.aiConfig.apiKey = "";
        settings.aiConfig.hasApiKey = false;
      }
      settings.aiConfig.presetId = presetId;
      settings.aiConfig.endpoint = preset.endpoint;
      settings.aiConfig.model = preset.defaultModel;
      connectionTestResult = null;
      save();
    }
  }

  /**
   * Test the AI connection with current configuration.
   */
  async function handleTestConnection() {
    if (!settings.aiConfig) return;
    testingConnection = true;
    connectionTestResult = null;
    try {
      await aiService.testConnection(settings.aiConfig);
      connectionTestResult = {
        success: true,
        message: $_("settings.aiEnhancement.testSuccess"),
      };
    } catch (e) {
      const errorMsg = errorText(e);

      connectionTestResult = {
        success: false,
        message: $_("settings.aiEnhancement.testFailed", {
          values: { error: errorMsg },
        }),
      };
    } finally {
      testingConnection = false;
    }
  }

  /** Controls visibility of the cloud authorization modal */
  let showAuthModal = $state(false);

  /**
   * Fetches fresh subscription status from the cloud after a successful login.
   */
  async function refreshSubscription() {
    try {
      settings.cloudConfig = await adapter.fetchCloudAccount();
      save();
    } catch (e) {
      log.error("Failed to fetch subscription", e);
    }
  }

  // Signing out asks whether to keep this device's project folder links. They are local
  // and never synced, so keeping them is the default; the question is only asked when
  // there is something to keep.
  let logoutDialogOpen = $state(false);
  let keepFolderLinks = $state(true);

  async function requestCloudLogout() {
    if (!(await hasLinksToKeepOnSignOut())) {
      await handleCloudLogout();
      return;
    }
    keepFolderLinks = true;
    logoutDialogOpen = true;
  }

  async function confirmCloudLogout() {
    logoutDialogOpen = false;
    try {
      await applySignOutFolderChoice(keepFolderLinks);
    } catch (e) {
      log.error("Failed to clear project folder links:", e);
    }
    await handleCloudLogout();
  }

  // The recovery code is on screen once. Leaving takes it away, so that is asked about first.
  let unconfirmedCode = $state(false);
  let leaveDialogOpen = $state(false);
  let leaveTo: (() => void) | null = null;

  function leave(go: () => void) {
    if (!unconfirmedCode) {
      go();
      return;
    }
    leaveTo = go;
    leaveDialogOpen = true;
  }

  /** Clears all cloud auth data, erases the stored token, and disables sync. */
  async function handleCloudLogout() {
    // Must go through the backend command: save_settings deliberately restores a
    // missing access_token (the webview never sees it), so clearing the fields here
    // and saving would have left the JWT alive in the OS keychain indefinitely.
    await adapter.cloudLogout();

    if (settings.cloudConfig) {
      settings.cloudConfig.userId = undefined;
      settings.cloudConfig.email = undefined;
      settings.cloudConfig.subscriptionTier = undefined;
      settings.cloudConfig.subscriptionStatus = undefined;
      settings.cloudConfig.subscriptionPeriodEnd = undefined;
      settings.cloudConfig.enterpriseOwnerId = undefined;
      settings.cloudConfig.lastSyncAt = undefined;
      settings.cloudConfig.enabled = false;
    }

    // Stop the sync loop and close the socket right away.
    await onAuthChanged?.();
  }

  /** Opens the Stashpad account portal in the system browser. */
  function openAccountPortal() {
    const endpoint = settings.cloudConfig?.endpoint;
    if (!endpoint) return;

    const origin = websiteOriginFromEndpoint(endpoint);
    // Fallback: use the legacy /account/home redirect on the API
    const accountUrl = origin
      ? `${origin}/account`
      : `${endpoint}/account/home`;

    openUrl(accountUrl).catch((err) => {
      log.error("Failed to open account portal:", err);
    });
  }

  /**
   * Called by CloudAuthModal when authorization succeeds.
   * Saves settings and refreshes subscription status.
   */
  async function handleAuthSuccess() {
    showAuthModal = false;
    save();
    await refreshSubscription();
    // Start syncing now instead of waiting for the next app start. This also clears
    // the 'auth-error' the panel is still showing, by running a sync that succeeds.
    await onAuthChanged?.();
    // The account this panel is describing has changed, so its usage figures have too.
    await loadCloudUsage();
  }
</script>

<div class="h-full flex flex-col bg-background">
  <ViewHeader
    title={$_("settings.title")}
    backLabel={$_("settings.backToStash")}
    onBack={() =>
      leave(() => {
        // Only trigger cleanup for "after-n-days" strategy (not "on-close" which should only run on restart)
        if (settings.clearCompletedStrategy === "after-n-days") {
          adapter.triggerAutoCleanup();
        }
        onBack();
      })}
  />

  {#if saveError}
    <p role="alert" class="px-4 py-2 text-sm text-destructive bg-destructive/10">
      {saveError}
    </p>
  {/if}
  <div class="flex-1 overflow-y-auto p-4 scrollbar-hide">
    <div class="space-y-6 max-w-2xl mx-auto">
      <!-- Navigation to Contexts -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.contextManagement.title")}
        </h2>

        <!-- Auto Context Detection -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.autoContextDetection.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.general.autoContextDetection.description")}
            </div>
          </div>
          <label class="relative inline-flex items-center cursor-pointer">
            <input
              type="checkbox"
              class="sr-only peer"
              bind:checked={settings.autoContextDetection}
              onchange={save}
            />
            <div
              class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
            ></div>
          </label>
        </div>

        {#if settings.autoContextDetection}
          <div
            class="flex items-center justify-between gap-3 p-3 rounded-lg border border-border bg-card ml-4"
            transition:fade={{ duration: 150 }}
          >
            <div class="space-y-0.5">
              <div class="text-sm font-medium">
                {$_("settings.general.keepContextDetection.label")}
              </div>
              <div class="text-xs text-muted-foreground">
                {$_("settings.general.keepContextDetection.description")}
              </div>
            </div>
            <label class="relative inline-flex items-center cursor-pointer shrink-0">
              <input
                type="checkbox"
                class="sr-only peer"
                aria-label={$_("settings.general.keepContextDetection.label")}
                checked={settings.keepContextDetection ?? true}
                onchange={(e) => {
                  settings.keepContextDetection = e.currentTarget.checked;
                  void save();
                }}
              />
              <div
                class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
              ></div>
            </label>
          </div>
        {/if}

        {#if isMac && settings.autoContextDetection && !hasScreenRecordingPermission}
          <!-- macOS Screen Recording Permission Warning -->
          <div
            class="flex items-start gap-3 p-3 rounded-lg border border-amber-500/30 bg-amber-500/10 ml-4"
            transition:fade={{ duration: 150 }}
          >
            <span class="text-amber-500 text-lg shrink-0 mt-0.5">⚠️</span>
            <div class="flex-1 space-y-1.5">
              <div class="text-xs font-medium text-amber-500">
                {$_(
                  "settings.general.autoContextDetection.macPermissionWarning",
                )}
              </div>
              <div class="text-[10px] text-muted-foreground/80 italic">
                {$_("settings.general.autoContextDetection.restartNote")}
              </div>
              <button
                class="inline-flex items-center gap-1.5 px-3 py-1 rounded-md text-xs font-medium bg-amber-500/20 text-amber-500 hover:bg-amber-500/30 transition-colors"
                onclick={handleGrantScreenRecordingPermission}
              >
                {$_("settings.general.autoContextDetection.grantPermission")}
                <span class="text-[10px]">→</span>
              </button>
            </div>
          </div>
        {/if}

        <button
          class="w-full flex items-center justify-between p-3 rounded-lg border border-border bg-card hover:bg-muted/50 transition-colors group"
          onclick={() => leave(onOpenContexts)}
        >
          <div class="flex flex-col items-start gap-1">
            <span class="text-sm font-medium"
              >{$_("settings.contextManagement.manageContexts")}</span
            >
            <span class="text-xs text-muted-foreground"
              >{$_("settings.contextManagement.description")}</span
            >
          </div>
          <span class="text-muted-foreground group-hover:text-foreground"
            >→</span
          >
        </button>
      </section>

      <!-- Cloud Sync Section -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.cloudSync.title")}
        </h2>

        {#if settings.cloudConfig}
          <!-- Combined Status & Sync indicator row -->
          <div
            class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
            transition:fade={{ duration: 150 }}
          >
            <div class="space-y-1.5 flex-1 mr-4">
              <div class="text-sm font-medium">
                {$_("settings.cloudSync.auth.status")}
              </div>

              <!-- Authentication & Sync state -->
              <div class="text-xs text-muted-foreground flex flex-col gap-1">
                {#if settings.cloudConfig.enabled && settings.cloudConfig.userId && syncDisplay.current !== "auth-error"}
                  <!-- Authenticated. Identity only: sync activity lives on the line
                       below, so a state change can never resize this row and shove
                       the rest of the panel around. -->
                  <div class="flex items-center gap-1.5 pt-0.5">
                    <span
                      class="w-1.5 h-1.5 rounded-full bg-green-500 shrink-0"
                      aria-hidden="true"
                    ></span>
                    <span class="text-green-500 font-medium"
                      >{$_("settings.cloudSync.auth.authenticated")}</span
                    >
                    {#if settings.cloudConfig.email}
                      <span class="text-muted-foreground truncate"
                        >— {settings.cloudConfig.email}</span
                      >
                    {/if}
                  </div>

                  <!-- Sync activity and last-sync time share one fixed-height line.
                       "Synced successfully" is not shown separately: the timestamp
                       flipping to "just now" says the same thing without a reflow. -->
                  <div
                    class="flex items-center gap-1 h-4 text-[10px] text-muted-foreground/80 pl-3"
                  >
                    {#if syncDisplay.current === "syncing"}
                      <Loader2
                        size={10}
                        class="animate-spin text-blue-500 shrink-0"
                      />
                      <span class="text-blue-500"
                        >{$_("settings.cloudSync.auth.syncing")}</span
                      >
                    {:else if settings.cloudConfig.lastSyncAt}
                      {$_("settings.cloudSync.auth.lastSync", {
                        values: {
                          time: getRelativeTime(
                            settings.cloudConfig.lastSyncAt,
                            $_,
                          ),
                        },
                      })}
                    {:else}
                      {$_("settings.cloudSync.auth.neverSynced")}
                    {/if}
                  </div>

                  {#if syncDisplay.current === "error"}
                    <!-- A real failure is worth the extra space it takes. -->
                    <div class="flex items-start gap-1.5 pl-3 text-red-500">
                      <AlertCircle size={12} class="shrink-0 mt-0.5" />
                      <span>
                        {$_("settings.cloudSync.auth.syncError")}
                        {#if syncStatusDetail}
                          <!-- Which file is stuck and when it will be tried again,
                               rather than the status body the server sent back. -->
                          <span
                            class="opacity-80 block text-[10px] whitespace-normal"
                            >({$_(syncStatusDetail.key, {
                              values: syncStatusDetail.values,
                            })})</span
                          >
                        {:else if syncStatusMessage}
                          <span
                            class="opacity-80 block text-[10px] whitespace-normal"
                            >({syncStatusMessage})</span
                          >
                        {/if}
                      </span>
                    </div>
                  {:else if syncDisplay.current === "success" && syncStatusDetail}
                    <!-- It went through, and something in the cloud is still not here. -->
                    <div class="pl-3 text-amber-600 dark:text-amber-500">
                      {$_(syncStatusDetail.key, {
                        values: syncStatusDetail.values,
                      })}
                    </div>
                  {/if}

                  <!-- Storage usage. Only meaningful with a subscription: without one
                       nothing is stored in the cloud at all. -->
                  {#if cloudUsage}
                    <div class="pl-3 pt-1.5 space-y-1">
                      <div class="flex items-center justify-between text-[10px]">
                        <span class="text-muted-foreground">
                          {$_("settings.cloudSync.usage.attachments", {
                            values: { count: cloudUsage.attachments },
                          })}
                        </span>
                        <span
                          class={cloudUsage.overQuota
                            ? "text-red-500 font-medium"
                            : "text-muted-foreground"}
                        >
                          {formatBytes(cloudUsage.attachmentBytes, $locale || "en")}
                          / {formatBytes(cloudUsage.quotaBytes, $locale || "en")}
                        </span>
                      </div>

                      <div class="h-1 w-full rounded-full bg-muted overflow-hidden">
                        <div
                          class="h-full rounded-full transition-all {cloudUsage.overQuota
                            ? 'bg-red-500'
                            : 'bg-primary'}"
                          style="width: {usagePercent}%"
                        ></div>
                      </div>

                      <div class="text-[10px] text-muted-foreground">
                        {$_("settings.cloudSync.usage.records", {
                          values: {
                            stashes: cloudUsage.stashes,
                            contexts: cloudUsage.contexts,
                          },
                        })}
                      </div>

                      {#if cloudUsage.overQuota}
                        <div class="text-[10px] text-red-500">
                          {$_("settings.cloudSync.usage.overQuota")}
                        </div>
                      {/if}
                    </div>
                  {/if}

                {:else if settings.cloudConfig.enabled && settings.cloudConfig.userId && syncDisplay.current === "auth-error"}
                  <!-- Auth Error -->
                  <div class="flex items-center gap-1.5 pt-0.5">
                    <AlertCircle size={12} class="text-red-500 shrink-0" />
                    <span class="text-red-500 font-medium">
                      {$_("settings.cloudSync.auth.sessionExpired")}
                    </span>
                  </div>
                {:else}
                  <!-- Not authenticated -->
                  <div class="flex items-center gap-1.5 pt-0.5">
                    <span
                      class="w-1.5 h-1.5 rounded-full bg-muted-foreground/50 shrink-0"
                      aria-hidden="true"
                    ></span>
                    <span class="text-muted-foreground">
                      {$_("settings.cloudSync.auth.notAuthenticated")}
                    </span>
                  </div>
                {/if}
              </div>
            </div>

            <!-- Action Button -->
            <div class="shrink-0 flex items-center gap-2 justify-end">
              {#if settings.cloudConfig.enabled && settings.cloudConfig.userId && syncDisplay.current !== "auth-error"}
                <SettingsButton
                  variant="outline"
                  iconOnly
                  title={$_("settings.cloudSync.auth.syncNow")}
                  onclick={() => onTriggerSync?.()}
                  disabled={syncStatus === "syncing"}
                >
                  {#snippet icon()}
                    <RefreshCw
                      size={16}
                      class={syncStatus === "syncing" ? "animate-spin" : ""}
                    />
                  {/snippet}
                </SettingsButton>
                <SettingsButton
                  variant="destructive"
                  onclick={requestCloudLogout}
                >
                  {$_("settings.cloudSync.auth.logout")}
                </SettingsButton>
              {:else if settings.cloudConfig.enabled && settings.cloudConfig.userId && syncDisplay.current === "auth-error"}
                <SettingsButton
                  variant="outside"
                  onclick={() => {
                    showAuthModal = true;
                  }}
                >
                  {$_("settings.cloudSync.auth.loginAgain")}
                </SettingsButton>
              {:else}
                <SettingsButton
                  variant="outside"
                  onclick={() => {
                    showAuthModal = true;
                  }}
                >
                  {$_("settings.cloudSync.auth.enableButton")}
                </SettingsButton>
              {/if}
            </div>
          </div>

          {#if !inCloudBeta}
            <!-- Closed-beta notice: cloud sync cannot be self-enabled yet -->
            <div
              class="flex items-start gap-3 p-3 rounded-lg border border-amber-500/30 bg-amber-500/10"
              transition:fade={{ duration: 150 }}
            >
              <span class="text-amber-500 text-lg shrink-0 mt-0.5">🧪</span>
              <div class="flex-1 space-y-1.5">
                <div class="text-xs font-medium text-amber-500">
                  {$_("settings.cloudSync.beta.title")}
                </div>
                <div class="text-[10px] text-muted-foreground/80 italic">
                  {$_("settings.cloudSync.beta.description")}
                </div>
                <button
                  class="inline-flex items-center gap-1.5 px-3 py-1 rounded-md text-xs font-medium bg-amber-500/20 text-amber-500 hover:bg-amber-500/30 transition-colors"
                  onclick={openWaitlist}
                >
                  {$_("settings.cloudSync.beta.waitlist")}
                  <ExternalLink size={12} />
                </button>
              </div>
            </div>
          {/if}

          <!-- Subscription Status -->
          {#if settings.cloudConfig.enabled && settings.cloudConfig.userId}
            <div
              class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
              transition:fade={{ duration: 150 }}
            >
              <div class="space-y-0.5 flex-1 mr-4">
                <div class="text-sm font-medium">
                  {$_("settings.cloudSync.subscription.label")}
                </div>
                <div class="text-xs text-muted-foreground">
                  {#if settings.cloudConfig.subscriptionTier === "pro"}
                    <span class="text-blue-500 font-medium">Pro</span>
                    {#if settings.cloudConfig.subscriptionStatus === "active"}
                      — {$_("settings.cloudSync.subscription.active")}
                    {:else if settings.cloudConfig.subscriptionStatus}
                      — {$_(
                        `settings.cloudSync.subscription.${settings.cloudConfig.subscriptionStatus}`,
                        { default: settings.cloudConfig.subscriptionStatus },
                      )}
                    {/if}
                  {:else if settings.cloudConfig.subscriptionTier === "enterprise"}
                    <span class="text-purple-500 font-medium">Enterprise</span>
                    — {$_("settings.cloudSync.subscription.active")}
                  {:else}
                    <span class="text-muted-foreground">{$_("settings.cloudSync.subscription.free")}</span>
                    — {$_("settings.cloudSync.subscription.freeNote")}
                  {/if}
                </div>
              </div>
              <SettingsButton variant="outline" onclick={openAccountPortal}>
                {#snippet icon()}
                  <ExternalLink size={14} />
                {/snippet}
                {settings.cloudConfig.subscriptionTier === "free" ||
                !settings.cloudConfig.subscriptionTier
                  ? $_("settings.cloudSync.subscription.upgrade")
                  : $_("settings.cloudSync.subscription.manage")}
              </SettingsButton>
            </div>
          {/if}

          <!-- Content encryption. Only meaningful for a linked account, so it sits inside
               the authenticated branch rather than being shown to someone who cannot use
               it yet.

               Gated on the same pair as the subscription block above, and deliberately not
               on `accessToken`: that field is typed `never` in `types.ts` because the JWT
               is never handed to the webview, so testing it is always false and this panel
               rendered for nobody at all. -->
          {#if settings.cloudConfig.enabled && settings.cloudConfig.userId}
            <div class="p-3 rounded-lg border border-border bg-card">
              <EncryptionPanel bind:unconfirmedCode />
            </div>
          {/if}
        {/if}
      </section>

      <!-- General Section -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.general.title")}
        </h2>

        <!-- Device passphrase, only where there is no OS credential store -->
        {#if deviceKeyStatus === "locked"}
          <div
            class="flex items-start justify-between gap-3 p-3 rounded-lg border border-border bg-card"
          >
            <div class="text-xs text-muted-foreground">
              {$_("deviceKey.lockedNotice")}
            </div>
            <button
              type="button"
              class="shrink-0 text-xs text-primary hover:underline"
              onclick={() => onEnterPassphrase?.()}
            >
              {$_("deviceKey.unlockAction")}
            </button>
          </div>
        {/if}
        {#if deviceKeyStatus !== "notNeeded" && deviceKeyRemembered}
          <div
            class="flex items-start justify-between gap-3 p-3 rounded-lg border border-border bg-card"
          >
            <div class="text-xs text-muted-foreground">
              {$_("deviceKey.rememberedNotice")}
            </div>
            <button
              type="button"
              class="shrink-0 text-xs text-primary hover:underline"
              onclick={stopRemembering}
            >
              {$_("deviceKey.forgetRemembered")}
            </button>
          </div>
        {/if}

        <!-- Language Selector -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.language.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.general.language.description")}
            </div>
          </div>
          <select
            class="bg-muted border border-border rounded-md px-3 py-1.5 text-sm font-medium cursor-pointer outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors"
            value={settings.locale ?? "auto"}
            onchange={(e) => {
              const newLocale = e.currentTarget.value as
                | "auto"
                | SupportedLocale;
              settings.locale = newLocale;
              setLocale(newLocale);
              save();
            }}
          >
            <option value="auto">
              {$_("settings.general.language.automatic")}
            </option>
            {#each SUPPORTED_LOCALES as localeCode}
              <option value={localeCode}>
                {LOCALE_DISPLAY_NAMES[localeCode]}
              </option>
            {/each}
          </select>
        </div>

        <!-- New Stash Position Selector -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.newStashPosition.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.general.newStashPosition.description")}
            </div>
            <div class="text-[10px] text-muted-foreground/80 mt-1 italic">
              {$_("settings.general.newStashPosition.shiftModifier")}
            </div>
          </div>
          <div class="flex bg-muted p-1 rounded-lg border border-border">
            {#each ["top", "bottom"] as pos}
              <label
                class="flex items-center gap-2 px-4 py-1.5 rounded-md text-xs font-semibold cursor-pointer transition-all focus-within:ring-2 focus-within:ring-primary focus-within:ring-offset-2 focus-within:ring-offset-background {settings.newStashPosition ===
                pos
                  ? 'bg-primary text-primary-foreground shadow-sm ring-1 ring-primary/20'
                  : 'text-muted-foreground hover:text-foreground hover:bg-accent'}"
              >
                <input
                  type="radio"
                  name="newStashPosition"
                  value={pos}
                  class="sr-only"
                  checked={settings.newStashPosition === pos}
                  onchange={(e) => {
                    settings.newStashPosition = e.currentTarget.value as
                      | "top"
                      | "bottom";
                    save();
                  }}
                />
                {$_(`settings.general.newStashPosition.${pos}`)}
              </label>
            {/each}
          </div>
        </div>

        <!-- Strip Tags on Copy -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.stripTagsOnCopy.label")}
            </div>
            <div
              class="text-xs text-muted-foreground inline-flex items-center gap-0.5 flex-wrap"
            >
              {#each parseTextWithTags($_("settings.general.stripTagsOnCopy.description")) as part}
                {#if part.type === "tag"}
                  <TagBadge tag={part.value} size="xs" />
                {:else}
                  {part.value}
                {/if}
              {/each}
            </div>
            <div class="text-[10px] text-muted-foreground/80 mt-1 italic">
              {$_("settings.general.stripTagsOnCopy.shiftModifier")}
            </div>
          </div>
          <label class="relative inline-flex items-center cursor-pointer">
            <input
              type="checkbox"
              class="sr-only peer"
              bind:checked={settings.stripTagsOnCopy}
              onchange={save}
            />
            <div
              class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
            ></div>
          </label>
        </div>

        <!-- Paste as Attachment Threshold -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.pasteAsAttachment.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.general.pasteAsAttachment.description")}
            </div>
            <div class="text-[10px] text-muted-foreground/80 mt-1 italic">
              {$_("settings.general.pasteAsAttachment.zeroNote")}
            </div>
            <div class="text-[10px] text-muted-foreground/80 mt-1 italic">
              {$_("settings.general.pasteAsAttachment.shiftModifier")}
            </div>
          </div>
          <div class="flex items-center gap-3">
            <input
              type="text"
              inputmode="numeric"
              class="w-24 rounded-md border border-border bg-background px-3 py-1.5 text-sm tabular-nums outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors"
              value={pasteThresholdDisplay}
              onfocus={onPasteThresholdFocus}
              oninput={onPasteThresholdInput}
              onblur={onPasteThresholdBlur}
            />
            <!--
              The formatted value carries its own unit, so this only labels the raw byte
              figure shown while editing. It stays mounted and merely fades, or the row
              would reflow every time the field is focused.
            -->
            <span
              class="text-xs text-muted-foreground transition-opacity"
              class:opacity-0={!pasteThresholdFocused}
              aria-hidden={!pasteThresholdFocused}
              >{$_("settings.general.pasteAsAttachment.unit")}</span
            >
          </div>
        </div>

        <!-- Resize Images Option -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.resizeImages.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.general.resizeImages.description")}
            </div>
            {#if (settings.resizeImages ?? true) === false}
              <div class="text-[10px] text-amber-500 mt-1 font-medium">
                {$_("settings.general.resizeImages.warning")}
              </div>
            {/if}
          </div>
          <label class="relative inline-flex items-center cursor-pointer">
            <input
              type="checkbox"
              class="sr-only peer"
              checked={settings.resizeImages ?? true}
              onchange={() => {
                settings.resizeImages = !(settings.resizeImages ?? true);
                save();
              }}
            />
            <div
              class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
            ></div>
          </label>
        </div>

        <!-- Auto Clear Completed -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.clearCompleted.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.clearCompleted.description")}
            </div>
            {#if (settings.clearCompletedStrategy ?? "never") !== "never"}
              <div
                class="text-[11px] text-muted-foreground/80"
                transition:fade={{ duration: 150 }}
              >
                {$_("settings.clearCompleted.referencedHint")}
              </div>
            {/if}
          </div>
          <div class="flex bg-muted p-1 rounded-lg border border-border">
            {#each ["never", "on-close", "after-n-days"] as strategy}
              <label
                class="flex items-center gap-2 px-3 py-1.5 rounded-md text-xs font-semibold cursor-pointer transition-all focus-within:ring-2 focus-within:ring-primary focus-within:ring-offset-2 focus-within:ring-offset-background {(settings.clearCompletedStrategy ??
                  'never') === strategy
                  ? 'bg-primary text-primary-foreground shadow-sm ring-1 ring-primary/20'
                  : 'text-muted-foreground hover:text-foreground hover:bg-accent'}"
              >
                <input
                  type="radio"
                  name="clearCompletedStrategy"
                  value={strategy}
                  class="sr-only"
                  checked={(settings.clearCompletedStrategy ?? "never") ===
                    strategy}
                  onchange={(e) => {
                    settings.clearCompletedStrategy = e.currentTarget
                      .value as any;
                    save();
                  }}
                />
                {#if strategy === "on-close"}
                  {$_("settings.clearCompleted.onClose")}
                {:else if strategy === "after-n-days"}
                  {$_("settings.clearCompleted.afterNDays", {
                    values: { days: settings.clearCompletedDays ?? 7 },
                  })}
                {:else}
                  {$_("settings.clearCompleted.never")}
                {/if}
              </label>
            {/each}
          </div>
        </div>

        <!-- Clear Completed Days (Conditional) -->
        {#if settings.clearCompletedStrategy === "after-n-days"}
          <div
            class="flex items-center justify-between p-3 rounded-lg border border-border bg-card ml-8"
            transition:fade={{ duration: 150 }}
          >
            <div class="space-y-0.5">
              <div class="text-sm font-medium">
                {$_("settings.clearCompletedDays.label")}
              </div>
              <div class="text-xs text-muted-foreground">
                {$_("settings.clearCompletedDays.description")}
              </div>
            </div>
            <div class="flex items-center gap-3">
              <input
                type="number"
                min="1"
                max={CLEAR_COMPLETED_DAYS_MAX}
                class="w-20 rounded-md border border-border bg-background px-3 py-1.5 text-sm outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors"
                value={settings.clearCompletedDays ?? 7}
                oninput={(e) => {
                  // An empty field leaves the stored value alone; blur restores it.
                  const val = parseInt(e.currentTarget.value, 10);
                  if (isNaN(val) || val < 1) return;
                  settings.clearCompletedDays = Math.min(val, CLEAR_COMPLETED_DAYS_MAX);
                  saveSoon();
                }}
                onblur={(e) => {
                  e.currentTarget.value = String(settings.clearCompletedDays ?? 7);
                }}
              />
              <span class="text-xs text-muted-foreground"
                >{$_("settings.clearCompletedDays.unit")}</span
              >
            </div>
          </div>
        {/if}

        <!-- Autostart -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.general.autostart.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.general.autostart.description")}
            </div>
          </div>
          <label class="relative inline-flex items-center cursor-pointer">
            <input
              type="checkbox"
              class="sr-only peer"
              bind:checked={settings.autostart}
              onchange={async () => {
                try {
                  await adapter.setAutostart(settings.autostart ?? false);
                  save();
                } catch (e) {
                  log.error("Failed to update autostart:", e);
                  // Revert the toggle if it failed
                  settings.autostart = !settings.autostart;
                }
              }}
            />
            <div
              class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
            ></div>
          </label>
        </div>
      </section>

      <!-- Shortcuts Section -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.shortcuts.title")}
        </h2>

        <div class="space-y-3">
          <!-- Local Switching -->
          <div
            class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
          >
            <div class="space-y-0.5">
              <div class="text-sm font-medium">
                {$_("settings.shortcuts.switchContext.label")}
              </div>
              <div class="text-xs text-muted-foreground">
                {$_("settings.shortcuts.switchContext.description")}
              </div>
            </div>
            <ShortcutInput
              value={settings.shortcuts?.["switch_context"] ||
                "CommandOrControl+P"}
              placeholder={$_("settings.shortcuts.clickToSet")}
              onchange={(shortcut) => {
                if (!settings.shortcuts) settings.shortcuts = {};
                settings.shortcuts["switch_context"] = shortcut;
                save();
              }}
            />
          </div>

          <!-- Global Toggle -->
          <div
            class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
          >
            <div class="space-y-0.5">
              <div class="text-sm font-medium">
                {$_("settings.shortcuts.toggleStashpad.label")}
              </div>
              <div class="text-xs text-muted-foreground">
                {$_("settings.shortcuts.toggleStashpad.description")}
              </div>
            </div>
            <ShortcutInput
              value={settings.shortcuts?.["global_toggle"] || ""}
              placeholder={$_("settings.shortcuts.clickToSet")}
              onchange={async (shortcut) => {
                if (!settings.shortcuts) settings.shortcuts = {};
                settings.shortcuts["global_toggle"] = shortcut;
                await save();
                await refreshGlobalShortcutError();
              }}
            />
          </div>
          {#if globalShortcutError}
            <p
              class="flex items-start gap-1.5 px-3 text-xs text-[var(--amber)]"
              role="status"
            >
              <TriangleAlert size={12} class="mt-0.5 shrink-0" />
              <span>{globalShortcutError}</span>
            </p>
          {/if}
        </div>
      </section>

      <!-- Appearance Section -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.appearance.title")}
        </h2>

        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.appearance.theme.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.appearance.theme.description")}
            </div>
          </div>
          <div class="flex bg-muted p-1 rounded-lg border border-border">
            {#each ["light", "dark", "system"] as theme}
              <label
                class="flex items-center gap-2 px-3 py-1.5 rounded-md text-xs font-semibold cursor-pointer transition-all focus-within:ring-2 focus-within:ring-primary focus-within:ring-offset-2 focus-within:ring-offset-background {(settings.theme ??
                  'system') === theme
                  ? 'bg-primary text-primary-foreground shadow-sm ring-1 ring-primary/20'
                  : 'text-muted-foreground hover:text-foreground hover:bg-accent'}"
              >
                <input
                  type="radio"
                  name="theme"
                  value={theme}
                  class="sr-only"
                  checked={(settings.theme ?? "system") === theme}
                  onchange={(e) => {
                    settings.theme = e.currentTarget.value as
                      | "light"
                      | "dark"
                      | "system";
                    save();
                  }}
                />
                {$_(`settings.appearance.theme.${theme}`)}
              </label>
            {/each}
          </div>
        </div>

        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.appearance.uiScale.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.appearance.uiScale.description")}
            </div>
          </div>
          <div class="flex items-center gap-3">
            <input
              type="range"
              min="1"
              max="5"
              step="1"
              class="w-32 h-2 bg-muted rounded-lg appearance-none cursor-pointer accent-primary"
              value={settings.uiScale ?? 3}
              onchange={(e) => {
                const val = parseInt(e.currentTarget.value);
                settings.uiScale = val;
                save();
              }}
            />
          </div>
        </div>

        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.appearance.visualEffects.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.appearance.visualEffects.description")}
            </div>
            {#if isWin10}
              <div class="text-[10px] text-muted-foreground/80 mt-1 italic">
                {$_("settings.appearance.visualEffects.windows10Note")}
              </div>
            {/if}
          </div>
          <label class="relative inline-flex items-center cursor-pointer">
            <input
              type="checkbox"
              class="sr-only peer"
              checked={settings.visualEffectsEnabled ??
                (isWin10
                  ? false
                  : !window.matchMedia("(prefers-reduced-transparency: reduce)")
                      .matches)}
              onchange={(e) => {
                settings.visualEffectsEnabled = e.currentTarget.checked;
                save();
              }}
            />
            <div
              class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
            ></div>
          </label>
        </div>
      </section>

      <!-- AI Enhancement Section -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.aiEnhancement.title")}
        </h2>

        <!-- Enable Toggle -->
        <div
          class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
        >
          <div class="space-y-0.5">
            <div class="text-sm font-medium">
              {$_("settings.aiEnhancement.enable.label")}
            </div>
            <div class="text-xs text-muted-foreground">
              {$_("settings.aiEnhancement.enable.description")}
            </div>
          </div>
          <label class="relative inline-flex items-center cursor-pointer">
            <input
              type="checkbox"
              class="sr-only peer"
              checked={settings.aiConfig?.enabled ?? false}
              onchange={(e) => {
                if (settings.aiConfig) {
                  settings.aiConfig.enabled = e.currentTarget.checked;
                  save();
                }
              }}
            />
            <div
              class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
            ></div>
          </label>
        </div>

        {#if settings.aiConfig?.enabled}
          <!-- 2. System-Prompt Edit (Standalone Box) -->
          <div
            class="flex items-center justify-between p-3 rounded-lg border border-border bg-card"
            transition:fade={{ duration: 150 }}
          >
            <div class="space-y-0.5 flex-1 mr-4">
              <div class="text-sm font-medium">
                {$_("settings.aiEnhancement.systemPrompt.label")}
              </div>
              <div
                class="text-xs text-muted-foreground break-all font-mono opacity-70"
              >
                {aiService.systemPromptPath}
              </div>
              <div class="text-xs text-muted-foreground mt-1">
                {$_("settings.aiEnhancement.systemPrompt.description")}
              </div>
            </div>
            <SettingsButton
              variant="inside"
              onclick={() => adapter.openSystemPromptFile()}
            >
              {#snippet icon()}
                <FileText size={14} />
              {/snippet}
              {$_("settings.aiEnhancement.systemPrompt.edit")}
            </SettingsButton>
          </div>

          <!-- Grouped AI Connection Container (3-6) -->
          <div
            class="rounded-lg border border-border bg-card overflow-hidden"
            transition:fade={{ duration: 150 }}
          >
            <!-- 3. Provider Selector -->
            <div
              class="flex items-center justify-between p-3 {isAppleIntelligencePreset(
                settings.aiConfig?.presetId,
              )
                ? ''
                : 'border-b border-border/50'}"
            >
              <div class="space-y-0.5">
                <div class="text-sm font-medium">
                  {$_("settings.aiEnhancement.provider.label")}
                </div>
                <div class="text-xs text-muted-foreground">
                  {$_("settings.aiEnhancement.provider.description")}
                </div>
              </div>
              <select
                class="bg-muted border border-border rounded-md px-3 py-1.5 text-sm font-medium cursor-pointer outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors"
                value={settings.aiConfig?.presetId ?? ""}
                onchange={(e) => handlePresetChange(e.currentTarget.value)}
              >
                <option value="" disabled>{$_("common.select")}</option>
                {#each AI_PROVIDER_PRESETS as preset}
                  {#if !isAppleIntelligencePreset(preset.id) || appleIntelligenceAvailable}
                    <option value={preset.id}>
                      {preset.id === "custom"
                        ? $_("settings.aiEnhancement.provider.custom")
                        : preset.name}
                    </option>
                  {/if}
                {/each}
              </select>
            </div>

            {#if isAppleIntelligencePreset(settings.aiConfig?.presetId)}
              <!-- Apple Intelligence Info Note -->
              <div
                class="flex items-center gap-3 p-4 bg-primary/10 text-primary border-t border-border/50"
              >
                <Sparkles class="w-5 h-5 flex-shrink-0" />
                <div class="text-sm">
                  {$_("settings.aiEnhancement.appleIntelligence.info")}
                </div>
              </div>
            {:else}
              <!-- 4-6. Connection fields Grouped inside the same container -->

              <!-- API Endpoint (4) -->
              <div
                class="flex items-center justify-between p-3 border-b border-border/50"
              >
                <div class="space-y-0.5 flex-1 mr-4">
                  <div class="text-sm font-medium">
                    {$_("settings.aiEnhancement.endpoint.label")}
                  </div>
                  <div class="text-xs text-muted-foreground">
                    {$_("settings.aiEnhancement.endpoint.description")}
                  </div>
                </div>
                <input
                  type="text"
                  class="w-64 rounded-md border border-border bg-background px-3 py-1.5 text-sm outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors"
                  placeholder="https://api.openai.com/v1"
                  value={settings.aiConfig?.endpoint ?? ""}
                  oninput={(e) => {
                    if (settings.aiConfig) {
                      settings.aiConfig.endpoint = e.currentTarget.value;
                      connectionTestResult = null;
                      saveSoon();
                    }
                  }}
                />
              </div>

              <!-- API Key (5) -->
              <div
                class="flex items-center justify-between p-3 border-b border-border/50"
              >
                <div class="space-y-0.5 flex-1 mr-4">
                  <div class="text-sm font-medium">
                    {$_("settings.aiEnhancement.apiKey.label")}
                  </div>
                  <div class="text-xs text-muted-foreground">
                    {$_("settings.aiEnhancement.apiKey.description")}
                  </div>
                </div>
                <div class="flex items-center gap-2">
                  <input
                    type={showApiKey ? "text" : "password"}
                    class="w-52 rounded-md border border-border bg-background px-3 py-1.5 text-sm outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors font-mono"
                    placeholder={settings.aiConfig?.hasApiKey
                      ? $_("settings.aiEnhancement.apiKey.savedPlaceholder")
                      : "sk-..."}
                    value={settings.aiConfig?.apiKey ?? ""}
                    oninput={(e) => {
                      if (settings.aiConfig) {
                        settings.aiConfig.apiKey = e.currentTarget.value;
                        connectionTestResult = null;
                        saveSoon();
                      }
                    }}
                  />
                  <button
                    type="button"
                    class="p-1.5 rounded-md text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
                    onclick={() => (showApiKey = !showApiKey)}
                    title={showApiKey
                      ? $_("settings.aiEnhancement.apiKey.hide")
                      : $_("settings.aiEnhancement.apiKey.show")}
                    use:tooltip
                  >
                    {#if showApiKey}
                      <EyeOff size={16} />
                    {:else}
                      <Eye size={16} />
                    {/if}
                  </button>
                  {#if settings.aiConfig?.hasApiKey || settings.aiConfig?.apiKey}
                    <button
                      type="button"
                      class="p-1.5 rounded-md text-muted-foreground hover:text-destructive hover:bg-muted transition-colors"
                      onclick={removeApiKey}
                      aria-label={$_("settings.aiEnhancement.apiKey.remove")}
                      title={$_("settings.aiEnhancement.apiKey.remove")}
                      use:tooltip
                    >
                      <Trash2 size={16} />
                    </button>
                  {/if}
                </div>
              </div>

              <!-- Model Name (6) -->
              <div class="flex items-center justify-between p-3">
                <div class="space-y-0.5 flex-1 mr-4">
                  <div class="text-sm font-medium">
                    {$_("settings.aiEnhancement.model.label")}
                  </div>
                  <div class="text-xs text-muted-foreground">
                    {settings.aiConfig?.presetId === "azure"
                      ? $_("settings.aiEnhancement.model.azure")
                      : $_("settings.aiEnhancement.model.description")}
                  </div>
                </div>
                <input
                  type="text"
                  class="w-64 rounded-md border border-border bg-background px-3 py-1.5 text-sm outline-none focus:border-primary focus:ring-1 focus:ring-primary transition-colors"
                  placeholder="gpt-4o-mini"
                  value={settings.aiConfig?.model ?? ""}
                  oninput={(e) => {
                    if (settings.aiConfig) {
                      settings.aiConfig.model = e.currentTarget.value;
                      connectionTestResult = null;
                      saveSoon();
                    }
                  }}
                />
              </div>

              <!-- Test Connection (Bottom of Container) -->
              <div
                class="p-3 bg-muted/30 flex items-center justify-end gap-3 border-t border-border/50"
              >
                {#if connectionTestResult}
                  <span
                    class="text-xs {connectionTestResult.success
                      ? 'text-green-500'
                      : 'text-destructive'}"
                    transition:fade
                  >
                    {connectionTestResult.message}
                  </span>
                {/if}
                <SettingsButton
                  variant="outside"
                  onclick={handleTestConnection}
                  disabled={testingConnection ||
                    !settings.aiConfig?.endpoint ||
                    !settings.aiConfig?.model}
                >
                  {#snippet icon()}
                    {#if testingConnection}
                      <Loader2 size={14} class="animate-spin" />
                    {/if}
                  {/snippet}
                  {$_("settings.aiEnhancement.testConnection")}
                </SettingsButton>
              </div>
            {/if}
          </div>
        {/if}
      </section>

      <!-- Updates -->
      <section class="space-y-4">
        <h2
          class="text-sm font-semibold uppercase tracking-wider text-muted-foreground"
        >
          {$_("settings.updates.sectionTitle")}
        </h2>

        <div class="rounded-lg border border-border bg-card divide-y divide-border/50">
          <!-- Version and manual check -->
          <div class="flex items-center justify-between p-3">
            <div class="space-y-0.5">
              <div class="text-sm font-medium">
                {$_("settings.updates.currentVersion", {
                  values: { version: APP_VERSION },
                })}
              </div>
              <div class="text-xs text-muted-foreground">
                {#if updateVersion}
                  {$_("settings.updates.availableVersion", {
                    values: { version: updateVersion },
                  })}
                {:else if settings.lastUpdateCheckAt}
                  {$_("settings.updates.lastChecked", {
                    values: {
                      when: getRelativeTime(
                        fromEpochMs(settings.lastUpdateCheckAt),
                        $_,
                      ),
                    },
                  })}
                {:else}
                  {$_("settings.updates.neverChecked")}
                {/if}
              </div>
            </div>
            <SettingsButton
              variant="outside"
              onclick={onCheckForUpdates}
              disabled={isCheckingForUpdates}
            >
              {#snippet icon()}
                {#if isCheckingForUpdates}
                  <Loader2 size={14} class="animate-spin" />
                {/if}
              {/snippet}
              {isCheckingForUpdates
                ? $_("settings.updates.checking")
                : $_("settings.updates.checkForUpdates")}
            </SettingsButton>
          </div>

          <!-- Every outcome of a check reports here rather than in a native dialog: the
               release notes are markdown and a whole changelog, which an OS alert renders
               as raw `**` and `###`. This is also the only surface available while the
               header - and its indicator - is off screen. -->
          {#if updateSittingOut}
            <!-- Without this, skipping a version or snoozing it would be irreversible. -->
            <div
              class="p-3 bg-muted/30 flex items-center justify-between gap-3"
              transition:fade
            >
              <span class="text-xs text-muted-foreground">
                {$_("settings.updates.sittingOut")}
              </span>
              <SettingsButton variant="outside" onclick={onShowUpdateAgain}>
                {$_("settings.updates.showAgain")}
              </SettingsButton>
            </div>
          {:else if updateInfo}
            <div transition:fade>
              <UpdateDetails
                update={updateInfo}
                busy={isInstallingUpdate}
                onInstall={() => onInstallUpdate?.()}
                onSkip={() => onSkipUpdate?.()}
                onRemindLater={() => onRemindUpdateLater?.()}
              />
            </div>
          {:else if updateCheckResult === "up-to-date"}
            <div class="p-3 bg-muted/30" transition:fade>
              <span class="text-xs text-muted-foreground">
                {$_("settings.updates.noUpdateMessage")}
              </span>
            </div>
          {:else if updateCheckResult === "error"}
            <div class="p-3 bg-muted/30" transition:fade>
              <span class="text-xs text-destructive">
                {$_("settings.updates.checkFailedShort")}
              </span>
            </div>
          {/if}

          <!-- Automatic checks -->
          <div class="flex items-center justify-between p-3">
            <div class="space-y-0.5">
              <div class="text-sm font-medium">
                {$_("settings.updates.autoChecks.label")}
              </div>
              <div class="text-xs text-muted-foreground">
                {$_("settings.updates.autoChecks.description")}
              </div>
            </div>
            <label class="relative inline-flex items-center cursor-pointer">
              <input
                type="checkbox"
                class="sr-only peer"
                checked={settings.autoUpdateChecks ?? true}
                onchange={(e) => {
                  settings.autoUpdateChecks = e.currentTarget.checked;
                  onAutoUpdateChecksChanged?.(e.currentTarget.checked);
                  save();
                }}
              />
              <div
                class="w-11 h-6 bg-muted rounded-full peer peer-checked:after:translate-x-full peer-checked:after:border-white after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-white after:border-gray-300 after:border after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-primary peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-background"
              ></div>
            </label>
          </div>

        </div>
      </section>

      <!-- About / Footer -->
      <div class="pt-8 pb-4 text-center">
        <div class="text-xs text-muted-foreground space-y-2">
          <p class="font-medium text-foreground/80">
            {$_("app.name")}
            {APP_VERSION}
          </p>
          <p>{$_("app.copyright")}</p>
          <p>{$_("app.license")}</p>
          <div class="pt-1 opacity-50 text-[10px]">
            {$_("app.madeWith")}
          </div>
        </div>
      </div>
    </div>
  </div>
</div>

<!-- Cloud authorization modal – rendered at root level for full-window overlay -->
<ConfirmationDialog
  bind:open={logoutDialogOpen}
  title={$_("settings.cloudSync.auth.logoutConfirm.title")}
  description={$_("settings.cloudSync.auth.logoutConfirm.description")}
  confirmText={$_("settings.cloudSync.auth.logout")}
  variant="destructive"
  onConfirm={confirmCloudLogout}
>
  <label class="flex items-start gap-2 text-sm cursor-pointer">
    <input type="checkbox" class="mt-0.5" bind:checked={keepFolderLinks} />
    <span>{$_("settings.cloudSync.auth.logoutConfirm.keepFolders")}</span>
  </label>
</ConfirmationDialog>

<ConfirmationDialog
  bind:open={leaveDialogOpen}
  title={$_("encryption.leaveTitle")}
  description={$_("encryption.leaveDescription")}
  confirmText={$_("encryption.leaveConfirm")}
  variant="destructive"
  onConfirm={() => leaveTo?.()}
/>

<CloudAuthModal
  bind:open={showAuthModal}
  bind:settings
  onSuccess={handleAuthSuccess}
  onCancel={() => {
    showAuthModal = false;
  }}
/>
