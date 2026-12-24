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

import { invoke } from '@tauri-apps/api/core';
import type { LogLevel } from '../utils/log';
import type { SyncStatusUpdate } from './cloud-sync';
import type { Drafts } from '../stores/draft-keeper';
import type { IStorageService, StashItem, NewStash, StashChange, AppContext, Settings, FilePreviewData, Context, Attachment, CloudConfig, ExportSummary, ImportPreview, CloudUsage, LocalKeyStatus, E2eeStatus, E2eeEnableResult, E2eeConversionProgress, CreatedAccessKey, FileFilter, ContextFolder, FileIndex, DigestPreview, DownloadUpdate } from '../types';

import { log } from '$lib/utils/log';
export class DesktopStorageAdapter implements IStorageService {
    async createStash(stash: NewStash, invertPosition = false): Promise<StashItem> {
        return await invoke<StashItem>('create_stash', { stash, invertPosition });
    }

    async updateStash(id: string, change: StashChange): Promise<void> {
        await invoke('update_stash', { id, change });
    }

    async setStashCompleted(id: string, completed: boolean): Promise<void> {
        await invoke('set_stash_completed', { id, completed });
    }

    async moveStash(id: string, contextId: string): Promise<void> {
        await invoke('move_stash', { id, contextId });
    }

    async duplicateStash(id: string, contextId: string): Promise<StashItem> {
        return await invoke<StashItem>('duplicate_stash', { id, contextId });
    }

    async loadDrafts(): Promise<Drafts> {
        return await invoke<Drafts>('load_drafts');
    }

    async saveDrafts(drafts: Drafts): Promise<void> {
        await invoke('save_drafts', { drafts });
    }

    async saveStashOrder(ids: string[]): Promise<void> {
        await invoke('save_stash_order', { ids });
    }

    async attachFile(stashId: string, path: string): Promise<Attachment> {
        return await invoke<Attachment>('attach_file', { stashId, path });
    }

    async loadStashes(): Promise<StashItem[]> {
        return await invoke('load_stashes');
    }

    /**
     * Write a context's stashes to `destPath`.
     *
     * Rust reads the attachments from disk and compresses them, so their bytes never
     * cross IPC and the deflate work stays off the UI thread.
     */
    async exportContextArchive(
        contextId: string,
        stashIds: string[],
        includeAttachments: boolean,
        destPath: string,
    ): Promise<ExportSummary> {
        return await invoke<ExportSummary>('export_context_archive', {
            contextId,
            stashIds,
            includeAttachments,
            destPath,
        });
    }

    /** Read an archive and report what importing it would bring in. */
    async readImportArchive(path: string, contextId: string): Promise<ImportPreview> {
        return await invoke<ImportPreview>('read_import_archive', { path, contextId });
    }

    /** Write the selected stashes and their files, in one transaction. */
    async commitImport(
        contextId: string,
        stashes: StashItem[],
        token: string,
    ): Promise<number> {
        const count = await invoke<number>('commit_import', { contextId, stashes, token });
        return count;
    }

    /** Drop the files an abandoned import had extracted. */
    async discardImport(token: string): Promise<void> {
        await invoke('discard_import', { token });
    }

    /**
     * Save an asset file to the cache directory.
     * Files are organized hierarchically: cache/<contextId>/<stashId>/<filename>
     */
    /**
     * Save a file's bytes into the cache directory.
     *
     * The bytes go over IPC as a **raw body**, not as JSON. This used to be
     * `Array.from(new Uint8Array(buffer))`, which turned a pasted screenshot into a
     * multi-million-element JavaScript array and then had to `JSON.stringify` it - all
     * synchronously on the webview's main thread, which is what made pasting a large
     * image freeze the window. Metadata rides along in one URI-encoded header, because
     * a filename is arbitrary Unicode and header values are not.
     */
    async saveAsset(file: File, contextId: string | undefined, stashId: string, syntax?: string): Promise<Attachment> {
        const buffer = await file.arrayBuffer();
        const meta = encodeURIComponent(
            JSON.stringify({
                name: file.name,
                contextId: contextId ?? null,
                stashId,
                syntax: syntax ?? null,
            })
        );
        const attachment: Attachment = await invoke(
            'save_asset',
            new Uint8Array(buffer),
            { headers: { 'x-stashpad-asset': meta } }
        );
        return attachment;
    }

