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
import type { StashItem } from '../../types';
import { EditDrafts } from '../edit-drafts.svelte';

const stash = (id: string) => ({ id, content: 'saved', attachments: [] }) as unknown as StashItem;

describe('EditDrafts', () => {
    it('has changes only once something was changed', () => {
        const drafts = new EditDrafts();
        drafts.start(stash('a'));
        expect(drafts.hasChanges()).toBe(false);
        drafts.get('a')!.content = 'typed';
        expect(drafts.hasChanges()).toBe(true);
        drafts.end('a');
        expect(drafts.hasChanges()).toBe(false);
    });

    it('counts files that were added or taken out as changes', () => {
        const drafts = new EditDrafts();
        drafts.start(stash('a'));
        drafts.get('a')!.removed = ['file'];
        expect(drafts.hasChanges()).toBe(true);
    });

    it('drops the edit of a stash that no longer exists', () => {
        const drafts = new EditDrafts();
        drafts.start(stash('a'));
        drafts.start(stash('b'));
        drafts.keepOnly([stash('b')]);
        expect(drafts.get('a')).toBeUndefined();
        expect(drafts.get('b')).toBeDefined();
    });

    it('takes up only the edits that had changed something', () => {
        const before = new EditDrafts();
        before.start(stash('a'));
        before.start(stash('b'));
        before.get('a')!.content = 'typed';

        const after = new EditDrafts();
        after.restore(JSON.parse(JSON.stringify(before.changed())));
        expect(after.get('a')!.content).toBe('typed');
        expect(after.get('a')!.original).toBe('saved');
        expect(after.get('b')).toBeUndefined();
        after.get('a')!.content = 'saved';
        expect(after.hasChanges()).toBe(false);
    });

    it('hands back the added files when everything is discarded', () => {
        const drafts = new EditDrafts();
        drafts.start(stash('a'));
        drafts.get('a')!.added = [{ id: 'f', filePath: '/f' }];
        expect(drafts.discardAll()).toEqual([{ id: 'f', filePath: '/f' }]);
        expect(drafts.hasChanges()).toBe(false);
    });
});
