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

import { openUrl } from "@tauri-apps/plugin-opener";

import { log } from "$lib/utils/log";
/** What the system may open: a page, a mail or a call. */
const OPENED_OUTSIDE = new Set(["http:", "https:", "mailto:", "tel:"]);

/**
 * The address of a link if the system may open it, or null.
 *
 * Read by the URL parser the browser itself uses. A comparison of the text missed
 * `HTTPS://example.com`, `https:/example.com` and a scheme with a tab in it, and a click on
 * one of those replaced the app with the page. Without a scheme it would point into the app.
 */
export function outsideAddress(href: string): string | null {
    if (!URL.canParse(href)) return null;
    const url = new URL(href);
    return OPENED_OUTSIDE.has(url.protocol) ? url.href : null;
}

/**
 * Svelte action for text that can contain links nobody vouches for.
 *
 * - **No** link in it ever navigates the window, whatever it points at.
 * - One to an address outside opens in the system's browser, and only while the platform's
 *   modifier key is held (**Cmd** on macOS / **Ctrl** on Windows & Linux).
 *
 * Should text ever be shown without this, the window still refuses to leave the app: see
 * `navigation_guard.rs`.
 *
 * Usage:
 * ```svelte
 * <div use:externalLinks>
 *   {@html renderedMarkdown}
 * </div>
 * ```
 */
export function externalLinks(node: HTMLElement) {
    function handleClick(e: MouseEvent) {
        const anchor = (e.target as Element | null)?.closest?.("a");
        if (!anchor || !node.contains(anchor)) return;
        e.preventDefault();

        const address = outsideAddress(anchor.getAttribute("href") ?? "");
        if (!address) return;
        e.stopPropagation();
        if (e.type === "click" && (e.metaKey || e.ctrlKey)) {
            // Not the address in the log: it is part of a stash.
            openUrl(address).catch((err) => log.error("Failed to open a link:", err));
        }
    }

    node.addEventListener("click", handleClick);
    // The middle button, which would open a window of its own.
    node.addEventListener("auxclick", handleClick);

    return {
        destroy() {
            node.removeEventListener("click", handleClick);
            node.removeEventListener("auxclick", handleClick);
        },
    };
}
