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
import type { StashItem } from "$lib/types";
import { withoutCode, withoutTags } from "./tags";

/**
 * References between stashes.
 *
 * A reference is an ordinary Markdown link with a `stash:` scheme, stored in the
 * content itself: `[first line of the target](stash:<uuid>)`. Keeping it in the
 * text means it syncs, exports and encrypts with everything else, and anything
 * that does not understand the scheme still shows a readable label. The label is
 * a snapshot taken when the link was inserted; the app shows the target's live
 * first line instead, and falls back to the label once the target is gone.
 *
 * The backend reads the same syntax to copy a stash (`content.rs`), as does the
 * cloud's MCP server (`cloud/src/mcp/refs.rs`), and the desktop auto-clear matches
 * `stash:<id>` in SQL (`stashes.rs`), so the format is a contract between four
 * places. Change it in all of them or none.
 */

/** A `stash:` link. Group 1 is the stored label, group 2 the target id. */
export const STASH_REF_PATTERN =
    /\[([^\]\n]*)\]\(stash:([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\)/g;

/** Longest label written into a new link. */
const LABEL_MAX = 42;

/**
 * Where a reference points, from the point of view of the stash holding it.
 *
 * `gone` covers both a deleted stash and one that never reached this device: the
 * app keeps no restore path for either, so there is nothing to tell apart.
 */
export type RefState = "open" | "completed" | "other_context" | "gone";

export interface ResolvedRef {
    id: string;
    state: RefState;
    /** The target, for every state but `gone`. */
    stash?: StashItem;
}

/** Every stash id referenced by the content, first occurrence first. */
export function parseRefIds(content: string): string[] {
    const ids: string[] = [];
    for (const match of withoutCode(content).matchAll(STASH_REF_PATTERN)) {
        const id = match[2].toLowerCase();
        if (!ids.includes(id)) ids.push(id);
    }
    return ids;
}

/**
 * The first meaningful line of a stash, short enough to sit inline.
 *
 * Tags are dropped on purpose: a `#tag` in the label would otherwise count as a
 * tag of the stash holding the link, and show up in its filter.
 */
export function refLabel(content: string): string {
    // One line after the other: the picker asks this of every stash with every key pressed.
    let line = "";
    for (const raw of content.split("\n")) {
        line = withoutTags(raw.replace(/^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+|\d+\.\s+)/, ""))
            .replace(STASH_REF_PATTERN, "$1")
            .replace(/[[\]]/g, "")
            .replace(/\s+/g, " ")
            .trim();
        if (line.length > 0 && !line.startsWith("```")) break;
        line = "";
    }
    // By character, so an emoji at the end is not cut in half.
    const chars = [...line];
    return chars.length > LABEL_MAX
        ? chars.slice(0, LABEL_MAX - 1).join("").trimEnd() + "…"
        : line;
}

/** The Markdown written into a stash to reference `target`. */
export function makeRefLink(target: Pick<StashItem, "id" | "content">): string {
    return `[${refLabel(target.content) || target.id.slice(0, 8)}](stash:${target.id})`;
}

/** Resolve one reference against the stashes this device knows about. */
export function resolveRef(
    id: string,
    stashes: StashItem[],
    contextId: string,
): ResolvedRef {
    const stash = stashes.find((s) => s.id.toLowerCase() === id.toLowerCase());
    if (!stash || stash.deleted) return { id, state: "gone" };
    if ((stash.contextId || "default") !== (contextId || "default")) {
        return { id, state: "other_context", stash };
    }
    return { id, state: stash.completed ? "completed" : "open", stash };
}

/**
 * The `>>` trigger for the reference picker, if the caret sits right after one.
 *
 * `>>` is common in text that is not a reference, so the pattern is narrow: it
 * must start a word, must not be part of a longer run of `>` (git conflict
 * markers), and a space ends it - which is what separates `>>parser` from
 * `echo x >> log.txt` and from a nested quote. Code is left alone entirely.
 */
export function findRefTrigger(
    textBeforeCursor: string,
): { start: number; query: string } | null {
    const match = textBeforeCursor.match(/(?:^|\s)>>([^\s>]*)$/);
    if (!match || match.index === undefined) return null;

    const start = textBeforeCursor.length - match[0].length + (/^\s/.test(match[0]) ? 1 : 0);
    const before = textBeforeCursor.slice(0, start);
    const fences = before.match(/^\s*```/gm)?.length ?? 0;
    if (fences % 2 === 1) return null;
    const line = before.slice(before.lastIndexOf("\n") + 1);
    if ((line.match(/`/g)?.length ?? 0) % 2 === 1) return null;

    return { start, query: match[1] };
}

/**
 * Stashes offered by the picker: the context's live stashes, open ones first,
 * best match first within each group, never the stash being edited.
 */
export function rankRefCandidates(
    query: string,
    candidates: StashItem[],
    excludeId?: string,
    limit = 8,
): StashItem[] {
    const q = query.toLowerCase();
    const score = (s: StashItem) => {
        const label = refLabel(s.content).toLowerCase();
        if (!q) return 0;
        if (label.startsWith(q)) return 0;
        if (label.includes(q)) return 1;
        if (s.content.toLowerCase().includes(q)) return 2;
        return -1;
    };
    return candidates
        .filter((s) => s.id !== excludeId && !s.deleted && s.content.trim())
        .map((s) => ({ s, rank: score(s) }))
        .filter(({ rank }) => rank >= 0)
        .sort(
            (a, b) =>
                Number(!!a.s.completed) - Number(!!b.s.completed) ||
                a.rank - b.rank,
        )
        .slice(0, limit)
        .map(({ s }) => s);
}
