// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2025 Nico Wiedemann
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
import { listen } from '@tauri-apps/api/event';
import { CloudSyncService, type SyncStatusUpdate } from '../cloud-sync';
import { attachmentSync } from '$lib/stores/attachment-sync.svelte';
import type { IStorageService } from '../../types';

// What syncing does is decided and tested in Rust, in `src-tauri/src/sync_engine.rs`.

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const idle: SyncStatusUpdate = {
    status: 'idle',
    message: null,
    code: '',
    appliedRemoteChanges: false,
    detail: null,
    account: null,
};

describe('CloudSyncService', () => {
    let handlers: Map<string, (event: { payload: unknown }) => void>;
    let stop: ReturnType<typeof vi.fn>;
    let order: string[];
    let adapter: IStorageService;

    beforeEach(() => {
        localStorage.clear();
        handlers = new Map();
        stop = vi.fn();
        order = [];
        vi.mocked(listen).mockImplementation(async (event, handler) => {
            order.push(`listen ${event}`);
            handlers.set(event, handler as (event: { payload: unknown }) => void);
            return stop as unknown as () => void;
        });
        adapter = {
            cloudSyncStatus: vi.fn().mockResolvedValue(idle),
            attachmentDownloads: vi.fn().mockResolvedValue([]),
            startCloudSync: vi.fn().mockImplementation(async () => {
                order.push('start');
            }),
        } as unknown as IStorageService;
    });

    it('listens before it has the backend start', async () => {
        // The first sync says once that there are new stashes to load.
        await new CloudSyncService(adapter).start();
        expect(order.at(-1)).toBe('start');
        expect(order).toHaveLength(3);
    });

    it('hands over the device id an old installation still keeps here', async () => {
        localStorage.setItem('stashpad_device_id', 'device-a');
        await new CloudSyncService(adapter).start();
        expect(adapter.startCloudSync).toHaveBeenCalledWith('device-a');
    });

    it('passes on what the backend reports', async () => {
        const service = new CloudSyncService(adapter);
        const seen: SyncStatusUpdate[] = [];
        service.addListener((update) => seen.push(update));
        await service.start();

        const update = { ...idle, status: 'success' as const, appliedRemoteChanges: true };
        handlers.get('cloud:sync-status')?.({ payload: update });
        expect(seen).toEqual([idle, update]);
    });

    it('shows where attachment downloads are at, from before it listened and after', async () => {
        vi.mocked(adapter.attachmentDownloads).mockResolvedValue([
            { id: 'a1', state: 'error', path: null },
        ]);
        await new CloudSyncService(adapter).start();
        expect(attachmentSync.state('a1')).toBe('error');
        expect(attachmentSync.pathFor('a1', '')).toBe('');

        const update = { id: 'a1', state: 'ready', path: '/cache/a.png' };
        handlers.get('attachment:download')?.({ payload: update });
        expect(attachmentSync.state('a1')).toBe('ready');
        expect(attachmentSync.pathFor('a1', '')).toBe('/cache/a.png');
        expect(attachmentSync.pathFor('a2', '/cache/b.png')).toBe('/cache/b.png');
    });

    it('does not start for an app that has gone in the meantime', async () => {
        const service = new CloudSyncService(adapter);
        const starting = service.start();
        service.dispose();
        await starting;
        expect(adapter.startCloudSync).not.toHaveBeenCalled();
        expect(stop).toHaveBeenCalledTimes(2);
    });
});
