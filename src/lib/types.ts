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

import type { LogLevel } from './utils/log';
import type { SyncStatusUpdate } from './services/cloud-sync';
import type { Drafts } from './stores/draft-keeper';

export interface Attachment {
    id: string;
    stashId: string;
    filePath: string;
    fileName: string;
    fileSize: number;
    mimeType?: string;
    syntax?: string;
    createdAt: string;
}

export interface StashItem {
    id: string;
    content: string;
    /** AI-enhanced version of the content (if generated) */
    enhancedContent?: string;
    attachments: Attachment[];
    files?: string[]; // Deprecated, kept for backward compatibility during migration
    createdAt: string;
    /** Every stash belongs to a context; "default" holds the ones with no other place. */
    contextId: string;
    completed?: boolean;
    completedAt?: string; // ISO Date string
    updatedAt?: string | number; // ISO Date string (string) or Unix timestamp (number)
    isDndShadowItem?: boolean; // Added by svelte-dnd-action during drag operations
    deleted?: boolean;
}

/** A stash as the editor hands it over. The id is the one its files were saved under. */
export type NewStash = Pick<StashItem, 'id' | 'contextId' | 'content' | 'attachments'>;

/** What an edit changes. What is absent stays as it is. */
export interface StashChange {
    content?: string;
    /** Empty removes the AI's version. */
    enhancedContent?: string;
    /** Ids of attachments to take off the stash. */
    removedAttachments?: string[];
    /** Files saved with `saveAsset` during the edit. They join the stash only here. */
    addedAttachments?: Attachment[];
}

export interface AppContext {
    windowTitle: string;
    processName: string;
    detectedContextId?: string | null;
    /** Goes up with every report. 0 as long as there was none. */
    visit: number;
}

export interface ContextRule {
    ruleType: 'process' | 'title';
    value: string;
    matchType: 'contains' | 'exact';
    matchCase?: boolean;
    useRegex?: boolean;
}

export interface Context {
    id: string;
    name: string;
    /** Optional description for AI context (tech stack, project info) */
    description?: string;
    rules: ContextRule[];
    lastUsed?: string;
    updatedAt?: string | number;
    deleted?: boolean;
}

/** Configuration for an OpenAI-compatible API provider preset */
export interface AIProviderPreset {
    id: string;
    name: string;
    endpoint: string;
    defaultModel: string;
}

/** User's AI configuration for prompt enhancement */
export interface AIConfig {
    enabled: boolean;
    endpoint: string;
    apiKey: string;
    model: string;
    /** Which preset was used, if any */
    presetId?: string;
    /** Whether a key is saved. The backend never sends the key itself: it makes the
     *  provider requests, so `apiKey` only ever holds what was just typed. */
    hasApiKey?: boolean;
}

/** Configuration for Stashpad Cloud sync */
export interface CloudConfig {
    enabled: boolean;
    /** The root API endpoint for the cloud service */
    endpoint: string;
    /** The authenticated user's ID on the cloud service */
    userId?: string;
    /** The authenticated user's email on the cloud service */
    email?: string;
    /** The JWT token for authentication (stored in memory/secure storage) - No longer available in Frontend */
    accessToken?: never;
    /** Subscription tier: 'pro' */
    subscriptionTier?: string;
    /** Subscription status: 'active', 'canceled', etc. */
    subscriptionStatus?: string;
    /** When the current billing period ends */
    subscriptionPeriodEnd?: string;
    /** Enterprise owner ID if part of a team */
    enterpriseOwnerId?: string | null;
    /** Last sync timestamp */
    lastSyncAt?: string;
}

