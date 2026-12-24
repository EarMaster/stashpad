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

import type { Attachment, StashItem } from '../types';

/** A file added while a stash is being edited. It is on the disk, but not in the stash yet. */
export interface AddedAsset {
    id: string;
    filePath: string;
}

export interface EditDraft {
    /** What the stash held when the edit began. */
    original: string;
    content: string;
    files: Attachment[];
    added: AddedAsset[];
    /** Attachment ids, removed for good once the edit is saved. */
    removed: string[];
}

/**
 * The stashes being edited in the queue, and what has been typed so far.
 *
 * Kept outside the card because a card goes whenever its stash is not on screen: another
 * context is detected, the settings open, a filter does not match it, another device
 * completes it. The card picks its edit up here when it is back.
 */
export class EditDrafts {
    private drafts = $state<Record<string, EditDraft>>({});

    get(stashId: string): EditDraft | undefined {
        return this.drafts[stashId];
    }

    start(stash: StashItem): void {
        this.drafts[stash.id] = {
            original: stash.content,
            content: stash.content,
            files: [...stash.attachments],
            added: [],
            removed: [],
        };
    }

    end(stashId: string): void {
        delete this.drafts[stashId];
    }

    /** Drop the edits of stashes that are gone, which nothing could save any more. */
    keepOnly(stashes: StashItem[]): void {
        const known = new Set(stashes.map((stash) => stash.id));
        for (const id of Object.keys(this.drafts)) {
            if (!known.has(id)) this.end(id);
        }
    }

    /** The edits that have changed something, as plain data for keeping them. */
    changed(): Record<string, EditDraft> {
        return Object.fromEntries(
            Object.entries($state.snapshot(this.drafts)).filter(
                ([, draft]) =>
                    draft.content !== draft.original ||
                    draft.added.length > 0 ||
                    draft.removed.length > 0,
            ),
        );
    }

    /** Whether closing the app now would lose something. */
    hasChanges(): boolean {
        return Object.keys(this.changed()).length > 0;
    }

    /** Take up the edits that were open when the app ended. */
    restore(edits: Record<string, EditDraft>): void {
        this.drafts = { ...edits };
    }

    /** End every edit. Returns the files added in them, for the caller to delete. */
    discardAll(): AddedAsset[] {
        const added = Object.values(this.drafts).flatMap((draft) => draft.added);
        this.drafts = {};
        return added;
    }
}

export const editDrafts = new EditDrafts();
