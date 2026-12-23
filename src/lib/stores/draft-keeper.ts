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

import type { Attachment } from "$lib/types";
import type { EditDraft } from "./edit-drafts.svelte";
import { log } from "$lib/utils/log";

/** What is in the editors but not in a stash yet. */
export interface Drafts {
    /** The text of the stash that is being written, and its files. */
    content: string;
    files: Attachment[];
    /** The stashes being edited, by id. */
    edits: Record<string, EditDraft>;
}

const DELAY_MS = 400;

/**
 * Hands the drafts to the backend, which keeps them for the next start.
 *
 * At most once every {@link DELAY_MS}, and one after another: two writes under way at once
 * could arrive in either order, and the older one would win.
 */
export class DraftKeeper {
    private next: Drafts | null = null;
    private timer: ReturnType<typeof setTimeout> | undefined;
    private writing: Promise<void> = Promise.resolve();

    constructor(private readonly save: (drafts: Drafts) => Promise<void>) {}

    note(drafts: Drafts): void {
        this.next = drafts;
        this.timer ??= setTimeout(() => void this.flush(), DELAY_MS);
    }

    /** Write what is waiting. Resolves once it is on the disk, or could not be written. */
    flush(): Promise<void> {
        clearTimeout(this.timer);
        this.timer = undefined;
        const drafts = this.next;
        this.next = null;
        if (drafts) {
            this.writing = this.writing
                .then(() => this.save(drafts))
                .catch((e) => log.error("Could not keep the drafts", e));
        }
        return this.writing;
    }
}
