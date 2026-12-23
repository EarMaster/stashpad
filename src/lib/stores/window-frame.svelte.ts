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

/**
 * Where the system's own window buttons sit, for the layout that has to make room.
 *
 * On macOS the window keeps its system frame and the close, minimise and zoom buttons are
 * drawn over the left end of our header (src-tauri/tauri.macos.conf.json). They stay on top
 * of everything the webview draws, dialogs included, which is one reason why those stay
 * below the header (`dialog-below-header` in app.css). Everywhere else the window has no
 * frame, and the header brings its own buttons.
 */

import { getCurrentWindow } from "@tauri-apps/api/window";
import { log } from "$lib/utils/log";

/** Whether the system draws the window buttons, so the header must not. */
export const systemWindowButtons = navigator.platform.includes("Mac");

let fullscreen = $state(false);

/** Whether the buttons are over the header right now. In full screen macOS hides them. */
export function buttonsOverHeader(): boolean {
    return systemWindowButtons && !fullscreen;
}

/**
 * Follow the window in and out of full screen. Returns the function that stops it.
 *
 * macOS has no event of its own for this, but sends a resize once either transition is
 * complete, and by then `isFullscreen` has the new answer.
 */
export function watchFullscreen(): () => void {
    if (!systemWindowButtons) return () => {};

    const appWindow = getCurrentWindow();
    const update = async () => {
        try {
            fullscreen = await appWindow.isFullscreen();
        } catch (e) {
            log.warn("Could not tell whether the window is in full screen:", e);
        }
    };

    void update();
    const unlisten = appWindow.onResized(update);
    return () => void unlisten.then((stop) => stop());
}