export interface Settings {
    autoContextDetection: boolean;
    /** Whether the detection stays on when a context is picked by hand. On unless it says no. */
    keepContextDetection?: boolean;
    visualEffectsEnabled?: boolean;
    // contexts moved to separate store
    activeContextId?: string | null;
    shortcuts: Record<string, string>;
    /** Locale preference: 'auto' for automatic detection or a specific locale code */
    locale?: 'auto' | string;
    /** Where to put new stashes and newly completed stashes */
    newStashPosition?: 'top' | 'bottom';
    theme?: 'light' | 'dark' | 'system';
    /** Scale of the UI: 1-5, default 3 */
    uiScale?: number;
    videoVolume?: number;
    videoMuted?: boolean;
    /** Strip #tags when copying to clipboard */
    stripTagsOnCopy?: boolean;
    /** Strategy for automatically clearing completed stashes */
    clearCompletedStrategy?: 'never' | 'on-close' | 'after-n-days';
    /** Number of days to keep completed stashes (if strategy is after-n-days) */
    clearCompletedDays?: number;
    /** Number of bytes of pasted text before it becomes an attachment. 0 = ask user, default 500 */
    pasteAsAttachmentThreshold?: number;
    /** Last used timestamp for the default context */
    defaultContextLastUsed?: string;
    /** Launch Stashpad automatically on system startup */
    autostart?: boolean;
    /** AI configuration for prompt enhancement */
    aiConfig?: AIConfig;
    resizeImages?: boolean;
    /** Cloud configuration for synchronization */
    cloudConfig?: CloudConfig;
    /** When the updater last completed a check, epoch milliseconds */
    lastUpdateCheckAt?: number;
    /** Newest version the updater has seen, used to restore the header notice on launch */
    latestKnownUpdateVersion?: string;
    /** Version the user chose to skip; the notice returns for anything newer */
    dismissedUpdateVersion?: string;
    /** "Remind me later": epoch milliseconds before which the notice stays hidden */
    updateRemindAfter?: number;
    /** Whether the periodic background update check runs at all */
    autoUpdateChecks?: boolean;
}

/** A file type a dialog offers. */
export interface FileFilter {
    name: string;
    extensions: string[];
}

/** Where an attachment's download is at, as `DownloadUpdate` in `downloads.rs`. */
export interface DownloadUpdate {
    id: string;
    state: 'queued' | 'downloading' | 'error' | 'ready';
    /** Where the file is, once it is `ready`. */
    path: string | null;
}

export interface IStorageService {
    /** `invertPosition` puts it at the end of the queue that the settings do not name. */
    createStash(stash: NewStash, invertPosition?: boolean): Promise<StashItem>;
    updateStash(id: string, change: StashChange): Promise<void>;
    setStashCompleted(id: string, completed: boolean): Promise<void>;
    /** File a stash under another context. */
    moveStash(id: string, contextId: string): Promise<void>;
    /**
     * Copy a stash into a context, with files of its own. Waits for the ones that are still
     * in the cloud.
     */
    duplicateStash(id: string, contextId: string): Promise<StashItem>;
    /** Store the order of the queue: stash ids, first to last. */
    saveStashOrder(ids: string[]): Promise<void>;
    /** Add a dropped or picked file to a stash in the queue. */
    attachFile(stashId: string, path: string): Promise<Attachment>;
    loadStashes(): Promise<StashItem[]>;
    /** What was in the editors when the app ended, without the files that are gone since. */
    loadDrafts(): Promise<Drafts>;
    /** Keep what is in the editors on this device, in place of what was kept before. */
    saveDrafts(drafts: Drafts): Promise<void>;
    /**
     * Save an asset file to the cache directory.
     * Files are stored in a hierarchical structure: cache/<contextId>/<stashId>/<filename>
     * @param file - The file to save
     * @param contextId - The context ID for folder organization
     * @param stashId - The stash ID for folder organization
     * @param syntax - Optional detected syntax/language
     * @returns The saved attachment metadata
     */
    saveAsset(file: File, contextId: string | undefined, stashId: string, syntax?: string): Promise<Attachment>;
    /** The last window in front that was not ours. Later ones come as `active-window-changed`. */
    getPreviousAppInfo(): Promise<AppContext>;
    getSmartTransferTarget(): Promise<'GUI' | 'CLI'>;
    copyToClipboard(text: string): Promise<void>;
    /**
     * Copy a stash for pasting into an AI tool, with what it links to and where its files
     * are. `enhanced` takes the AI's version, if there is one; `invert` does the opposite of
     * what the settings say about keeping tags.
     */
    copyStash(id: string, enhanced: boolean, invert: boolean): Promise<void>;
    startDrag(text: string, files: string[]): Promise<void>;
    /**
     * Import an asset from an external file path into the cache directory.
     * Files are stored in a hierarchical structure: cache/<contextId>/<stashId>/<filename>
     * @param path - The source file path
     * @param contextId - The context ID for folder organization
     * @param stashId - The stash ID for folder organization
     * @param syntax - Optional detected syntax/language
     * @returns The saved attachment metadata
     */
    saveAssetFromPath(path: string, contextId: string | undefined, stashId: string, syntax?: string): Promise<Attachment>;
    /**
     * Turn the image in a browser drop - one that arrived with no file paths - into a
     * scratch file, and return its path for the same handling as a dropped file.
     */
    readDroppedImage(): Promise<string>;
    /**
     * Why the show/hide shortcut is not active, as a backend error for `errorText`, or null
     * when it is registered or none is set.
     */
    getGlobalShortcutError(): Promise<unknown | null>;
    /**
     * Delete an attachment: its row, and its file once no other row references it.
     * @param id - The attachment id; empty for one never written to the database
     * @param path - Absolute path to the file, which must lie inside the cache directory
     */
    deleteAsset(id: string, path: string): Promise<void>;
    readFileForPreview(path: string): Promise<FilePreviewData>;
    getSettings(): Promise<Settings>;
    /** Tells whether there is a key for the AI provider that is set now. */
    saveSettings(settings: Settings): Promise<{ hasApiKey: boolean }>;
    removeApiKey(): Promise<void>;
    saveVideoVolume(volume: number, muted: boolean): Promise<void>;
    showInFolder(path: string): Promise<void>;
    readClipboardText(): Promise<string>;
    getInstallationSource(): Promise<string>;
    deleteStash(id: string): Promise<void>;
    /** Mark every open stash in a context as completed. */
    completeOpenStashes(contextId: string): Promise<void>;
    deleteCompletedStashes(contextId?: string): Promise<void>;
    /** Runs the completed-stash cleanup; resolves to how many stashes were removed. */
    triggerAutoCleanup(): Promise<number>;

