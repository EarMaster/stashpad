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


import { listen } from "@tauri-apps/api/event";
import { log } from "./log";

/**
 * The backend's events that something listens to while it is there.
 *
 * Registering takes a moment, and a component can be gone before it is through. Whatever
 * unregisters only what it has got by then leaves the late ones behind for as long as the app
 * runs: a dropped file was then taken by the queue on screen and by one long gone.
 */
export class Listeners {
    private stops: (() => void)[] = [];
    private stopped = false;

    /** Resolves once it is registered; a component has no need to wait for that. */
    async on<T>(event: string, handle: (payload: T) => void): Promise<void> {
        try {
            const stop = await listen<T>(event, ({ payload }) => handle(payload));
            if (this.stopped) stop();
            else this.stops.push(stop);
        } catch (e) {
            log.error(`Could not listen for ${event}:`, e);
        }
    }

    stop(): void {
        this.stopped = true;
        this.stops.forEach((stop) => stop());
        this.stops = [];
    }
}
