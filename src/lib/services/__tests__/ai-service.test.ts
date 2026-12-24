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


import { describe, expect, it } from 'vitest';
import { withoutInventedTags } from '../ai-service.svelte';

describe('withoutInventedTags', () => {
    it('takes away the line of tags a model adds', () => {
        expect(withoutInventedTags('Better text\n\nTags: #a #b\n', 'text')).toBe('Better text');
        expect(withoutInventedTags('Better text\n#Tags: a', 'text')).toBe('Better text');
    });

    // It took the first line that began like that, and left the invented one.
    it('leaves one that is part of the text', () => {
        const file = '---\ntags: [a, b]\n---\nText';
        expect(withoutInventedTags(file, 'Text')).toBe(file);
        expect(withoutInventedTags(`${file}\nTags: x`, 'Text')).toBe(file);
        expect(withoutInventedTags('Text\ntags: [a]', 'Text\ntags: [a]')).toBe('Text\ntags: [a]');
        expect(withoutInventedTags('Text\nTags: #a', 'Text #a')).toBe('Text\nTags: #a');
    });
});
