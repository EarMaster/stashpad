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

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const openUrl = vi.hoisted(() => vi.fn((_url: string) => Promise.resolve()));
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl }));

import { externalLinks, outsideAddress } from '../externalLinks';

describe('outsideAddress', () => {
    it('knows an address however it is written', () => {
        for (const href of [
            'https://example.com/',
            'HTTPS://example.com',
            'https:/example.com',
            'https:example.com',
            'ht\ttps://example.com',
            ' https://example.com',
        ]) {
            expect(outsideAddress(href), href).toBe('https://example.com/');
        }
        expect(outsideAddress('mailto:a@example.com')).toBe('mailto:a@example.com');
    });

    it('has none for a link into the app or one with a script', () => {
        for (const href of ['', '#top', '/settings', 'page.html', '//example.com', 'javascript:x()', 'file:///x', 'asset://localhost/x']) {
            expect(outsideAddress(href), href).toBeNull();
        }
    });
});

describe('externalLinks', () => {
    let node: HTMLElement;
    let action: { destroy(): void };

    beforeEach(() => {
        node = document.createElement('div');
        document.body.append(node);
        action = externalLinks(node);
        openUrl.mockClear();
    });
    afterEach(() => {
        action.destroy();
        node.remove();
    });

    /** Click a link with this address. Whether the window stayed where it is. */
    function stays(href: string, type = 'click', init: MouseEventInit = {}) {
        node.innerHTML = '<a><b>x</b></a>';
        node.querySelector('a')!.setAttribute('href', href);
        const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...init });
        node.querySelector('b')!.dispatchEvent(event);
        return event.defaultPrevented;
    }

    it('never lets a link take the window along', () => {
        for (const href of ['https://example.com', 'HTTPS://example.com', 'https:/example.com', '/x', '#x', 'x.html']) {
            expect(stays(href), href).toBe(true);
            expect(stays(href, 'auxclick', { button: 1 }), href).toBe(true);
        }
        expect(openUrl).not.toHaveBeenCalled();
    });

    it('opens an address outside only with the modifier key', () => {
        stays('HTTPS://example.com', 'click', { ctrlKey: true });
        expect(openUrl).toHaveBeenCalledExactlyOnceWith('https://example.com/');
        stays('/x', 'click', { ctrlKey: true });
        expect(openUrl).toHaveBeenCalledTimes(1);
    });
});
