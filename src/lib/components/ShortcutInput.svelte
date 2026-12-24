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
    import { _ } from "$lib/i18n";
    import { tooltip } from "$lib/actions/tooltip";
    import { isUsableShortcut, shortcutFromEvent } from "$lib/utils/shortcut";
    /**
     * ShortcutInput Component
     *
     * A keyboard shortcut recorder that captures key combinations when focused.
     * Displays shortcuts as styled key badges and outputs Tauri-compatible format.
     *
     * Usage:
     *   <ShortcutInput
     *     value="CommandOrControl+P"
     *     placeholder="Press shortcut…
     *     onchange={(shortcut) => console.log(shortcut)}
     *   />
     */

    interface Props {
        /** Current shortcut value in Tauri format (e.g., "CommandOrControl+Shift+K") */
        value: string;
        /** Placeholder text shown when no shortcut is set */
        placeholder?: string;
        /** Callback when shortcut changes */
        onchange?: (shortcut: string) => void;
    }

    let {
        value = "",
        placeholder = "Click to set…",
        onchange,
    }: Props = $props();

    // Component state
    let isRecording = $state(false);
    /** The last keys pressed would have taken a key away from typing. */
    let needsModifier = $state(false);
    let inputElement: HTMLButtonElement | null = $state(null);

    /**
     * Display names for keys (more user-friendly).
     * Used for rendering key badges.
     */
    const DISPLAY_MAP: Record<string, string> = {
        CommandOrControl: navigator.platform.includes("Mac") ? "⌘" : "Ctrl",
        Super: "Win",
        Alt: navigator.platform.includes("Mac") ? "⌥" : "Alt",
        Shift: "⇧",
        Space: "Space",
        Up: "↑",
        Down: "↓",
        Left: "←",
        Right: "→",
        Backspace: "⌫",
        Delete: "Del",
        Enter: "↵",
        Escape: "Esc",
        Tab: "⇥",
        NumpadSubtract: "Num-",
        NumpadAdd: "Num+",
        NumpadMultiply: "Num*",
        NumpadDivide: "Num/",
        NumpadDecimal: "Num.",
        NumpadEnter: "NumEnter",
        Numpad0: "Num0",
        Numpad1: "Num1",
        Numpad2: "Num2",
        Numpad3: "Num3",
        Numpad4: "Num4",
        Numpad5: "Num5",
        Numpad6: "Num6",
        Numpad7: "Num7",
        Numpad8: "Num8",
        Numpad9: "Num9",
        Minus: "-",
        Equal: "=",
    };

    /**
     * Parses a Tauri shortcut string into an array of key parts.
     */
    function parseShortcut(shortcut: string): string[] {
        if (!shortcut) return [];
        return shortcut.split("+");
    }

    /**
     * Gets the display name for a key.
     */
    function getDisplayName(key: string): string {
        return DISPLAY_MAP[key] || key;
    }

    /**
     * Handles keydown on the button for keyboard activation only.
     * Enter/Space starts recording mode (keyboard accessibility).
     */
    function handleActivationKeyDown(event: KeyboardEvent) {
        if (isRecording) return; // Handled by the window capture listener
        if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            isRecording = true;
        }
        // Allow Tab and other navigation keys to work normally
    }

    /**
     * Global capture-phase keydown listener, active only while recording.
     *
     * We attach this to `window` rather than the button because on macOS
     * clicking a <button> may not give it keyboard focus, so keydown events
     * target the document body instead of the button. A window capture-phase
     * listener fires before any other handler (including the global
     * <svelte:window onkeydown> in App.svelte), letting us fully block
     * the event via stopImmediatePropagation().
     */
    $effect(() => {
        needsModifier = false;
        if (!isRecording) return;

        function handleRecordingKeyDown(event: KeyboardEvent) {
            // Fully block the event from reaching any other handler
            event.preventDefault();
            event.stopPropagation();
            event.stopImmediatePropagation();

            // Escape cancels recording without changing the value
            if (event.key === "Escape") {
                isRecording = false;
                return;
            }

            // Try to build a shortcut from this event
            const shortcut = shortcutFromEvent(event);
            needsModifier = shortcut !== null && !isUsableShortcut(shortcut);

            if (shortcut && !needsModifier) {
                // Valid shortcut recorded
                isRecording = false;

                // Notify parent of change
                if (onchange) {
                    onchange(shortcut);
                }
            }
        }

        window.addEventListener("keydown", handleRecordingKeyDown, {
            capture: true,
        });
        return () =>
            window.removeEventListener("keydown", handleRecordingKeyDown, {
                capture: true,
            });
    });

    /**
     * Handles click on the input (activates recording).
     */
    function handleClick() {
        isRecording = true;
    }

    /**
     * Handles blur on the input (stops recording).
     */
    function handleBlur() {
        isRecording = false;
    }

    /**
     * Clears the current shortcut.
     */
    function handleClear(event: MouseEvent) {
        event.stopPropagation();
        if (onchange) {
            onchange("");
        }
    }

    // Parsed shortcut parts for display
    let shortcutParts = $derived(parseShortcut(value));