    /** Write a context to a file; the archive is built in Rust. */
    exportContextArchive(contextId: string, stashIds: string[], includeAttachments: boolean, destPath: string): Promise<ExportSummary>;
    /** Inspect an archive without importing it. */
    readImportArchive(path: string, contextId: string): Promise<ImportPreview>;
    /** Write the selected stashes and their files in one transaction. */
    commitImport(contextId: string, stashes: StashItem[], token: string): Promise<number>;
    /** Drop the files an abandoned import had extracted. */
    discardImport(token: string): Promise<void>;

    /** Every context's linked project folder on this device. */
    getContextFolders(): Promise<ContextFolder[]>;
    /** Ask for a context's project folder and link it; null when the dialog is cancelled. */
    pickContextFolder(contextId: string, title: string): Promise<ContextFolder | null>;
    unlinkContextFolder(contextId: string): Promise<void>;
    /** Drop every folder link on this device. */
    clearContextFolders(): Promise<void>;
    /** What drafting a description from the context's folder would send, and where. Sends nothing. */
    previewContextDigest(contextId: string): Promise<DigestPreview>;
    /** Draft a description of the context's project from its folder. A proposal; nothing is saved. */
    suggestContextDescription(contextId: string): Promise<string>;
    /**
     * The preview of a file in a context's linked folder, for the hover card on an `@path` -
     * the same shape an attachment's has. `fileType` is `withheld` for a file named like
     * one that holds secrets, whose contents are never read.
     */
    previewContextFile(contextId: string, path: string): Promise<FilePreviewData>;
    /** The files in a context's linked folder; `refresh` walks the folder again. */
    listContextFiles(contextId: string, refresh: boolean): Promise<FileIndex>;
    isWindows10(): Promise<boolean>;
    /**
     * The stable identifier this installation is known by on the server.
     *
     * `migrateFrom` offers up whatever the webview still holds from before the id was
     * kept on disk, so an existing installation keeps the identity the server already
     * has for it instead of registering itself a second time.
     */
    getDeviceId(migrateFrom?: string): Promise<string>;

    // Context management
    getContexts(): Promise<Context[]>;
    createContext(name: string): Promise<Context>;
    /** Save a context's name, description and rules. */
    updateContext(context: Context): Promise<void>;
    /** Note that a context has just been switched to; resolves to when that was. */
    markContextUsed(id: string): Promise<string>;
    deleteContext(id: string): Promise<void>;
    setAutostart(enabled: boolean): Promise<void>;
    getAutostartEnabled(): Promise<boolean>;
    /** Forward a line from the frontend logger to the backend's log file. */
    logFrontend(level: LogLevel, message: string): Promise<void>;
    exchangeLinkCodeApi(token: string, deviceId?: string): Promise<CloudConfig>;
    /** Fetch account info from cloud and update local subscription status */
    fetchCloudAccount(): Promise<CloudConfig>;
    /** What this account is storing in the cloud. */
    fetchCloudUsage(): Promise<CloudUsage>;