    async getPreviousAppInfo(): Promise<AppContext> {
        return await invoke('get_previous_app_info');
    }

    async getSmartTransferTarget(): Promise<'GUI' | 'CLI'> {
        return await invoke('get_smart_transfer_target');
    }

    async copyToClipboard(text: string): Promise<void> {
        await invoke('copy_to_clipboard', { text });
    }

    async copyStash(id: string, enhanced: boolean, invert: boolean): Promise<void> {
        await invoke('copy_stash', { id, enhanced, invert });
    }

    async startDrag(text: string, files: string[]): Promise<void> {
        await invoke('start_drag', { text, files });
    }

    async readDroppedImage(): Promise<string> {
        return await invoke('read_dropped_image');
    }

    async getGlobalShortcutError(): Promise<unknown | null> {
        return await invoke('global_shortcut_error');
    }

    /**
     * Import an asset from an external file path into the cache directory.
     * Files are organized hierarchically: cache/<contextId>/<stashId>/<filename>
     */
    async saveAssetFromPath(path: string, contextId: string | undefined, stashId: string, syntax?: string): Promise<Attachment> {
        const attachment: Attachment = await invoke('save_asset_from_path', {
            path,
            contextId: contextId ?? null,
            stashId,
            syntax: syntax ?? null
        });
        return attachment;
    }

    /**
     * Delete an attachment: its row, and its file once nothing else references it.
     *
     * The id is what identifies the row - deleting by path used to take out every row
     * sharing that path, and two attachments of one name shared one. The path comes along
     * because the backend checks it lies inside the cache directory before unlinking.
     *
     * @param id - The attachment id; empty for one that was never written to the database
     * @param path - Absolute path to the file to delete
     */
    async deleteAsset(id: string, path: string): Promise<void> {
        await invoke('delete_asset', { id, path });
    }

    /**
     * Reads a file and returns preview data based on its type.
     * Images return base64 data URI, videos return file path, text returns content.
     * @param path - Absolute path to the file
     * @returns Preview data including file type, content, and metadata
     */
    async readFileForPreview(path: string): Promise<FilePreviewData> {
        return await invoke('read_file_for_preview', { path });
    }

    async getSettings(): Promise<Settings> {
        return await invoke('get_settings');
    }

    async saveSettings(settings: Settings): Promise<{ hasApiKey: boolean }> {
        return await invoke('save_settings', { settings });
    }

    async removeApiKey(): Promise<void> {
        await invoke('remove_api_key');
    }

    async saveVideoVolume(volume: number, muted: boolean): Promise<void> {
        await invoke('save_video_volume', { volume, muted });
    }

    async showInFolder(path: string): Promise<void> {
        await invoke('show_in_folder', { path });
    }

    async readClipboardText(): Promise<string> {
        return await invoke<string>('read_clipboard_text');
    }

    async getInstallationSource(): Promise<string> {
        return await invoke<string>('get_installation_source');
    }

    async deleteStash(id: string): Promise<void> {
        await invoke('delete_stash', { id });
    }

    async completeOpenStashes(contextId: string): Promise<void> {
        await invoke('complete_open_stashes', { contextId });
    }

    async deleteCompletedStashes(contextId?: string): Promise<void> {
        await invoke('delete_completed_stashes', { contextId });
    }

    /** @returns how many stashes were removed. */
    async triggerAutoCleanup(): Promise<number> {
        const removed = await invoke<number>('trigger_auto_cleanup');
        return removed;
    }

    async isWindows10(): Promise<boolean> {
        return await invoke('is_windows_10');
    }

    async getContexts(): Promise<Context[]> {
        return await invoke('get_contexts');
    }

    async createContext(name: string): Promise<Context> {
        return await invoke<Context>('create_context', { name });
    }

    async updateContext({ id, name, description, rules }: Context): Promise<void> {
        await invoke('update_context', { id, change: { name, description, rules } });
    }

    async markContextUsed(id: string): Promise<string> {
        return await invoke<string>('mark_context_used', { id });
    }

