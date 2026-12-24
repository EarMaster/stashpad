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
 * What counts as a `#tag`: the one definition the interface uses for its badges, filters,
 * suggestions and labels.
 *
 * Copying strips tags in the backend, so `src-tauri/src/content.rs` holds the same rules.
 * Both are tested with the same examples - change them together.
 */

/** What a tag is made of. Any script, or `#größe` would end after the `r`. */
const TAG_CHAR = String.raw`\p{Alphabetic}\p{N}_\-`;

/** `#` after one of these belongs to a word, a link's anchor or an HTML entity. */
const PATTERN = new RegExp(String.raw`(^|[^\p{Alphabetic}\p{N}_/&])(#[${TAG_CHAR}]+)`, "gu");

const AT_START = new RegExp(`^#[${TAG_CHAR}]+`, "u");
/** What may stand before the `#` is the same as in `PATTERN`. */
const AT_END = new RegExp(`(^|[^\\p{Alphabetic}\\p{N}_/&])(#[${TAG_CHAR}]*)$`, "u");

export interface Tag {
    /** With its `#`. */
    text: string;
    start: number;
    /** `#fff` and the like: shown as a swatch, and never a tag. */
    isColor: boolean;
}

/** Is this a hex color (`#HHH`, `#HHHHHH` or `#HHHHHHHH`), and nothing more? */
export function isHexColor(text: string): boolean {
    return /^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/.test(text);
}

/** Blank out fenced and inline code, where a tag or a link is only text. */
export function withoutCode(content: string): string {
    return content
        .replace(/```[\s\S]*?(?:```|$)/g, (m) => " ".repeat(m.length))
        .replace(/`[^`\n]*`/g, (m) => " ".repeat(m.length));
}

/** The tags and colors in a piece of text that is known to hold no code. */
export function findInText(text: string): Tag[] {
    return [...tagsIn(text)];
}

/** The first of them, without looking any further. */
export function firstInText(text: string): Tag | undefined {
    return tagsIn(text).next().value ?? undefined;
}

function* tagsIn(text: string): Generator<Tag, void> {
    for (const match of text.matchAll(PATTERN)) {
        const start = match.index + match[1].length;
        // The target of `[top](#top)`.
        if (text.endsWith("](", start)) continue;
        yield { text: match[2], start, isColor: isHexColor(match[2]) };
    }
}

/** Every tag and color of a stash, each once, sorted. */
export function extractTagsAndColors(content: string): { tags: string[]; colors: string[] } {
    const found = findInText(withoutCode(content));
    const unique = (isColor: boolean) =>
        [...new Set(found.filter((t) => t.isColor === isColor).map((t) => t.text))].sort();
    return { tags: unique(false), colors: unique(true) };
}

/** The text without its tags. */
export function withoutTags(content: string): string {
    let kept = "";
    let from = 0;
    for (const tag of findInText(withoutCode(content))) {
        if (tag.isColor) continue;
        kept += content.slice(from, tag.start);
        from = tag.start + tag.text.length;
    }
    return kept + content.slice(from);
}

/** The tag or color the text begins with. */
export function tagAtStart(text: string): string | undefined {
    return AT_START.exec(text)?.[0];
}

/** The tag being typed right before the caret, `#` alone included. */
export function tagBeingTyped(textBeforeCursor: string): { start: number; text: string } | null {
    const match = AT_END.exec(textBeforeCursor);
    if (!match) return null;
    const start = match.index + match[1].length;
    return textBeforeCursor.endsWith("](", start) ? null : { start, text: match[2] };
}