    // Cloud sync runs in the backend. It reports through events - see services/cloud-sync.ts.
    /** Start syncing. `legacyDeviceId` is what the webview kept before the backend did. */
    startCloudSync(legacyDeviceId?: string): Promise<void>;
    /** The last status it reported. */
    cloudSyncStatus(): Promise<SyncStatusUpdate>;
    /** Sync now; false when there was nothing to do or one was already running. */
    cloudSyncNow(): Promise<boolean>;
    /** The account was linked or unlinked. */
    cloudSyncAuthenticated(): Promise<void>;
    /** The attachment downloads that are waiting, running or failed. */
    attachmentDownloads(): Promise<DownloadUpdate[]>;
    /** Fetch an attachment ahead of all others; resolves to the file's path. */
    requestAttachment(id: string): Promise<string>;
    /** Sign out of the cloud and erase the stored JWT from the OS keychain. */
    cloudLogout(): Promise<void>;

    // Apple Intelligence
    checkAppleIntelligenceAvailable(): Promise<boolean>;
    appleIntelligenceEnhance(content: string, systemPrompt: string): Promise<string>;
    /** Ask the saved AI provider; the backend holds the endpoint, model and key. */
    aiEnhance(systemPrompt: string, userContent: string): Promise<string>;
    /** Test the provider the settings form shows. An empty key means the saved one, which
     *  the backend only uses for the saved endpoint. */
    aiTestConnection(test: { endpoint: string; model: string; apiKey: string }): Promise<void>;
    // Files the user hands over. The backend only reads or writes outside paths that came
    // from a drop or from these dialogs - see handover.rs.
    pickFiles(title: string, multiple: boolean, filters?: FileFilter[]): Promise<string[]>;
    pickSavePath(title: string, defaultName: string, filters?: FileFilter[]): Promise<string | null>;
    readHandedOverFile(path: string): Promise<Uint8Array<ArrayBuffer>>;
    /** Size of a handed-over file or one in the attachment cache; null for anything else. */
    fileSize(path: string): Promise<number | null>;
    // AI System Prompt management
    getSystemPrompt(): Promise<string>;
    getSystemPromptPath(): Promise<string>;
    checkSystemPromptExists(): Promise<boolean>;
    createSystemPromptFile(): Promise<void>;
    openSystemPromptFile(): Promise<void>;

    // Device passphrase - only ever anything but "notNeeded" on a machine with no OS
    // credential store, where a typed passphrase is the only real protection available.
    localKeyStatus(): Promise<LocalKeyStatus>;
    localKeyIsRemembered(): Promise<boolean>;
    /** Resolves false when the passphrase was simply wrong. */
    unlockLocalKey(passphrase: string): Promise<boolean>;
    setLocalPassphrase(passphrase: string, remember: boolean): Promise<void>;
    setLocalKeyRemembered(remember: boolean): Promise<void>;
    declineLocalKey(): Promise<void>;
    /** Drop a forgotten passphrase and what was sealed with it, so a new one can be set. */
    forgetLocalPassphrase(): Promise<void>;

    // Content encryption. Every one of these is a no-op for an account that has not
    // turned it on, which is the default.
    e2eeStatus(): Promise<E2eeStatus>;
    e2eeRegisterDevice(): Promise<string>;
    /** Returns the recovery code, shown once and never retrievable again. */
    e2eeEnable(): Promise<E2eeEnableResult>;
    /** A new recovery code, as long as none has been confirmed. Shown once like the first. */
    e2eeReissueRecovery(): Promise<string>;
    e2eeApproveDevice(deviceId: string, expectedFingerprint: string): Promise<void>;
    e2eeRecover(code: string): Promise<void>;
    e2eeAcknowledgeRecovery(): Promise<void>;
    /** Queues every local record for re-encryption. Returns how many. */
    e2eeStartConversion(): Promise<number>;
    /**
     * How much of that queue is left. Safe to poll — the sweep is carried by ordinary
     * syncs, so nothing notifies the interface when it advances or finishes.
     */
    e2eeConversionProgress(): Promise<E2eeConversionProgress>;
    e2eeSeal(): Promise<void>;
    /**
     * Mints an MCP access key on this machine and seals the content key to it. The secret
     * comes back once and cannot be retrieved afterwards.
     */
    e2eeCreateAccessKey(
        name: string,
        scope: "read" | "readwrite",
        expiresInDays?: number,
    ): Promise<CreatedAccessKey>;
}

export interface CreatedAccessKey {
    /** Show once. There is no way to get it again. */
    key: string;
    id: string;
    name: string;
    scope: string;
}

