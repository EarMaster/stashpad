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

import { mount } from "svelte";
import "./app.css";
import App from "./App.svelte";
import { queueCache } from "$lib/stores/queue-cache";
import { editDrafts } from "$lib/stores/edit-drafts.svelte";
import type { Drafts } from "$lib/stores/draft-keeper";
import { setupI18n, type SupportedLocale } from "$lib/i18n";
import { DesktopStorageAdapter } from "$lib/services/desktop-adapter";
import { installGlobalErrorReporter } from "$lib/utils/error-reporting";
import { log, setLogForwarder } from "$lib/utils/log";

// Extend window interface for initial data passing
declare global {
  interface Window {
    __app__?: unknown;
    __initialSettings__?: Settings;
    __initialContexts__?: Context[];
    __initialDrafts__?: Drafts;
  }
}

import type { Context, Settings } from "$lib/types";

/**
 * Loads all initial data needed for app startup in parallel.
 * Returns settings and locale preference together.
 */
async function loadInitialData(): Promise<{ settings: Settings | null; locale: "auto" | SupportedLocale }> {
  try {
    const adapter = new DesktopStorageAdapter();
    const settings = await adapter.getSettings();
    return {
      settings,
      locale: (settings.locale ?? "auto") as "auto" | SupportedLocale
    };
  } catch (error) {
    // If settings can't be loaded (e.g., first run), use automatic detection
    log.warn("Could not load initial settings, using defaults:", error);
    return { settings: null, locale: "auto" };
  }
}

/**
 * Load the stashes so the queue mounts with them, keeping the splash up meanwhile.
 *
 * Without this the splash gave way to an empty queue that filled in seconds later. A
 * failure is not fatal: the queue loads for itself on mount and shows its own spinner.
 */
async function primeStashes(): Promise<void> {
  try {
    queueCache.stashes = await new DesktopStorageAdapter().loadStashes();
  } catch (error) {
    log.warn("Could not preload stashes, the queue will load them itself:", error);
  }
}

/**
 * Load the contexts, so App can switch to the one in use before the splash goes.
 *
 * App validates the saved context against this list. Fetched after mount, it arrived
 * once the splash had faded, so a launch showed the default context first and then
 * jumped to the right one.
 */
async function primeContexts(): Promise<void> {
  try {
    window.__initialContexts__ = await new DesktopStorageAdapter().getContexts();
  } catch (error) {
    log.warn("Could not preload contexts, App will load them itself:", error);
  }
}

/**
 * Take up what was in the editors when the app ended: by a crash, or for an update.
 *
 * Before the queue is shown, so the card of a stash that was being edited opens as an
 * editor right away.
 */
async function primeDrafts(): Promise<void> {
  try {
    const drafts = await new DesktopStorageAdapter().loadDrafts();
    editDrafts.restore(drafts.edits);
    window.__initialDrafts__ = drafts;
  } catch (error) {
    log.warn("Could not load the drafts:", error);
  }
}

/**
 * Hides the splash screen with a smooth fade-out animation.
 * Called after the app is fully mounted and ready.
 */
function hideSplash(): void {
  const splash = document.getElementById("splash");
  const appContainer = document.getElementById("app");

  if (splash) {
    splash.classList.add("fade-out");
    // Remove from DOM after animation completes
    setTimeout(() => splash.remove(), 400);
  }

  if (appContainer) {
    appContainer.classList.add("ready");
  }
}

/**
 * Initialize the application.
 * Loads settings and i18n in parallel, then mounts the Svelte app.
 */
async function initApp(): Promise<void> {
  // Catch errors before anything else runs, so a failure during startup is logged
  // rather than lost. Without this the app can die behind the splash screen with no
  // trace at all in a release build.
  const reportingAdapter = new DesktopStorageAdapter();
  setLogForwarder((level, message) => reportingAdapter.logFrontend(level, message));
  installGlobalErrorReporter();

  // Load initial data (settings includes locale preference)
  const [{ settings, locale }] = await Promise.all([
    loadInitialData(),
    primeStashes(),
    primeContexts(),
    primeDrafts(),
  ]);

  // Store settings on window to avoid duplicate load in App.svelte
  if (settings) {
    window.__initialSettings__ = settings;
  }

  // Initialize i18n with the saved preference (or auto-detect if not set)
  await setupI18n(locale);

  // Mount the Svelte app
  const app = mount(App, {
    target: document.getElementById("app")!,
  });

  // Export for potential HMR usage
  window.__app__ = app;

  // Hide splash screen after a brief moment to ensure smooth transition
  requestAnimationFrame(() => {
    hideSplash();
  });
}

// Start the application
initApp();

