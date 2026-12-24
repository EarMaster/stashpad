// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2025-2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.

import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { svelteTesting } from '@testing-library/svelte/vite';
import path from 'path';
import { readFileSync } from 'fs';
import type { Plugin } from 'vite';

/**
 * Import icons one by one. By its name the package brings in all of them, some thousand
 * components to compile, and every test of a component spent a minute on that. A build drops
 * the unused ones by itself.
 */
function singleIcons(): Plugin {
    const dist = path.resolve(import.meta.dirname, 'node_modules/lucide-svelte/dist');
    const files = new Map<string, string>();
    for (const list of ['icons/index.js', 'aliases/aliases.js']) {
        const source = readFileSync(path.join(dist, list), 'utf8');
        for (const [, name, file] of source.matchAll(/default as (\w+) \} from '[./]+(?:icons\/)?([\w-]+)\./g)) {
            files.set(name, file);
        }
    }
    return {
        name: 'single-icons',
        enforce: 'pre',
        transform(code, id) {
            if (!id.endsWith('.svelte') || id.includes('node_modules')) return;
            return code.replace(/import \{([^}]*)\} from ["']lucide-svelte["'];/g, (whole, names: string) => {
                const wanted = names.split(',').map((name) => name.trim()).filter(Boolean);
                if (!wanted.every((name) => files.has(name.split(' as ')[0]))) return whole;
                return wanted
                    .map((name) => {
                        const [icon, local = icon] = name.split(' as ');
                        return `import ${local} from "lucide-svelte/icons/${files.get(icon)}";`;
                    })
                    .join(' ');
            });
        },
    };
}

export default defineConfig({
    plugins: [singleIcons(), svelte(), svelteTesting()],
    test: {
        globals: true,
        environment: 'jsdom',
        include: ['src/**/*.{test,spec}.{js,ts}'],
        exclude: ['node_modules', 'dist', 'src-tauri'],
        coverage: {
            provider: 'v8',
            // `json-summary` is what the test workflow puts on the run's page.
            reporter: ['text', 'json-summary', 'html'],
            // Without it only the files a test has loaded count, and the ones nobody tests are
            // missing from the figure instead of pulling it down.
            include: ['src/**/*.{ts,svelte}'],
            exclude: [
                'node_modules/',
                'src/**/*.{test,spec}.{js,ts}',
                'src/**/__tests__/**',
                'src/**/__mocks__/**',
                '*.config.{js,ts}',
                'dist/',
                'src-tauri/',
            ],
        },
        setupFiles: ['./vitest.setup.ts'],
    },
    resolve: {
        alias: {
            $lib: path.resolve(import.meta.dirname, './src/lib'),
        },
    },
});
