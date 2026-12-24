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

import { message } from '@tauri-apps/plugin-dialog';
import { errorText } from '$lib/errors';
import { log } from './log';

/** Log a failed action and tell the user. `title` says, translated, what did not work. */
export async function showError(title: string, error: unknown): Promise<void> {
    log.error(title, error);
    await message(errorText(error), { title, kind: 'error' });
}
