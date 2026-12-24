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

//! What the user is told when Stashpad cannot open its database.
//!
//! Nothing else runs yet at that point: no window, and no log file either, because the log
//! plugin comes with the app. A panic there closed the app on every start without a word.

use std::fmt::Display;
use std::path::Path;

use crate::utils::get_app_dir;

/// Say why the app cannot start, and stop.
///
/// The database is never touched here. It holds everything the user has written, and one that
/// a newer version changed, or another program is holding, is not broken.
pub fn cannot_open_database(path: &Path, error: &dyn Display, locale: Option<&str>) -> ! {
    log::error!("Could not open {}: {}", path.display(), error);

    let report = get_app_dir().join("startup-error.txt");
    let details = format!(
        "{}\nStashpad {} could not open its database.\n\nFile:  {}\nError: {}\n",
        crate::time::now_iso(),
        env!("CARGO_PKG_VERSION"),
        path.display(),
        error
    );
    let written = std::fs::write(&report, details).is_ok();

    let (title, text, saved) = wording(locale);
    let mut message = format!("{}\n\n{}\n{}", text, path.display(), error);
    if written {
        message.push_str(&format!("\n\n{}\n{}", saved, report.display()));
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(title)
        .set_description(message)
        .show();
    std::process::exit(1);
}

/// Title, text, and what introduces the path of the report. The interface that has the
/// translations is not loaded yet.
fn wording(locale: Option<&str>) -> (&'static str, &'static str, &'static str) {
    match locale {
        Some("de") => (
            "Stashpad kann nicht starten",
            "Die Datenbank mit deinen Stashes lässt sich nicht öffnen. Sie wurde nicht verändert. \
             Prüfe, ob ein anderes Programm sie benutzt, ob noch Speicherplatz frei ist und ob \
             du die neueste Version von Stashpad hast.",
            "Diese Meldung steht auch hier:",
        ),
        Some("zh") => (
            "Stashpad 无法启动",
            "无法打开保存你暂存项的数据库。数据库未被更改。请检查是否有其他程序正在使用它、\
             磁盘空间是否充足，以及你的 Stashpad 是否为最新版本。",
            "此消息也保存在：",
        ),
        _ => (
            "Stashpad cannot start",
            "The database with your stashes cannot be opened. It has not been changed. Check \
             whether another program is using it, whether there is disk space left, and whether \
             you have the latest version of Stashpad.",
            "This message is also saved here:",
        ),
    }
}
