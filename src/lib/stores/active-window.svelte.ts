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

import type { AppContext, IStorageService } from '../types';
import { Listeners } from '../utils/listeners';
import { log } from '../utils/log';

/**
 * The window the user is in, or was in before coming to Stashpad.
 *
 * The backend says so whenever they go to another one, and also when they go back to the same
 * one from Stashpad.
 */
export class ActiveWindow {
    current = $state.raw<AppContext>();

    private handledVisit = $state(0);
    private listeners = new Listeners();

    constructor(private storage: Pick<IStorageService, 'getPreviousAppInfo'>) {}

    /** Listens first and asks then, so that nothing falls between the two. */
    async start(): Promise<void> {
        await this.listeners.on<AppContext>('active-window-changed', (seen) => this.note(seen));
        try {
            this.note(await this.storage.getPreviousAppInfo());
        } catch (e) {
            log.error('Could not ask for the window in front:', e);
        }
    }

    stop(): void {
        this.listeners.stop();
    }

    /** The context this window belongs to, as long as nobody has dealt with it. */
    get pendingContextId(): string | undefined {
        if (!this.current || this.current.visit === this.handledVisit) return undefined;
        return this.current.detectedContextId ?? undefined;
    }

    handled(): void {
        this.handledVisit = this.current?.visit ?? 0;
    }

    /** Deal with the window once more. */
    forget(): void {
        this.handledVisit = 0;
    }

    private note(seen: AppContext | null): void {
        // The answer to the question may be older than what was reported meanwhile.
        if (seen && seen.visit > (this.current?.visit ?? 0)) this.current = seen;
    }
}
