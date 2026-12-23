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

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DraftKeeper, type Drafts } from '../draft-keeper';

const drafts = (content: string): Drafts => ({ content, files: [], edits: {} });

describe('DraftKeeper', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('writes the latest text while someone types without a pause', async () => {
        const written: string[] = [];
        const keeper = new DraftKeeper(async (d) => void written.push(d.content));
        for (let i = 1; i <= 10; i++) {
            keeper.note(drafts('x'.repeat(i)));
            await vi.advanceTimersByTimeAsync(100);
        }
        expect(written.length).toBeGreaterThanOrEqual(2);
        await keeper.flush();
        expect(written.at(-1)).toBe('x'.repeat(10));
    });

    it('starts no write before the one under way is done', async () => {
        const ends: (() => void)[] = [];
        const save = vi.fn((_d: Drafts) => new Promise<void>((resolve) => ends.push(resolve)));
        const keeper = new DraftKeeper(save);
        keeper.note(drafts('old'));
        void keeper.flush();
        keeper.note(drafts('new'));
        const last = keeper.flush();
        await vi.advanceTimersByTimeAsync(0);
        expect(save).toHaveBeenCalledTimes(1);

        ends[0]();
        await vi.advanceTimersByTimeAsync(0);
        expect(save).toHaveBeenLastCalledWith(drafts('new'));
        ends[1]();
        await last;
    });

    it('goes on after a write that failed', async () => {
        const save = vi.fn((_d: Drafts) => Promise.resolve());
        save.mockRejectedValueOnce(new Error('disk full'));
        const keeper = new DraftKeeper(save);
        keeper.note(drafts('a'));
        await keeper.flush();
        keeper.note(drafts('b'));
        await keeper.flush();
        expect(save).toHaveBeenCalledTimes(2);
    });
});
