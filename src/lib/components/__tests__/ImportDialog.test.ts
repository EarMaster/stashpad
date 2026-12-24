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
import { flushSync, mount, unmount } from 'svelte';
import { readable } from 'svelte/store';

const { adapter } = vi.hoisted(() => ({
    adapter: {
        pickFiles: vi.fn(() => Promise.resolve(['/home/me/export.zip'])),
        readImportArchive: vi.fn(),
        discardImport: vi.fn(() => Promise.resolve()),
        commitImport: vi.fn(),
        updateContext: vi.fn(() => Promise.resolve()),
    },
}));
vi.mock('$lib/services/desktop-adapter', () => ({
    DesktopStorageAdapter: function () {
        return adapter;
    },
}));
vi.mock('$lib/i18n', () => ({ _: readable((key: string) => key) }));
vi.mock('$lib/stores/context-folders.svelte', () => ({ loadContextFolders: vi.fn() }));
vi.mock('@tauri-apps/api/webview', () => ({
    getCurrentWebview: () => ({ onDragDropEvent: () => Promise.resolve(() => {}) }),
}));

import ImportDialog from '../ImportDialog.svelte';

const preview = (token: string, name = 'Work') => ({
    token,
    stashes: [],
    duplicateIds: [],
    unreadableDates: 0,
    metadata: { name, description: '', rules: [] },
});

/** What is pending in the dialog has to run before the next look at it. */
const settle = async () => {
    await new Promise((done) => setTimeout(done));
    flushSync();
};

const context = { id: 'default', name: 'Work', rules: [] };

function open() {
    const component = mount(ImportDialog, {
        target: document.body,
        props: {
            open: true,
            context: context as never,
            existingStashes: [],
            onClose: () => {},
            onImportComplete: () => {},
        },
    });
    flushSync();
    return component;
}

const pick = () =>
    [...document.querySelectorAll('button')]
        .find((b) => b.textContent?.includes('contexts.importDialog.chooseFile'))!
        .click();
const button = (label: string) =>
    [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)!;
const escape = () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));

describe('ImportDialog', () => {
    beforeEach(() => vi.clearAllMocks());

    it('lets go of an archive that is read after the dialog was closed', async () => {
        let arrive = (_: unknown) => {};
        adapter.readImportArchive.mockReturnValue(new Promise((done) => (arrive = done)));
        const component = open();
        pick();
        await settle();
        escape();
        await settle();
        expect(adapter.discardImport).not.toHaveBeenCalled();

        arrive(preview('late'));
        await settle();
        expect(adapter.discardImport).toHaveBeenCalledExactlyOnceWith('late');
        unmount(component);
    });

    it('lets go of the first archive when another is chosen', async () => {
        adapter.readImportArchive
            .mockResolvedValueOnce(preview('first', 'Another name'))
            .mockResolvedValueOnce(preview('second'));
        const component = open();
        pick();
        await settle();
        // Only the question about the name goes; the dialog is still there.
        escape();
        await settle();
        pick();
        await settle();
        expect(adapter.discardImport).toHaveBeenCalledExactlyOnceWith('first');
        unmount(component);
    });

    it('stays open while it copies, and changes the context only afterwards', async () => {
        let copied = (_: unknown) => {};
        adapter.commitImport.mockReturnValue(new Promise((done) => (copied = done)));
        adapter.readImportArchive.mockResolvedValue({
            ...preview('token', 'Renamed'),
            stashes: [{ id: 'a', content: 'x', files: [], completed: false, createdAt: '' }],
        });
        const component = open();
        pick();
        await settle();
        const choices = [...document.querySelectorAll('button')];
        choices.find((b) => b.textContent?.includes('Renamed'))!.click();
        flushSync();
        button('contexts.importDialog.confirmImport').click();
        flushSync();
        expect(context.name).toBe('Work');

        button('contexts.importDialog.import').click();
        await settle();
        expect(adapter.commitImport).toHaveBeenCalledOnce();
        escape();
        await settle();
        expect(adapter.discardImport).not.toHaveBeenCalled();
        expect(adapter.updateContext).not.toHaveBeenCalled();

        copied(1);
        await settle();
        expect(adapter.updateContext).toHaveBeenCalledWith(
            expect.objectContaining({ id: 'default', name: 'Renamed' }),
        );
        expect(document.querySelector('[role=dialog]')).toBeNull();
        unmount(component);
    });
});