    async deleteContext(id: string): Promise<void> {
        await invoke('delete_context', { id });
    }

    async setAutostart(enabled: boolean): Promise<void> {
        return await invoke('set_autostart', { enabled });
    }

    async getAutostartEnabled(): Promise<boolean> {
        return await invoke('get_autostart_enabled');
    }

    /**
     * Forward a line from the frontend logger to the Rust logger.
     *
     * The webview console is discarded in a release build, so without this nothing the
     * frontend logs leaves a trace on disk.
     */
    async logFrontend(level: LogLevel, message: string): Promise<void> {
        return await invoke('log_frontend', { level, message });
    }

    async exchangeLinkCodeApi(token: string, deviceId?: string): Promise<CloudConfig> {
        return await invoke('exchange_link_code_api', { token, deviceId });
    }

    /** Start syncing, once the caller is listening for what it reports. */
    async startCloudSync(legacyDeviceId?: string): Promise<void> {
        await invoke('cloud_sync_start', { legacyDeviceId });
    }

    async cloudSyncStatus(): Promise<SyncStatusUpdate> {
        return await invoke<SyncStatusUpdate>('cloud_sync_status');
    }

    async cloudSyncNow(): Promise<boolean> {
        return await invoke<boolean>('cloud_sync_now');
    }

    async cloudSyncAuthenticated(): Promise<void> {
        await invoke('cloud_sync_authenticated');
    }

    /** What this account is storing in the cloud. Fetched on demand, never cached. */
    async fetchCloudUsage(): Promise<CloudUsage> {
        return await invoke<CloudUsage>('fetch_cloud_usage');
    }

    async fetchCloudAccount(): Promise<CloudConfig> {
        return await invoke('fetch_cloud_account');
    }

    /**
     * Checks if the app has macOS Screen Recording permission.
     * Returns true on non-macOS platforms where this permission is not needed.
     */
    async checkScreenRecordingPermission(): Promise<boolean> {
        return await invoke('check_screen_recording_permission');
    }

    /**
     * Opens macOS System Settings to the Screen Recording permission pane.
     * No-op on non-macOS platforms.
     */
    async openMacosScreenRecordingSettings(): Promise<void> {
        await invoke('open_macos_screen_recording_settings');
    }

    // Apple Intelligence
    async checkAppleIntelligenceAvailable(): Promise<boolean> {
        try {
            return await invoke<boolean>('check_apple_intelligence_available');
        } catch (e) {
            log.error('Failed to check Apple Intelligence availability:', e);
            return false;
        }
    }

    async appleIntelligenceEnhance(content: string, systemPrompt: string): Promise<string> {
        return invoke<string>('apple_intelligence_enhance', { content, systemPrompt });
    }

    async aiEnhance(systemPrompt: string, userContent: string): Promise<string> {
        return invoke<string>('ai_enhance', { systemPrompt, userContent });
    }

    async aiTestConnection(test: { endpoint: string; model: string; apiKey: string }): Promise<void> {
        await invoke('ai_test_connection', { test });
    }

    async getContextFolders(): Promise<ContextFolder[]> {
        return await invoke('get_context_folders');
    }

    async pickContextFolder(contextId: string, title: string): Promise<ContextFolder | null> {
        return await invoke('pick_context_folder', { contextId, title });
    }

    async unlinkContextFolder(contextId: string): Promise<void> {
        await invoke('unlink_context_folder', { contextId });
    }

    async clearContextFolders(): Promise<void> {
        await invoke('clear_context_folders');
    }

    async previewContextDigest(contextId: string): Promise<DigestPreview> {
        return await invoke('preview_context_digest', { contextId });
    }

    async suggestContextDescription(contextId: string): Promise<string> {
        return await invoke('ai_suggest_description', { contextId });
    }

    async previewContextFile(contextId: string, path: string): Promise<FilePreviewData> {
        return await invoke('preview_context_file', { contextId, path });
    }

    async listContextFiles(contextId: string, refresh: boolean): Promise<FileIndex> {
        return await invoke('list_context_files', { contextId, refresh });
    }

