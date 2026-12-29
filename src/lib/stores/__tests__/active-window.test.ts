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

import { beforeEach, describe, expect, it, vi } from 'vitest';
import { listen } from '@tauri-apps/api/event';
import type { AppContext } from '../../types';
import { ActiveWindow } from '../active-window.svelte';

const seen = (visit: number, detectedContextId: string | null = 'work'): AppContext => ({
    windowTitle: `window ${visit}`,
    processName: 'code',
    detectedContextId,
    visit,
});

let report: (seen: AppContext) => void;

describe('ActiveWindow', () => {
    beforeEach(() => {
        vi.mocked(listen).mockImplementation(async (_event, handle) => {
            report = (payload) => handle({ event: '', id: 0, payload: payload as never });
            return () => {};
        });
    });

    it('starts with the window from before', async () => {
        const window = new ActiveWindow({ getPreviousAppInfo: async () => seen(3) });
        await window.start();
        expect(window.pendingContextId).toBe('work');
    });

    it('has nothing pending before there was a window', async () => {
        const window = new ActiveWindow({ getPreviousAppInfo: async () => seen(0, null) });
        await window.start();
        expect(window.pendingContextId).toBeUndefined();
    });

    it('does not take an answer that is older than a report', async () => {
        const window = new ActiveWindow({
            getPreviousAppInfo: async () => {
                report(seen(2, 'new'));
                return seen(1, 'old');
            },
        });
        await window.start();
        expect(window.pendingContextId).toBe('new');
    });

    it('is dealt with once for each visit, unless told to forget', async () => {
        const window = new ActiveWindow({ getPreviousAppInfo: async () => seen(1) });
        await window.start();
        window.handled();
        expect(window.pendingContextId).toBeUndefined();
        window.forget();
        expect(window.pendingContextId).toBe('work');
        window.handled();
        report(seen(2));
        expect(window.pendingContextId).toBe('work');
    });
});
