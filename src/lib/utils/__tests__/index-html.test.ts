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


import { expect, it } from 'vitest';
import page from '../../../../index.html?raw';

// Tauri gives every <style> of the page a nonce and adds it to the policy. From then on the
// browser ignores 'unsafe-inline' for styles, and the badges of tags, which have their color in
// a `style` of their own, lose it - in the installed app only.
it('has no style of its own', () => {
    const document = new DOMParser().parseFromString(page, 'text/html');
    expect(document.querySelectorAll('style, [style]')).toHaveLength(0);
    expect(document.querySelector('link[href="/splash.css"]')).not.toBeNull();
});
