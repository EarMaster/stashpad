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
 * Key combinations, written the way the global shortcut plugin reads them:
 * `CommandOrControl+Shift+K`, modifiers first and always in the same order.
 *
 * The recorder in the settings, the window's own shortcuts and the plugin all go by this
 * text. What the recorder can write, `matchesShortcut` recognises, as both build it here;
 * that the plugin can read it is tested in `src-tauri/src/shortcuts.rs`.
 */

/** `event.key` to the plugin's name, for the keys that do not type a character. */
const KEY_MAP: Record<string, string> = {
    ArrowUp: "Up",
    ArrowDown: "Down",
    ArrowLeft: "Left",
    ArrowRight: "Right",
    " ": "Space",
};

/** `event.code` to the plugin's name, where the character alone is ambiguous. */
const CODES = new Set([
    ...["Add", "Subtract", "Multiply", "Divide", "Decimal", "Enter"].map((k) => `Numpad${k}`),
    ...Array.from({ length: 10 }, (_, n) => `Numpad${n}`),
    "Minus",
    "Equal",
]);

const MODIFIER_KEYS = ["Control", "Meta", "Alt", "Shift"];

/** A Mac names Cmd what everything else names Ctrl. */
const isMac = () => navigator.platform.includes("Mac");

function modifiers(event: KeyboardEvent): string[] {
    const control = isMac() ? "Control" : "CommandOrControl";
    const meta = isMac() ? "CommandOrControl" : "Super";
    return [
        event.metaKey ? meta : "",
        event.ctrlKey ? control : "",
        event.altKey ? "Alt" : "",
        event.shiftKey ? "Shift" : "",
    ].filter((name) => name !== "");
}

function mainKey(event: KeyboardEvent): string {
    const { key, code } = event;
    if (CODES.has(code)) return code;
    if (KEY_MAP[key]) return KEY_MAP[key];
    // Letters go by what they type, so they are where the keyboard layout has them.
    if (/^\p{Alphabetic}$/u.test(key)) return key.toUpperCase();
    // With Shift a digit types something else ("!"), which the plugin has no key for. And on
    // a Mac a dead key says no more than "Dead".
    const physical = /^(?:Digit([0-9])|Key([A-Z]))$/.exec(code);
    if (physical) return physical[1] ?? physical[2];
    if (key === "Dead") return code;
    return key.length === 1 ? key.toUpperCase() : key;
}

/** What is being pressed, or null while it is only modifiers. */
export function shortcutFromEvent(event: KeyboardEvent): string | null {
    if (MODIFIER_KEYS.includes(event.key)) return null;
    return [...modifiers(event), mainKey(event)].join("+");
}

/**
 * Can this be a shortcut without taking a key away from typing?
 *
 * A global one on `A` keeps every other program from typing an A, and one on Shift+A the
 * capital. Only the function keys do nothing of their own.
 */
export function isUsableShortcut(shortcut: string): boolean {
    const parts = shortcut.split("+");
    const key = parts[parts.length - 1];
    if (/^F\d{1,2}$/.test(key)) return true;
    return parts.slice(0, -1).some((part) => part !== "Shift");
}

/** Is exactly this shortcut being pressed, with no modifier missing and none too many? */
export function matchesShortcut(event: KeyboardEvent, shortcut: string): boolean {
    const pressed = shortcutFromEvent(event);
    if (!pressed) return false;
    const wanted = shortcut.toLowerCase();
    if (pressed.toLowerCase() === wanted) return true;
    // Up to 1.12 a digit pressed with Shift was recorded as what it types.
    return [...modifiers(event), event.key].join("+").toLowerCase() === wanted;
}

/** Is the released key what the shortcut is held with? Shift does not count as that. */
export function isHeldWith(event: KeyboardEvent, shortcut: string): boolean {
    const name = { Control: isMac() ? "Control" : "CommandOrControl", Meta: isMac() ? "CommandOrControl" : "Super", Alt: "Alt" }[event.key];
    return name !== undefined && shortcut.split("+").includes(name);
}
