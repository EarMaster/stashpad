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


import { afterEach, describe, expect, it, vi } from 'vitest';
import { isHeldWith, isUsableShortcut, matchesShortcut, shortcutFromEvent } from '../shortcut';

const press = (key: string, code = '', held: KeyboardEventInit = {}) =>
    new KeyboardEvent('keydown', { key, code, ...held });
const ctrl = { ctrlKey: true };

describe('shortcuts', () => {
    afterEach(() => vi.unstubAllGlobals());

    it.each([
        [press('p', 'KeyP', ctrl), 'CommandOrControl+P'],
        [press('P', 'KeyP', { ctrlKey: true, shiftKey: true }), 'CommandOrControl+Shift+P'],
        [press('ArrowUp', 'ArrowUp', { altKey: true }), 'Alt+Up'],
        [press(' ', 'Space', ctrl), 'CommandOrControl+Space'],
        [press('k', 'KeyK', { metaKey: true }), 'Super+K'],
        [press('!', 'Digit1', { ctrlKey: true, shiftKey: true }), 'CommandOrControl+Shift+1'],
        [press('5', 'Numpad5', ctrl), 'CommandOrControl+Numpad5'],
        [press('z', 'KeyY', ctrl), 'CommandOrControl+Z'],
        [press('F6', 'F6'), 'F6'],
    ])('writes and recognises %#', (event, expected) => {
        expect(shortcutFromEvent(event)).toBe(expected);
        expect(matchesShortcut(event, expected)).toBe(true);
    });

    it('is nothing while only modifiers are held', () => {
        expect(shortcutFromEvent(press('Control', 'ControlLeft', ctrl))).toBeNull();
    });

    it('wants exactly its modifiers', () => {
        expect(matchesShortcut(press('p', 'KeyP'), 'CommandOrControl+P')).toBe(false);
        expect(
            matchesShortcut(press('P', 'KeyP', { ctrlKey: true, shiftKey: true }), 'CommandOrControl+P'),
        ).toBe(false);
        expect(matchesShortcut(press('p', 'KeyP', ctrl), 'Alt+P')).toBe(false);
    });

    it('goes on recognising what was recorded before', () => {
        const event = press('!', 'Digit1', { ctrlKey: true, shiftKey: true });
        expect(matchesShortcut(event, 'CommandOrControl+Shift+!')).toBe(true);
    });

    it('leaves typing alone', () => {
        for (const no of ['A', 'Shift+A', 'Space', 'Enter', 'Up', 'Shift+1']) {
            expect(isUsableShortcut(no), no).toBe(false);
        }
        for (const yes of ['F6', 'Shift+F12', 'CommandOrControl+A', 'Alt+Up', 'Super+Shift+K']) {
            expect(isUsableShortcut(yes), yes).toBe(true);
        }
    });

    it('knows the key it is held with', () => {
        expect(isHeldWith(press('Control'), 'CommandOrControl+Shift+P')).toBe(true);
        expect(isHeldWith(press('Shift'), 'CommandOrControl+Shift+P')).toBe(false);
        expect(isHeldWith(press('Meta'), 'CommandOrControl+P')).toBe(false);
    });

    it('takes Cmd for Ctrl on a Mac', () => {
        vi.stubGlobal('navigator', { platform: 'MacIntel' });
        expect(shortcutFromEvent(press('p', 'KeyP', { metaKey: true }))).toBe('CommandOrControl+P');
        expect(shortcutFromEvent(press('p', 'KeyP', ctrl))).toBe('Control+P');
        expect(shortcutFromEvent(press('Dead', 'KeyN', { altKey: true }))).toBe('Alt+N');
        expect(isHeldWith(press('Meta'), 'CommandOrControl+P')).toBe(true);
    });
});
