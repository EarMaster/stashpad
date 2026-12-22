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

/**
 * The interface's side of cloud sync: what it shows, and the two things it may ask for.
 *
 * When to sync, what to send and which copy wins is decided in Rust - see
 * `src-tauri/src/sync_engine.rs`. This only passes on what it reports.
 */

import type { CloudConfig, DownloadUpdate, IStorageService } from '../types';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { attachmentSync } from '../stores/attachment-sync.svelte';
import { errorText } from "$lib/errors";
import { log } from '$lib/utils/log';

/** Sync status for UI feedback */
export type SyncStatus = 'idle' | 'syncing' | 'success' | 'error' | 'auth-error';

/**
 * A translatable explanation of a status, for the cases where the raw `message` is a
 * technical string no user should have to read. The backend names a key and supplies the
 * values, and the component translates it.
 */
export interface SyncStatusDetail {
    key: string;
    values?: Record<string, string | number>;
}

/** The parts of the cloud config that only the backend writes; `null` where unset. */
export type SyncAccount = {
    [K in
        | 'lastSyncAt'
        | 'subscriptionTier'
        | 'subscriptionStatus'
        | 'subscriptionPeriodEnd'
        | 'enterpriseOwnerId']: NonNullable<CloudConfig[K]> | null;
};

/** What the backend reports, as `StatusUpdate` in `sync_engine.rs`. */
export interface SyncStatusUpdate {
    status: SyncStatus;
    message: string | null;
    /** Looked up as `errors.<code>`; empty for most. */
    code: string;
    /**
     * Whether the sync wrote remote data into the local database. Reloading the whole stash
     * list is far too expensive to do after a sync that pulled nothing - and most do not.
     */
    appliedRemoteChanges: boolean;
    detail: SyncStatusDetail | null;
    account: SyncAccount | null;
}

/** A status with its message ready to show. */
export type SyncListener = (update: SyncStatusUpdate) => void;

/**
 * Where the device id used to live, and still does on installs that predate the move.
 *
 * Read once so an existing installation can hand its id to the backend, then left in
 * place: it costs nothing, and clearing it would hand a fresh identity to anyone who
 * rolls back to a build that still reads from here.
 */
const LEGACY_DEVICE_ID_KEY = 'stashpad_device_id';

/**
 * Get or create the identifier this installation is known by on the server.
 *
 * Sent when a link code is exchanged, so the server can tie the token it issues to this
 * installation, which is what lets the account page revoke this one instance without
 * touching the others. Syncing must agree on the value; both get it from the backend, which
 * keeps it in a file. It used to be made up here and kept in `localStorage`, and every reset
 * of the webview's profile then listed the same machine once more.
 */
export async function getOrCreateDeviceId(adapter: IStorageService): Promise<string> {
    const legacy = localStorage.getItem(LEGACY_DEVICE_ID_KEY) ?? undefined;

    try {
        return await adapter.getDeviceId(legacy);
    } catch (e) {
        // Linking must not stop because a file could not be read. Falling back to the old
        // behaviour is no worse than what this installation had before.
        log.error('[CloudSync] Failed to read the stored device id:', e);
        if (legacy) return legacy;

        const generated = crypto.randomUUID();
        localStorage.setItem(LEGACY_DEVICE_ID_KEY, generated);
        return generated;
    }
}

export class CloudSyncService {
    private listeners = new Set<SyncListener>();
    private unlisten: UnlistenFn[] = [];
    private disposed = false;

    constructor(private adapter: IStorageService) {}

    /**
     * Listen, then have the backend start syncing.
     *
     * In that order: the first sync may bring in stashes the queue has just been loaded
     * without, and the event saying so is only sent once.
     */
    async start(): Promise<void> {
        await this.subscribe<SyncStatusUpdate>('cloud:sync-status', (update) =>
            this.report(update),
        );
        await this.subscribe<DownloadUpdate>('attachment:download', (update) =>
            attachmentSync.apply(update),
        );
        if (this.disposed) return;

        try {
            // A webview that was reloaded starts out blank, whatever the backend is at.
            this.report(await this.adapter.cloudSyncStatus());
            (await this.adapter.attachmentDownloads()).forEach((d) => attachmentSync.apply(d));
            await this.adapter.startCloudSync(
                localStorage.getItem(LEGACY_DEVICE_ID_KEY) ?? undefined,
            );
        } catch (e) {
            log.error('[CloudSync] Could not start:', e);
        }
    }

    /** Sync now, because the user asked for it. */
    async sync(): Promise<void> {
        await this.adapter.cloudSyncNow();
    }

    /** Call after the account was linked or unlinked, so sync follows without a restart. */
    async authenticated(): Promise<void> {
        await this.adapter.cloudSyncAuthenticated();
    }

    addListener(listener: SyncListener): () => void {
        this.listeners.add(listener);
        return () => this.listeners.delete(listener);
    }

    dispose(): void {
        this.disposed = true;
        this.unlisten.forEach((stop) => stop());
        this.unlisten = [];
        this.listeners.clear();
    }

    private async subscribe<T>(event: string, handle: (payload: T) => void): Promise<void> {
        const stop = await listen<T>(event, ({ payload }) => handle(payload));
        // Registering is async, so this can finish after the app has already let go of it.
        if (this.disposed) stop();
        else this.unlisten.push(stop);
    }

    private report(update: SyncStatusUpdate): void {
        const { code, message } = update;
        const shown = code ? errorText({ code, message: message ?? '' }) : message;
        this.listeners.forEach((listener) => listener({ ...update, message: shown }));
    }
}
