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

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tooltip } from "../tooltip";

const shown = () => document.querySelectorAll(".tooltip").length;

describe("tooltip", () => {
    let button: HTMLButtonElement;

    beforeEach(() => {
        vi.useFakeTimers();
        button = document.createElement("button");
        button.title = "Settings";
        document.body.append(button);
    });

    afterEach(() => {
        vi.useRealTimers();
        document.body.replaceChildren();
    });

    it("shows after the delay and goes when the pointer leaves", () => {
        const action = tooltip(button);
        button.dispatchEvent(new Event("mouseenter"));
        expect(shown()).toBe(0);
        vi.advanceTimersByTime(250);
        expect(shown()).toBe(1);

        button.dispatchEvent(new Event("mouseleave"));
        expect(shown()).toBe(0);
        action.destroy();
    });

    // Clicking the gear right after reaching it: the pointer and the focus both ask for the
    // tooltip, then the view changes and the button is gone. One of the two used to survive
    // that and put "Settings" in the top left corner, with nothing left to take it away.
    it("leaves nothing behind when its element goes before the tooltip came up", () => {
        const action = tooltip(button);
        button.dispatchEvent(new Event("mouseenter"));
        vi.advanceTimersByTime(50);
        button.dispatchEvent(new Event("focus"));
        action.destroy();
        button.remove();

        vi.advanceTimersByTime(1000);
        expect(shown()).toBe(0);
    });
});
