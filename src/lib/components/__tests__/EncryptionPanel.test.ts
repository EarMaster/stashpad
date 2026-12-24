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
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { flushSync, mount, unmount } from 'svelte';
import { readable } from 'svelte/store';

const { adapter } = vi.hoisted(() => ({
    adapter: {
        e2eeStatus: vi.fn(),
        e2eeReissueRecovery: vi.fn(() => Promise.resolve('AAAA-BBBB-CCCC')),
        e2eeAcknowledgeRecovery: vi.fn(() => Promise.resolve()),
        e2eeStartConversion: vi.fn(() => Promise.resolve()),
        e2eeConversionProgress: vi.fn(() => Promise.resolve({ remaining: 0, total: 0 })),
        localKeyStatus: vi.fn(() => Promise.resolve('notNeeded')),
    },
}));
vi.mock('$lib/services/desktop-adapter', () => ({
    DesktopStorageAdapter: function () {
        return adapter;
    },
}));
vi.mock('$lib/i18n', () => ({
    _: readable((key: string, options?: { values?: { number?: number } }) =>
        options?.values?.number ? `${key} ${options.values.number}` : key,
    ),
}));

import EncryptionPanel from '../EncryptionPanel.svelte';

const status = (recoveryAcknowledged: boolean) => ({
    epoch: 1,
    state: 'migrating',
    unlocked: true,
    enrolled: true,
    hasRecovery: true,
    recoveryAcknowledged,
    fingerprint: 'print',
    devices: [],
});

const button = (label: string) =>
    [...document.querySelectorAll('button')].find((b) => b.textContent?.includes(label));

describe('EncryptionPanel', () => {
    let panel: Record<string, unknown>;

    beforeEach(() => vi.clearAllMocks());
    afterEach(() => unmount(panel));

    // The first code is shown once. Closing the settings before confirming it left an
    // account that could neither go on nor go back.
    it('offers a new code while none is confirmed', async () => {
        adapter.e2eeStatus.mockResolvedValue(status(false));
        panel = mount(EncryptionPanel, { target: document.body });
        await vi.waitFor(() => expect(button('encryption.newCode')).toBeDefined());
        expect(button('encryption.finish')).toBeUndefined();

        button('encryption.newCode')!.click();
        await vi.waitFor(() => expect(document.body.textContent).toContain('AAAA-BBBB-CCCC'));
        flushSync();
        expect(adapter.e2eeReissueRecovery).toHaveBeenCalledTimes(1);
    });

    // The label named the group and the code stood above it, so it could be confirmed
    // without ever having been saved.
    it('asks for a part of the code only once it is out of sight', async () => {
        adapter.e2eeStatus.mockResolvedValue(status(false));
        panel = mount(EncryptionPanel, { target: document.body });
        await vi.waitFor(() => expect(button('encryption.newCode')).toBeDefined());
        button('encryption.newCode')!.click();
        await vi.waitFor(() => expect(button('encryption.confirmWrittenDown')).toBeDefined());
        await vi.waitFor(() => expect(button('encryption.newCode')).toBeUndefined());
        button('encryption.confirmWrittenDown')!.click();
        flushSync();
        expect(document.body.textContent).not.toMatch(/BBBB|CCCC/);

        const number = Number(/typeBackLabel (\d)/.exec(document.body.textContent!)![1]);
        const answer = async (group: string) => {
            const input = document.querySelector<HTMLInputElement>('#encryption-typeback')!;
            input.value = group;
            input.dispatchEvent(new Event('input', { bubbles: true }));
            flushSync();
            button('encryption.confirmCode')!.click();
            await new Promise((done) => setTimeout(done));
        };
        await answer('AAAA');
        expect(document.body.textContent).toContain('encryption.typeBackMismatch');
        expect(adapter.e2eeAcknowledgeRecovery).not.toHaveBeenCalled();

        await answer(['bbbb', 'cccc'][number - 1]);
        expect(adapter.e2eeAcknowledgeRecovery).toHaveBeenCalledTimes(1);
        expect(adapter.e2eeStartConversion).toHaveBeenCalledTimes(1);
    });

    it('does not offer one once the code is confirmed', async () => {
        adapter.e2eeStatus.mockResolvedValue(status(true));
        panel = mount(EncryptionPanel, { target: document.body });
        await vi.waitFor(() => expect(button('encryption.finish')).toBeDefined());
        expect(button('encryption.newCode')).toBeUndefined();
    });
});
