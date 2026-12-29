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


/**
 * The whole window with a backend that only remembers what it was asked: for what goes wrong
 * between the parts, which the tests of each part cannot see.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushSync, mount, unmount } from 'svelte';
import { readable } from 'svelte/store';

const calls = vi.hoisted(() => [] as { command: string; args: Record<string, any> }[]);
const answers = vi.hoisted(() => ({}) as Record<string, unknown>);
const heard = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());

vi.mock('@tauri-apps/api/core', () => ({
    invoke: (command: string, args: Record<string, any> = {}) => {
        calls.push({ command, args });
        return Promise.resolve(answers[command] ?? null);
    },
    convertFileSrc: (path: string) => path,
}));
vi.mock('@tauri-apps/api/event', () => ({
    listen: (event: string, handle: (event: { payload: unknown }) => void) => {
        heard.set(event, handle);
        return Promise.resolve(() => heard.delete(event));
    },
}));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () =>
        new Proxy({}, { get: () => () => Promise.resolve(() => {}) }),
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ message: vi.fn(), open: vi.fn(), save: vi.fn() }));
vi.mock('@tauri-apps/plugin-updater', () => ({ check: () => Promise.resolve(null) }));
vi.mock('@tauri-apps/plugin-process', () => ({ relaunch: vi.fn(), exit: vi.fn() }));
vi.mock('@tauri-apps/plugin-deep-link', () => ({
    onOpenUrl: () => Promise.resolve(() => {}),
    getCurrent: () => Promise.resolve(null),
}));
vi.mock('$lib/i18n', async (original) => ({
    ...(await original<typeof import('$lib/i18n')>()),
    _: readable((key: string) => key),
    locale: readable('en'),
}));

import App from '../App.svelte';

const stash = (id: string, content: string, contextId = 'default', completed = false) => ({
    id,
    content,
    contextId,
    completed,
    completedAt: completed ? '2026-01-02T00:00:00Z' : undefined,
    files: [],
    attachments: [],
    createdAt: '2026-01-01T00:00:00Z',
});
const context = (id: string, name: string) => ({
    id,
    name,
    rules: [],
    lastUsed: '2026-01-01T00:00:00Z',
});

let app: Record<string, unknown>;

/** Until nothing is left to happen, transitions and the pause of a click included. */
const settle = async (ms = 20) => {
    await new Promise((done) => setTimeout(done, ms));
    flushSync();
};
const asked = (command: string) => calls.filter((call) => call.command === command);
const card = (id: string) => document.querySelector<HTMLElement>(`[role=button][data-stash-id="${id}"]`);
const buttons = () => [...document.querySelectorAll('button')];
const button = (label: string) =>
    buttons().find((b) => b.textContent?.trim() === label || b.ariaLabel === label)!;
const rows = () => [...document.querySelectorAll<HTMLElement>('[data-row]')];
const press = (target: EventTarget, key: string, init: KeyboardEventInit = {}) => {
    target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
    flushSync();
};
const openSwitcher = () => press(window, 'p', { code: 'KeyP', ctrlKey: true });

/** Enter, as a browser has it: pressing it on a button clicks it, unless someone objects. */
function enter() {
    const target = document.activeElement!;
    const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    if (target.dispatchEvent(event) && target instanceof HTMLButtonElement) target.click();
    flushSync();
}

