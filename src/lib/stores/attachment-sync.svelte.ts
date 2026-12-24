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

import type { DownloadUpdate } from '../types';

/**
 * What the interface shows of attachments whose files are not on this device yet.
 *
 * The files are fetched in the backend - see `src-tauri/src/downloads.rs`. This only
 * remembers what it reported.
 */
export class AttachmentSync {
    private updates = $state<Record<string, DownloadUpdate>>({});

    apply(update: DownloadUpdate): void {
        this.updates[update.id] = update;
    }

    /** Where its download is at; undefined when there was none. */
    state(id: string): DownloadUpdate['state'] | undefined {
        return this.updates[id]?.state;
    }

    /**
     * Where the file is: what the stash recorded, or where it has been put since the stash
     * was loaded. Empty while it is not here.
     */
    pathFor(id: string, storedPath: string): string {
        return this.updates[id]?.path || storedPath.trim();
    }
}

export const attachmentSync = new AttachmentSync();
