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
import { flushSync, mount, unmount } from 'svelte';
import { readable } from 'svelte/store';

const invoke = vi.hoisted(() => vi.fn());
const clipboard = vi.hoisted(() => ({ listeners: {} as Record<string, (event: unknown) => unknown> }));
vi.mock('@tauri-apps/api/event', () => ({
    listen: vi.fn((name: string, handler: (event: unknown) => unknown) => {
        clipboard.listeners[name] = handler;
        return Promise.resolve(() => {});
    }),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke, convertFileSrc: (path: string) => path }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ message: vi.fn() }));
vi.mock('$lib/i18n', () => ({
    _: readable((key: string) => key),
    locale: readable('en'),
}));

import Editor from '../Editor.svelte';

/** Commands the test answers itself, in the order they were called. */
let open: { command: string; args: Record<string, any>; resolve: (v?: unknown) => void; reject: (e: unknown) => void }[];
let editor: ReturnType<typeof mount>;

const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
const waiting = (command: string) => open.filter((call) => call.command === command);
const textarea = () => document.querySelector('textarea')!;

function type(text: string) {
    textarea().value = text;
    textarea().dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();
}

function press(init: KeyboardEventInit) {
    textarea().dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, ...init }));
    flushSync();
}
const save = () => press({ key: 'Enter', ctrlKey: true });

function drop(...paths: string[]) {
    void clipboard.listeners['tauri://drag-drop']({ payload: { paths, position: { x: 1, y: 1 } } });
}

function answerFile(index = 0) {
    const call = waiting('save_asset_from_path')[index];
    call.resolve({
        id: `file-${index}`,
        stashId: call.args.stashId,
        filePath: call.args.path,
        fileName: call.args.path,
    });
}

describe('saving a new stash', () => {
    beforeEach(async () => {
        open = [];
        invoke.mockImplementation((command: string, args: Record<string, unknown>) => {
            if (['save_asset_from_path', 'create_stash'].includes(command)) {
                return new Promise((resolve, reject) => open.push({ command, args, resolve, reject }));
            }
            return Promise.resolve([]);
        });
        document.elementFromPoint = () => null;
        document.elementsFromPoint = () => [];
        editor = mount(Editor, { target: document.body, props: { currentContextId: 'default' } });
        flushSync();
        await settle();
    });
    afterEach(async () => {
        await unmount(editor);
        document.body.innerHTML = '';
    });

    it('waits for a file that is still being added', async () => {
        type('with a file');
        drop('/a.txt');
        await settle();
        save();
        await settle();
        expect(waiting('create_stash')).toHaveLength(0);

        answerFile();
        await settle();
        const { stash } = waiting('create_stash')[0].args;
        expect(stash.attachments.map((a: { id: string }) => a.id)).toEqual(['file-0']);
        expect(stash.attachments[0].stashId).toBe(stash.id);
    });

    it('is not saved without a file that could not be added', async () => {
        type('with a file');
        drop('/a.txt');
        await settle();
        save();
        waiting('save_asset_from_path')[0].reject('too large');
        await settle();
        expect(waiting('create_stash')).toHaveLength(0);
        expect(textarea().value).toBe('with a file');

        save();
        await settle();
        expect(waiting('create_stash')).toHaveLength(1);
    });

    it('keeps what is typed and dropped while it is saved for the next one', async () => {
        type('first');
        save();
        await settle();
        type('first second');
        drop('/b.txt');
        await settle();
        const first = waiting('create_stash')[0];
        expect(waiting('save_asset_from_path')).toHaveLength(0);

        first.resolve({ id: 'x' });
        await settle();
        expect(textarea().value).toBe(' second');
        // Put under the id of the stash it is going to be in.
        expect(waiting('save_asset_from_path')[0].args.stashId).not.toBe(first.args.stash.id);
    });

    it('drops a file that comes in after the editor was cleared', async () => {
        type('text');
        drop('/a.txt');
        await settle();
        [...document.querySelectorAll('button')]
            .find((b) => b.textContent?.trim() === 'editor.clear')!
            .dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
        answerFile();
        await settle();
        expect(invoke).toHaveBeenCalledWith('delete_asset', { id: 'file-0', path: '/a.txt' });
        expect(document.body.textContent).not.toContain('/a.txt');
    });

    it('leaves the keys of an input method alone', async () => {
        type('text');
        press({ key: 'Enter', ctrlKey: true, isComposing: true });
        press({ key: 'Enter', ctrlKey: true, keyCode: 229 } as KeyboardEventInit);
        await settle();
        expect(waiting('create_stash')).toHaveLength(0);
    });
});