    async pickFiles(title: string, multiple: boolean, filters?: FileFilter[]): Promise<string[]> {
        return await invoke('pick_files', { title, multiple, filters: filters ?? null });
    }

    async pickSavePath(title: string, defaultName: string, filters?: FileFilter[]): Promise<string | null> {
        return await invoke('pick_save_path', { title, defaultName, filters: filters ?? null });
    }

    async readHandedOverFile(path: string): Promise<Uint8Array<ArrayBuffer>> {
        const bytes = await invoke<ArrayBuffer>('read_handed_over_file', { path });
        return new Uint8Array(bytes);
    }

    async fileSize(path: string): Promise<number | null> {
        return await invoke('file_size', { path });
    }

    async getSystemPrompt(): Promise<string> {
        return await invoke('get_system_prompt');
    }

    async getSystemPromptPath(): Promise<string> {
        return await invoke('get_system_prompt_path_str');
    }

    async checkSystemPromptExists(): Promise<boolean> {
        return await invoke('check_system_prompt_exists');
    }

    async createSystemPromptFile(): Promise<void> {
        return await invoke('create_system_prompt_file');
    }

    async createPromptFile(): Promise<void> {
        return await this.createSystemPromptFile();
    }

    async openSystemPromptFile(): Promise<void> {
        return await invoke('open_system_prompt_file');
    }

    async getDeviceId(migrateFrom?: string): Promise<string> {
        return await invoke('get_device_id', { migrateFrom });
    }

    async attachmentDownloads(): Promise<DownloadUpdate[]> {
        return await invoke('attachment_downloads');
    }

    async requestAttachment(id: string): Promise<string> {
        return await invoke('request_attachment', { id });
    }

    /** Sign out of the cloud and erase the stored JWT from the OS keychain. */
    async cloudLogout(): Promise<void> {
        await invoke('cloud_logout');
    }

    async localKeyStatus(): Promise<LocalKeyStatus> {
        return await invoke('local_key_status');
    }

    async localKeyIsRemembered(): Promise<boolean> {
        return await invoke('local_key_is_remembered');
    }

    async unlockLocalKey(passphrase: string): Promise<boolean> {
        return await invoke('unlock_local_key', { passphrase });
    }

    async setLocalPassphrase(passphrase: string, remember: boolean): Promise<void> {
        await invoke('set_local_passphrase', { passphrase, remember });
    }

    async setLocalKeyRemembered(remember: boolean): Promise<void> {
        await invoke('set_local_key_remembered', { remember });
    }

    async declineLocalKey(): Promise<void> {
        await invoke('decline_local_key');
    }

    async forgetLocalPassphrase(): Promise<void> {
        await invoke('forget_local_passphrase');
    }

    async e2eeStatus(): Promise<E2eeStatus> {
        return await invoke('e2ee_status');
    }

    async e2eeRegisterDevice(): Promise<string> {
        return await invoke('e2ee_register_device');
    }

    async e2eeEnable(): Promise<E2eeEnableResult> {
        return await invoke('e2ee_enable');
    }

    async e2eeReissueRecovery(): Promise<string> {
        return await invoke('e2ee_reissue_recovery');
    }

    async e2eeApproveDevice(deviceId: string, expectedFingerprint: string): Promise<void> {
        await invoke('e2ee_approve_device', { deviceId, expectedFingerprint });
    }

    async e2eeRecover(code: string): Promise<void> {
        await invoke('e2ee_recover', { code });
    }

    async e2eeAcknowledgeRecovery(): Promise<void> {
        await invoke('e2ee_acknowledge_recovery');
    }

    async e2eeStartConversion(): Promise<number> {
        return await invoke('e2ee_start_conversion');
    }

    async e2eeConversionProgress(): Promise<E2eeConversionProgress> {
        return await invoke<E2eeConversionProgress>('e2ee_conversion_progress');
    }

    async e2eeSeal(): Promise<void> {
        await invoke('e2ee_seal');
    }

    async e2eeCreateAccessKey(
        name: string,
        scope: 'read' | 'readwrite',
        expiresInDays?: number,
    ): Promise<CreatedAccessKey> {
        return await invoke('e2ee_create_access_key', { name, scope, expiresInDays });
    }
}

