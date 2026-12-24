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

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// Compiled here, before the first test's time starts: loadOn() only runs it again.
import "../window-frame.svelte";

const window_ = vi.hoisted(() => ({
    fullscreen: false,
    resized: undefined as undefined | (() => Promise<void>),
    stopped: false,
}));

vi.mock("@tauri-apps/api/window", () => ({
    getCurrentWindow: () => ({
        isFullscreen: async () => window_.fullscreen,
        onResized: async (handler: () => Promise<void>) => {
            window_.resized = handler;
            return () => {
                window_.stopped = true;
            };
        },
    }),
}));

/** The platform is read once, when the module loads, so each test loads it afresh. */
async function loadOn(platform: string) {
    vi.resetModules();
    vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
    return import("../window-frame.svelte");
}

beforeEach(() => {
    window_.fullscreen = false;
    window_.resized = undefined;
    window_.stopped = false;
});

afterEach(() => vi.restoreAllMocks());

describe("window frame", () => {
    it.each(["Win32", "Linux x86_64"])("leaves the buttons to the header on %s", async (platform) => {
        const frame = await loadOn(platform);

        expect(frame.systemWindowButtons).toBe(false);
        expect(frame.buttonsOverHeader()).toBe(false);

        frame.watchFullscreen()();
        expect(window_.resized).toBeUndefined();
    });

    it("makes room for the system's buttons on macOS, except in full screen", async () => {
        const frame = await loadOn("MacIntel");
        expect(frame.systemWindowButtons).toBe(true);

        const stop = frame.watchFullscreen();
        await vi.waitFor(() => expect(window_.resized).toBeDefined());
        expect(frame.buttonsOverHeader()).toBe(true);

        window_.fullscreen = true;
        await window_.resized!();
        expect(frame.buttonsOverHeader()).toBe(false);
        // The header still draws none of its own: macOS shows its buttons on hover.
        expect(frame.systemWindowButtons).toBe(true);

        window_.fullscreen = false;
        await window_.resized!();
        expect(frame.buttonsOverHeader()).toBe(true);

        stop();
        await vi.waitFor(() => expect(window_.stopped).toBe(true));
    });

    it("notices a window that starts out in full screen", async () => {
        window_.fullscreen = true;
        const frame = await loadOn("MacIntel");
        frame.watchFullscreen();
        await vi.waitFor(() => expect(frame.buttonsOverHeader()).toBe(false));
    });
});