/** Where an account and this installation stand on encryption. */
export interface E2eeConversionProgress {
    /** Records the server has not acknowledged yet, in-flight ones included. */
    remaining: number;
    /**
     * Every live record. Counted fresh rather than remembered from when the sweep began,
     * so the figure is still right after the window is closed and reopened.
     */
    total: number;
}

export interface E2eeStatus {
    /** 0 when encryption has never been turned on. */
    epoch: number;
    /** "off", "migrating" or "sealed". */
    state: string;
    /** Whether this installation holds the content key right now. */
    unlocked: boolean;
    /** Whether the server holds a copy of the key for this installation. */
    enrolled: boolean;
    hasRecovery: boolean;
    recoveryAcknowledged: boolean;
    /** This installation's fingerprint, for the user to compare against another screen. */
    fingerprint: string;
    devices: E2eeDevice[];
}

export interface E2eeDevice {
    deviceId: string;
    publicKey: string;
    /**
     * Recomputed on this machine from the published key, never the server's stored copy -
     * comparing two numbers the server supplied would verify nothing.
     */
    fingerprint: string;
    /** "pending" or "active". */
    status: string;
    enrolledAt: string;
}

export interface E2eeEnableResult {
    recoveryCode: string;
    fingerprint: string;
}

/**
 * Where the device passphrase stands on this machine.
 *
 * - `notNeeded` - the OS credential store works, so no passphrase is involved
 * - `unset` - no credential store and the user has not chosen yet
 * - `locked` - a passphrase is set but has not been entered this session
 * - `unlocked` - the key is in memory
 * - `declined` - the user chose no passphrase; secrets are not written to disk
 */
export type LocalKeyStatus = "notNeeded" | "unset" | "locked" | "unlocked" | "declined";

/**
 * Data structure for file preview information.
 * Returned by the readFileForPreview method.
 */
/** Context metadata carried in an archive's YAML frontmatter. */
export interface ArchiveMetadata {
    name: string;
    description: string;
    rules: unknown[];
    /**
     * The project folder the archive's context was linked to - present only when that
     * folder exists on this device, and then linked by the import.
     */
    projectFolder?: string;
}

/**
 * A context's project folder on this device. Never part of `Context`: a path only means
 * something on the machine it was picked on, so it is stored apart and never synced.
 */
export interface ContextFolder {
    contextId: string;
    path: string;
    /** False when the folder is gone; the link is kept so it can be relinked. */
    exists: boolean;
}

/** What drafting a description from a folder would send, shown before anything is. */
export interface DigestPreview {
    folder: string;
    /** The files that would be read. */
    files: string[];
    /** How many top-level names would go along with them. */
    layoutEntries: number;
    /** The provider's host; empty when it runs on this device. */
    provider: string;
    onDevice: boolean;
}

/** The files of a linked folder, relative to it, with `/` separators. */
export interface FileIndex {
    files: string[];
    /** The folder held more files than the picker lists. */
    truncated: boolean;
}

/** What an account is storing in the cloud. Attachment bytes are the only capped part. */
export interface CloudUsage {
    stashes: number;
    contexts: number;
    attachments: number;
    attachmentBytes: number;
    quotaBytes: number;
    overQuota: boolean;
}

export interface ExportSummary {
    stashes: number;
    attachments: number;
    path: string;
}

/** What an archive turned out to contain, for the conflict UI to act on. */
export interface ImportPreview {
    stashes: StashItem[];
    metadata: ArchiveMetadata;
    /** Ids of parsed stashes resembling something the context already holds. */
    duplicateIds: string[];
    /** Handle for the extracted files; pass back to commitImport or discardImport. */
    token: string;
    /**
     * How many stash headings carried a date that could not be read.
     *
     * Those stashes fall back to the import time. The previous importer did the same
     * silently, so an unreadable archive lost every creation date without a word.
     */
    unreadableDates: number;
    /** Attachments the document links to that the archive does not contain; skipped on import. */
    missingAttachments: string[];
}

export interface FilePreviewData {
    /** Type of file; "withheld" is one named like a file that holds secrets */
    fileType: 'image' | 'video' | 'text' | 'unsupported' | 'withheld';
    /** 
     * Content varies by type:
     * - image: base64 data URI
     * - video: file path (convert to asset:// URL)
     * - text: file content (max 10KB)
     * - unsupported: empty string
     */
    content: string;
    /** Original file name */
    fileName: string;
    /** MIME type of the file */
    mimeType: string;
    /** File size in bytes */
    fileSize: number;
}


