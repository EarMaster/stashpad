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
import { describe, it, expect, vi, afterEach } from 'vitest';
import { flushSync, mount, tick, unmount } from 'svelte';
import { readable } from 'svelte/store';

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));
vi.mock('@tauri-apps/api/core', () => ({
    invoke: vi.fn(() => Promise.resolve([])),
    convertFileSrc: (path: string) => path,
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ message: vi.fn() }));
vi.mock('$lib/i18n', () => ({
    _: readable((key: string) => key),
    locale: readable('en'),
}));

import type { StashItem } from '$lib/types';
import { editDrafts } from '$lib/stores/edit-drafts.svelte';
import StashCard from '../StashCard.svelte';

// jsdom has neither.
vi.stubGlobal(
    'ResizeObserver',
    class {
        observe() {}
        disconnect() {}
    },
);
Element.prototype.animate = () => {
    const animation = { onfinish: null as (() => void) | null, cancel() {}, currentTime: 0 };
    queueMicrotask(() => animation.onfinish?.());
    return animation as unknown as Animation;
};

const item = {
    id: 's1',
    contextId: 'default',
    content: 'saved text',
    attachments: [],
    completed: false,
} as unknown as StashItem;

const onUpdate = vi.fn((_change: unknown) => Promise.resolve());

function show(shown: StashItem = item) {
    const nothing = () => {};
    const card = mount(StashCard, {
        target: document.body,
        props: {
            item: shown,
            mode: 'Copy',
            onMoveRequest: nothing,
            onMoveToTop: nothing,
            onMoveToBottom: nothing,
            onToggleComplete: nothing,
            onDelete: nothing,
            onUpdate,
            onFilesAdded: nothing,
        } as never,
    });
    flushSync();
    return card;
}

const textarea = () => document.querySelector('textarea');

function type(text: string) {
    textarea()!.value = text;
    textarea()!.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();
}

function startEdit() {
    document
        .querySelector('[data-stash-id="s1"] .prose')!
        .dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    flushSync();
}

describe('editing a stash in the queue', () => {
    afterEach(() => {
        editDrafts.discardAll();
        onUpdate.mockClear();
        document.body.innerHTML = '';
    });

    // Another context being detected takes the card off the screen, and used to take what
    // had been typed with it.
    it('is still open after the card was gone for a while', async () => {
        const first = show();
        startEdit();
        type('half a thought');
        await unmount(first);

        const second = show();
        expect(textarea()!.value).toBe('half a thought');
        expect(editDrafts.hasChanges()).toBe(true);
        await unmount(second);
    });

    it('keeps what was typed when the queue is loaded again', async () => {
        const card = show();
        startEdit();
        type('half a thought');
        editDrafts.keepOnly([{ ...item, content: 'changed elsewhere' }]);
        flushSync();
        expect(textarea()!.value).toBe('half a thought');
        await unmount(card);
    });

    const save = () =>
        textarea()!.dispatchEvent(
            new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }),
        );
    const button = (label: string) =>
        [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === label);

    it('asks before it replaces a text that was changed elsewhere', async () => {
        const first = show();
        startEdit();
        type('mine');
        await unmount(first);
        const card = show({ ...item, content: 'theirs' });

        save();
        await vi.waitFor(() => expect(button('stashCard.conflict.keepEditing')).toBeDefined());
        expect(document.body.textContent).toContain('theirs');
        button('stashCard.conflict.keepEditing')!.click();
        await vi.waitFor(() => expect(button('common.save')).toBeDefined());
        expect(onUpdate).not.toHaveBeenCalled();
        expect(textarea()!.value).toBe('mine');

        save();
        await vi.waitFor(() => expect(button('stashCard.conflict.overwrite')).toBeDefined());
        button('stashCard.conflict.overwrite')!.click();
        await vi.waitFor(() => expect(textarea()).toBeNull());
        expect(onUpdate).toHaveBeenCalledExactlyOnceWith(
            expect.objectContaining({ content: 'mine' }),
        );
        await unmount(card);
    });

    it('does not put back the old text when only a file was changed', async () => {
        const first = show();
        startEdit();
        editDrafts.get('s1')!.removed = ['f'];
        await unmount(first);
        const card = show({ ...item, content: 'theirs' });
        save();
        await vi.waitFor(() => expect(textarea()).toBeNull());
        expect(onUpdate).toHaveBeenCalledExactlyOnceWith({
            removedAttachments: ['f'],
            addedAttachments: [],
        });
        await unmount(card);
    });

    it('is over once it is saved', async () => {
        const card = show();
        startEdit();
        type('done');
        textarea()!.dispatchEvent(
            new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }),
        );
        await tick();
        await vi.waitFor(() => expect(textarea()).toBeNull());
        expect(onUpdate).toHaveBeenCalledWith({
            content: 'done',
            removedAttachments: [],
            addedAttachments: [],
        });
        expect(editDrafts.get('s1')).toBeUndefined();
        await unmount(card);
    });
});
