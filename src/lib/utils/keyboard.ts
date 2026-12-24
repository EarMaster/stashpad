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

/**
 * Whether this key belongs to an input method that is still putting a character together.
 *
 * Chinese, Japanese and Korean are typed by choosing from a list: Enter takes the entry,
 * Escape drops it, and the arrows move through it. Those keys reach the page as well, so a
 * handler for one of them has to leave these alone. The key code covers WebKit, the engine
 * on macOS and Linux: it reports the end of the composition before the key that ended it.
 */
export function isComposing(event: KeyboardEvent): boolean {
    return event.isComposing || event.keyCode === 229;
}
