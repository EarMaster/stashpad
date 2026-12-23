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

import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import path from 'path';

/** Matches the modules of these packages, whichever way the path separators go. */
const packages = (...names: string[]) =>
    new RegExp(`[\\\\/]node_modules[\\\\/](${names.join('|').replaceAll('/', '[\\\\/]')})[\\\\/]`);

export default defineConfig({
    plugins: [svelte()],
    resolve: {
        alias: {
            $lib: path.resolve('./src/lib'),
        },
    },
    build: {
        rolldownOptions: {
            output: {
                codeSplitting: {
                    groups: [
                        // UI framework components
                        {
                            name: 'vendor-ui',
                            test: packages('lucide-svelte', 'svelte-dnd-action', '@thisux/sveltednd'),
                        },
                        // Markdown rendering
                        { name: 'vendor-markdown', test: packages('marked', 'marked-highlight') },
                        // Syntax highlighting (large — all language grammars)
                        { name: 'vendor-hljs', test: packages('highlight.js') },
                        // Tauri plugins
                        {
                            name: 'vendor-tauri',
                            test: packages(
                                '@tauri-apps/api',
                                '@tauri-apps/plugin-dialog',
                                '@tauri-apps/plugin-autostart',
                            ),
                        },
                        // Internationalization
                        { name: 'vendor-i18n', test: packages('svelte-i18n') },
                    ],
                },
            },
        },
    },
    clearScreen: false,
    server: {
        port: 1420,
        strictPort: true,
        watch: {
            ignored: ['**/src-tauri/**'],
        },
    },
    envPrefix: ['VITE_', 'TAURI_'],
});