describe('the window', () => {
    beforeEach(async () => {
        calls.length = 0;
        Element.prototype.getAnimations ??= () => [];
        Element.prototype.animate ??= vi.fn(() => ({
            cancel: () => {},
            finished: Promise.resolve(),
        })) as never;
        vi.stubGlobal(
            'ResizeObserver',
            class {
                observe() {}
                unobserve() {}
                disconnect() {}
            },
        );
        vi.stubGlobal('matchMedia', () => ({
            matches: false,
            addEventListener: () => {},
            removeEventListener: () => {},
        }));
        Object.assign(answers, {
            get_settings: {
                autoContextDetection: false,
                activeContextId: 'default',
                shortcuts: { switch_context: 'CommandOrControl+P' },
            },
            get_contexts: [context('default', 'Default'), context('work', 'Work'), context('xeno', 'Xeno')],
            load_stashes: [
                stash('a', 'open one #red'),
                stash('b', 'done one #red', 'default', true),
                stash('c', 'done two #blue', 'default', true),
                stash('w', 'done at work', 'work', true),
            ],
            save_settings: { hasApiKey: false },
            local_key_status: 'notNeeded',
            attachment_downloads: [],
            get_context_folders: [],
            get_drafts: null,
            mark_context_used: '2026-01-03T00:00:00Z',
            get_installation_source: 'standalone',
            cloud_sync_status: { status: 'idle', message: null, code: '', appliedRemoteChanges: false, detail: null, account: null },
        });
        app = mount(App, { target: document.body });
        await vi.waitFor(() => expect(card('a')).not.toBeNull());
        await settle();
    });

    afterEach(() => {
        unmount(app);
        document.body.innerHTML = '';
        vi.unstubAllGlobals();
    });

    it('keeps an edit while another context is looked at', async () => {
        const text = [...card('a')!.querySelectorAll('p')].find((p) => p.textContent?.includes('open one'))!;
        text.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
        await settle();
        const field = () => document.querySelector<HTMLTextAreaElement>('[data-stash-id="a"] textarea');
        field()!.value = 'half a thought';
        field()!.dispatchEvent(new Event('input', { bubbles: true }));
        await settle();

        for (const name of ['Work', 'Default']) {
            openSwitcher();
            rows().find((row) => row.textContent?.includes(name))!.click();
            await settle(50);
        }
        await vi.waitFor(() => expect(field()?.value).toBe('half a thought'));
        expect(asked('update_stash')).toHaveLength(0);
    });

    it('presses the row that has the focus, not the one marked before', async () => {
        openSwitcher();
        const work = rows().find((row) => row.textContent?.includes('Work'))!;
        work.focus();
        enter();
        await settle();
        expect(asked('mark_context_used').map((call) => call.args.id)).toEqual(['work']);
    });

    it('takes the focus along with the arrows', async () => {
        openSwitcher();
        rows()[0].focus();
        press(document.activeElement!, 'ArrowDown');
        expect(document.activeElement).toBe(rows()[1]);
        enter();
        await settle();
        expect(asked('mark_context_used')).toHaveLength(1);
        expect(rows()).toHaveLength(0);
    });

    it('leaves a sort button its own Enter, and the search field picks the marked row', async () => {
        openSwitcher();
        const sort = document.querySelector<HTMLElement>('[role=document] button:has(svg.lucide-clock)')!;
        sort.focus();
        enter();
        expect(asked('mark_context_used')).toHaveLength(0);
        document.querySelector<HTMLElement>('[role=document] input')!.focus();
        press(document.activeElement!, 'ArrowDown');
        enter();
        await settle();
        expect(asked('mark_context_used')).toHaveLength(1);
    });

    // Closed with the shortcut's own key, the move was still pending, and the next context
    // picked anywhere got the stash.
    it('forgets a move that was called off', async () => {
        card('a')!.querySelector<HTMLElement>('button:has(svg.lucide-arrow-big-right-dash)')!.click();
        await settle();
        expect(rows().length).toBeGreaterThan(0);
        press(document.activeElement!, 'Escape');
        await settle();
        expect(rows()).toHaveLength(0);

        openSwitcher();
        rows().find((row) => row.textContent?.includes('Work'))!.click();
        await settle();
        expect(asked('move_stash')).toHaveLength(0);
        expect(asked('mark_context_used').map((call) => call.args.id)).toEqual(['work']);
    });

    it('clears the completed ones of the context it asked about', async () => {
        button('queue.clearCompleted').click();
        await settle();
        const confirm = buttons().filter((b) => b.textContent?.trim() === 'common.delete').at(-1)!;

        // Under the question, the context changes on its own.
        openSwitcher();
        rows().find((row) => row.textContent?.includes('Work'))?.click();
        await settle(50);
        confirm.click();
        await settle();
        expect(asked('delete_completed_stashes').map((call) => call.args)).toEqual([
            { contextId: 'default' },
        ]);
    });

    describe('with the detection on', () => {
        let visit = 0;
        /** The user is in a window of this context, having come from another one or from here. */
        const goTo = async (detectedContextId: string | null) => {
            visit += 1;
            heard.get('active-window-changed')!({
                payload: { windowTitle: `window ${visit}`, processName: 'code', detectedContextId, visit },
            });
            await settle();
        };
        const pick = async (name: string) => {
            openSwitcher();
            rows().find((row) => row.textContent?.includes(name))!.click();
            await settle();
        };
        const inUse = () => document.querySelector('header button span')!.textContent!.trim();
        const saved = () => asked('save_settings').at(-1)?.args.settings;

        const start = async (settings: Record<string, unknown> = {}) => {
            unmount(app);
            document.body.innerHTML = '';
            calls.length = 0;
            visit = 0;
            Object.assign(answers.get_settings as object, { autoContextDetection: true, ...settings });
            app = mount(App, { target: document.body });
            await vi.waitFor(() => expect(card('a')).not.toBeNull());
            await settle();
        };

        it('follows the window, and stays where it is for one without a context', async () => {
            await start();
            await goTo('work');
            expect(inUse()).toBe('Work');
            expect(saved()).toMatchObject({ activeContextId: 'work' });
            await goTo(null);
            expect(inUse()).toBe('Work');
            expect(asked('mark_context_used').map((call) => call.args.id)).toEqual(['work']);
        });

        it('is told about the window and does not keep asking', async () => {
            await start();
            await settle(1200);
            expect(asked('get_previous_app_info')).toHaveLength(1);
        });

        it('keeps a context picked by hand until the user goes to a window of one', async () => {
            await start();
            await goTo('work');
            await pick('Xeno');
            expect(inUse()).toBe('Xeno');
            expect(saved()).toMatchObject({ activeContextId: 'xeno', autoContextDetection: true });
            await goTo(null);
            expect(inUse()).toBe('Xeno');
            // The one they came from counts as well.
            await goTo('work');
            expect(inUse()).toBe('Work');
        });

        it('keeps it through a look at the settings', async () => {
            await start();
            await goTo('work');
            await pick('Xeno');
            document.querySelector<HTMLElement>('header button:has(svg.lucide-settings)')!.click();
            await settle(50);
            button('←').click();
            await settle(50);
            expect(inUse()).toBe('Xeno');
        });

        it('turns itself off after a pick if the settings say so, and starts over once on', async () => {
            await start({ keepContextDetection: false });
            await goTo('work');
            await pick('Xeno');
            expect(saved()).toMatchObject({ activeContextId: 'xeno', autoContextDetection: false });
            await goTo('work');
            expect(inUse()).toBe('Xeno');

            openSwitcher();
            document.querySelector<HTMLInputElement>('[role=document] input[type=checkbox]')!.click();
            await settle();
            expect(inUse()).toBe('Work');
        });

        it('ignores a context that is not there', async () => {
            await start();
            await goTo('gone');
            expect(inUse()).toBe('common.default');
        });
    });

    it('copies with Enter only from the card itself', async () => {
        card('a')!.focus();
        press(card('a')!, 'Enter');
        await settle();
        expect(asked('copy_stash')).toHaveLength(1);
        const inside = card('a')!.querySelector('span')!;
        press(inside, 'Enter');
        await settle();
        expect(asked('copy_stash')).toHaveLength(1);
    });
});