</script>

<div class="shortcut-input-container">
    <button
        bind:this={inputElement}
        type="button"
        class="shortcut-input"
        class:recording={isRecording}
        class:empty={!value}
        onclick={handleClick}
        onblur={handleBlur}
        onkeydown={handleActivationKeyDown}
        aria-label={$_("shortcutInput.ariaLabel")}
    >
        {#if isRecording}
            <span class="recording-text"
                role="status"
                >{needsModifier
                    ? $_("settings.shortcuts.needsModifier")
                    : $_("settings.shortcuts.pressShortcut")}</span
            >
        {:else if shortcutParts.length > 0}
            <span class="key-badges">
                {#each shortcutParts as part, index}
                    <kbd class="key-badge">{getDisplayName(part)}</kbd>
                    {#if index < shortcutParts.length - 1}
                        <span class="key-separator">+</span>
                    {/if}
                {/each}
            </span>
        {:else}
            <span class="placeholder-text">{placeholder}</span>
        {/if}
    </button>

    {#if value && !isRecording}
        <button
            type="button"
            class="clear-button"
            onclick={handleClear}
            title={$_("settings.shortcuts.clearShortcut")}
            use:tooltip
            aria-label={$_("settings.shortcuts.clearShortcut")}
        >
            ×
        </button>
    {/if}
</div>

<style>
    .shortcut-input-container {
        display: flex;
        align-items: center;
        gap: 0.5rem;
    }

    .shortcut-input {
        display: flex;
        align-items: center;
        justify-content: center;
        min-width: 10rem;
        height: 2.25rem; /* Fixed height for consistency */
        padding: 0.375rem 0.75rem;
        border-radius: 0.375rem;
        font-family: ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas,
            monospace;
        font-size: 0.875rem;
        cursor: pointer;
        transition: all 0.15s ease;

        /* Default state - visible border for accessibility */
        background-color: var(--background);
        border: 1px solid var(--border);
        color: var(--foreground);
    }

    .shortcut-input:hover {
        background-color: var(--accent);
        border-color: var(--input);
    }

    .shortcut-input:focus {
        outline: none;
        border-color: var(--ring);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--ring), transparent 70%);
    }

    .shortcut-input:focus-visible {
        outline: 2px solid var(--ring);
        outline-offset: 2px;
    }

    .shortcut-input.recording {
        background-color: color-mix(in srgb, var(--primary), transparent 85%);
        border-color: var(--primary);
        animation: pulse 1.5s infinite;
    }

    .shortcut-input.empty {
        color: var(--muted-foreground);
    }

    .shortcut-input.recording,
    .shortcut-input.empty {
        margin-right: 2rem;
    }

    @keyframes pulse {
        0%,
        100% {
            box-shadow: 0 0 0 2px
                color-mix(in srgb, var(--primary), transparent 70%);
        }
        50% {
            box-shadow: 0 0 0 4px
                color-mix(in srgb, var(--primary), transparent 85%);
        }
    }

    .key-badges {
        display: flex;
        align-items: center;
        gap: 0.25rem;
    }

    .key-badge {
        display: inline-flex;
        align-items: center;
        justify-content: center;
        min-width: 1.5rem;
        height: 1.5rem;
        padding: 0 0.375rem;
        border-radius: 0.25rem;
        font-size: 0.75rem;
        font-weight: 500;
        font-family: inherit;

        /* Key badge styling */
        background-color: var(--muted);
        border: 1px solid var(--border);
        box-shadow:
            0 1px 2px rgba(0, 0, 0, 0.1),
            inset 0 1px 0 rgba(255, 255, 255, 0.1);
        color: var(--foreground);
    }

    .key-separator {
        color: var(--muted-foreground);
        font-size: 0.75rem;
        margin: 0 0.125rem;
    }

    .recording-text {
        color: var(--primary);
        font-weight: 500;
        font-style: italic;
    }

    .placeholder-text {
        color: var(--muted-foreground);
        font-style: italic;
    }

    .clear-button {
        display: flex;
        align-items: center;
        justify-content: center;
        width: 1.5rem;
        height: 1.5rem;
        padding: 0;
        border: none;
        border-radius: 0.25rem;
        background-color: transparent;
        color: var(--muted-foreground);
        font-size: 1.125rem;
        cursor: pointer;
        transition: all 0.15s ease;
    }

    .clear-button:hover {
        background-color: color-mix(
            in srgb,
            var(--destructive),
            transparent 90%
        );
        color: var(--destructive);
    }

    .clear-button:focus {
        outline: none;
        background-color: color-mix(
            in srgb,
            var(--destructive),
            transparent 90%
        );
        color: var(--destructive);
    }

    .clear-button:focus-visible {
        outline: 2px solid var(--destructive);
        outline-offset: 2px;
    }
</style>
