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

#[cfg(any(test, target_os = "macos"))]
use tauri::utils::config::Config;
use tauri_plugin_window_state::StateFlags;

/// What is remembered about the window between two starts: everything but its frame.
///
/// The plugin saves whether the window had a system frame and puts that back at the next
/// start, over what the config says. Every Mac that ran a version without the frame has
/// "no frame" saved, so with that flag on it would come up with no buttons at all.
pub fn remembered_state() -> StateFlags {
    StateFlags::all() - StateFlags::DECORATIONS
}

/// The macOS version whose window buttons `trafficLightPosition` in the config is meant for.
#[cfg(any(test, target_os = "macos"))]
const REDRAWN_BUTTONS: isize = 26;

/// How much further down the same position puts the buttons before macOS 26.
#[cfg(any(test, target_os = "macos"))]
const OLDER_BUTTONS_LOWER_BY: f64 = 4.0;

/// Put the window buttons on one line with the rest of the header on older systems too.
///
/// The `y` in the config is not where the buttons end up. It is added to the height of a
/// button, that becomes the height of the title bar, and the buttons keep the distance from
/// its lower edge that the system gave them. macOS 26 changed both: a button is 14 points
/// high instead of 16, and its centre is 16 above the edge instead of 14. So one `y` cannot
/// be right for both.
#[cfg(any(test, target_os = "macos"))]
pub fn centre_buttons(config: &mut Config, macos_version: isize) {
    if macos_version >= REDRAWN_BUTTONS {
        return;
    }
    for window in &mut config.app.windows {
        if let Some(position) = &mut window.traffic_light_position {
            position.y -= OLDER_BUTTONS_LOWER_BY;
        }
    }
}

/// The first number of the version of macOS this runs on.
#[cfg(target_os = "macos")]
pub fn macos_version() -> isize {
    objc2_foundation::NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::path::Path;
    use tauri::utils::config::parse::read_from;
    use tauri::utils::platform::Target;

    /// The config as `target` gets it, with the platform's own file merged in.
    fn config(target: Target) -> Value {
        let (config, _) = read_from(target, Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        // Tauri refuses a key it does not know, so a typo fails here and not on a Mac.
        serde_json::from_value::<Config>(config.clone()).unwrap();
        config
    }

    fn main_window(target: Target) -> Value {
        let config = config(target);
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

    /// Half of `--header-height` in app.css, less the line below the header.
    const HEADER_CENTRE: f64 = 25.5;

    #[test]
    fn the_buttons_are_centred_in_the_header_on_every_macos() {
        // Height of a button, and how far its centre is above the lower edge of the title bar.
        for (version, height, above_edge) in [(15, 16.0, 14.0), (26, 14.0, 16.0), (27, 14.0, 16.0)]
        {
            let mut config: Config = serde_json::from_value(config(Target::MacOS)).unwrap();
            centre_buttons(&mut config, version);
            let position = config.app.windows[0]
                .traffic_light_position
                .clone()
                .unwrap();
            assert_eq!(
                height + position.y - above_edge,
                HEADER_CENTRE,
                "macOS {version}"
            );
        }
    }

    /// The menu bar shows this name. The file names of the downloads are made from
    /// `productName`, which the updater relies on, so that one stays as it is.
    #[test]
    fn macos_shows_the_name_as_it_is_written() {
        let mac = config(Target::MacOS);
        assert_eq!(mac["bundle"]["macOS"]["bundleName"], json!("Stashpad"));
        assert_eq!(mac["productName"], json!("stashpad"));
        // The rest of the bundle settings are still there after the merge.
        assert_eq!(mac["bundle"]["createUpdaterArtifacts"], json!(true));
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
