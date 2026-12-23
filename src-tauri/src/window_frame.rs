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

//! Who draws the window's frame: macOS its own, Stashpad's header everywhere else.
//!
//! The choice itself is in the config files. `tauri.conf.json` turns the system frame off,
//! and `tauri.macos.conf.json` turns it back on for macOS, where the close, minimise and
//! zoom buttons sit inside the header instead of on a bar above it.

use tauri_plugin_window_state::StateFlags;

/// What is remembered about the window between two starts: everything but its frame.
///
/// The plugin saves whether the window had a system frame and puts that back at the next
/// start, over what the config says. Every Mac that ran a version without the frame has
/// "no frame" saved, so with that flag on it would come up with no buttons at all.
pub fn remembered_state() -> StateFlags {
    StateFlags::all() - StateFlags::DECORATIONS
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::path::Path;
    use tauri::utils::config::{parse::read_from, Config};
    use tauri::utils::platform::Target;

    /// The main window as `target` gets it, with the platform's own config file merged in.
    fn main_window(target: Target) -> Value {
        let (config, _) = read_from(target, Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        // Tauri refuses a key it does not know, so a typo fails here and not on a Mac.
        serde_json::from_value::<Config>(config.clone()).unwrap();

        let windows = config["app"]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        windows[0].clone()
    }

    #[test]
    fn the_frame_is_not_among_what_a_restart_brings_back() {
        assert!(!remembered_state().contains(StateFlags::DECORATIONS));
        assert!(remembered_state().contains(StateFlags::SIZE | StateFlags::POSITION));
    }

    #[test]
    fn only_macos_has_the_system_frame() {
        assert_eq!(main_window(Target::Windows)["decorations"], json!(false));
        assert_eq!(main_window(Target::Linux)["decorations"], json!(false));

        let mac = main_window(Target::MacOS);
        assert_eq!(mac["decorations"], json!(true));
        assert_eq!(mac["titleBarStyle"], json!("Overlay"));
        assert_eq!(mac["hiddenTitle"], json!(true));
    }

    /// Merging replaces a list as a whole, so the macOS file has to repeat the entire
    /// window. This is what notices when a size changed in only one of the two.
    #[test]
    fn the_macos_window_differs_in_its_frame_only() {
        let mut mac = main_window(Target::MacOS);
        let mac = mac.as_object_mut().unwrap();
        for key in ["titleBarStyle", "hiddenTitle", "trafficLightPosition"] {
            assert!(mac.remove(key).is_some(), "{key} is missing");
        }
        mac["decorations"] = json!(false);

        assert_eq!(&Value::Object(mac.clone()), &main_window(Target::Windows));
    }
}
