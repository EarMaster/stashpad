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

//! Keeps the window on the app's own page.
//!
//! The interface stops the click on every link in a stash, but that is one listener per
//! place where text is shown. If one is missing, the page of a stranger would take the place
//! of the app, with no address bar to tell and no way back. So the window itself refuses to
//! go anywhere else.

use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Runtime, Url};

/// Whether this address is the app: `tauri://localhost` on macOS and Linux,
/// `http://tauri.localhost` on Windows, and the dev server when run from one.
fn is_app(url: &Url, dev: bool) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", _) => true,
        ("http" | "https", Some("tauri.localhost")) => true,
        ("http", Some("localhost")) => dev && url.port() == Some(1420),
        _ => false,
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("navigation-guard")
        .on_navigation(|_webview, url| {
            let allowed = is_app(url, tauri::is_dev());
            if !allowed {
                // Not the address: it comes from the text of a stash.
                log::warn!("Refused to leave the app for a {} address", url.scheme());
            }
            allowed
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(url: &str, dev: bool) -> bool {
        is_app(&Url::parse(url).unwrap(), dev)
    }

    #[test]
    fn only_the_app_itself_may_be_shown() {
        assert!(allowed("tauri://localhost/index.html", false));
        assert!(allowed("http://tauri.localhost/", false));
        for url in [
            "https://example.com/",
            "http://tauri.localhost.example.com/",
            "http://asset.localhost/x.html",
            "file:///C:/x.html",
            "data:text/html,x",
            "about:blank",
        ] {
            assert!(!allowed(url, false), "{url}");
            assert!(!allowed(url, true), "{url}");
        }
    }

    #[test]
    fn the_dev_server_counts_only_in_development() {
        assert!(allowed("http://localhost:1420/", true));
        assert!(!allowed("http://localhost:1420/", false));
        assert!(!allowed("http://localhost:8080/", true));
    }
}
