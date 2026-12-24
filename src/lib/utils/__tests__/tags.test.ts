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

import { describe, it, expect } from 'vitest';
import { extractTagsAndColors, findInText, tagBeingTyped, withoutCode, withoutTags } from '../tags';

const inOrder = (text: string) =>
    findInText(withoutCode(text)).filter((t) => !t.isColor).map((t) => t.text);

describe('tags', () => {
    // The same examples as in `src-tauri/src/content.rs`, which strips them when copying.
    it.each([
        ['#bug at the start, (#ui) and #two-part', ['#bug', '#ui', '#two-part']],
        ['#größe #Übersicht #标签', ['#größe', '#Übersicht', '#标签']],
        ['colours #fff #A1B2C3 #a1b2c3d4 but #ffff', ['#ffff']],
        ['https://x.test/a#part https://x.test/#part [top](#top) &#39;', []],
        ['a#b C# # x', []],
        ['`#code` and\n```c\n#include <x>\n```\n#real', ['#real']],
    ])('finds the tags in %j', (text, expected) => {
        expect(inOrder(text)).toEqual(expected);
    });

    it('lists each once and keeps colors apart', () => {
        expect(extractTagsAndColors('#b #a #b #fff #fff')).toEqual({
            tags: ['#a', '#b'],
            colors: ['#fff'],
        });
    });

    it('takes out tags, not colors or code', () => {
        expect(withoutTags('#größe of `#x` in #fff')).toBe(' of `#x` in #fff');
    });

    it('sees the tag being typed', () => {
        expect(tagBeingTyped('see #grö')).toEqual({ start: 4, text: '#grö' });
        expect(tagBeingTyped('see #')).toEqual({ start: 4, text: '#' });
        for (const text of ['C#', 'https://x.test/a#pa', 'x/#part', '&#3', '[top](#to']) {
            expect(tagBeingTyped(text), text).toBeNull();
        }
        expect(tagBeingTyped('(#ui')).toEqual({ start: 1, text: '#ui' });
        expect(tagBeingTyped('#done ')).toBeNull();
    });
});
