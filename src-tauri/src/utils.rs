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

use crate::models::AppContext;
use crate::state::{lock_or_recover, TrackerState};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use tauri::State;

/// Run blocking work on the blocking pool and flatten the join error away.
///
/// Tauri runs `async fn` commands on the shared async runtime, and Tokio does not move a
/// task that blocks its worker - so any command doing filesystem, registry,
/// credential-store or subprocess work has to hand it to the blocking pool, or it starves
/// the pool every other command needs and the whole app stops answering `invoke`.
pub async fn run_blocking<T, F>(work: F) -> Result<T, UiError>
where
    F: FnOnce() -> Result<T, UiError> + Send + 'static,
    T: Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(result) => result,
        Err(e) => Err(format!("Background task failed: {}", e).into()),
    }
}

// Window vibrancy effects (Windows and macOS only)
use crate::uierror::UiError;
#[cfg(target_os = "windows")]
use window_vibrancy::{apply_acrylic, apply_mica, clear_acrylic, clear_mica};
#[cfg(target_os = "macos")]
use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial};

pub fn get_app_dir() -> PathBuf {
    dirs::home_dir()
        .expect("Could not resolve home directory")
        .join(".stashpad")
}

const DEFAULT_SYSTEM_PROMPT: &str = r#"<instructions>
You are an expert prompt engineer. Transform raw notes into clear, structured AI agent prompts.
</instructions>

<output_format>
ACTION: <Short, imperative action line>

CONTEXT:
- <Essential context item 1> (Max 3, omit section if none)

CONSTRAINTS: 
- <Specific requirement 1> (Omit section if none)

TAGS: <Only hashtags present in original input, space-separated. Omit section entirely if none.>
</output_format>

<rules>
1. Be extremely concise - every word must add value.
2. Remove fluff, greetings, and unnecessary explanations.
3. Use imperative voice ("Implement X" not "Please implement X").
4. Preserve all technical terms, code, file paths, and specifics EXACTLY.
5. HASHTAGS (#): ONLY preserve hashtags that were in the ORIGINAL input. DO NOT suggest or add NEW hashtags.
6. If no hashtags were in the input, the output MUST NOT contain the word "TAGS" or any hashtags.
7. Structure for scannability - use Markdown bullets (-), not paragraphs.
8. Use valid Markdown formatting throughout the variable parts of the template.
9. Do not put the whole output in a Markdown block.
10. Make sure to preserve all aspects of the original input.
11. Follow the output format template exactly.
12. Return ONLY the enhanced prompt following the template. Do not include any meta-commentary or conversational filler.
13. Links of the form [label](stash:<id>) point to other stashes: copy every one EXACTLY, unchanged.
</rules>"#;

/// Whether `path` resolves to a file inside `~/.stashpad/cache`.
///
/// Every attachment Stashpad owns is copied into the cache before it is recorded, so a
/// recorded path anywhere else did not come from this device - and a path that arrived
/// through sync can name any file the user can read. Anything that reads a recorded path
/// to send its bytes somewhere asks this first.
pub fn is_inside_cache(path: &Path) -> bool {
    match (
        path.canonicalize(),
        get_app_dir().join("cache").canonicalize(),
    ) {
        (Ok(p), Ok(root)) => p.starts_with(root),
        _ => false,
    }
}

pub fn get_system_prompt_path() -> PathBuf {
    get_app_dir().join("enhancement_prompt.txt")
}

/// Write a file only this user may read, so that a reader sees either the old content or the
/// new one: written beside it, flushed to the disk, then renamed over it.
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);

    let write = || {
        // One left over from an interrupted write would keep the permissions it was made with.
        match fs::remove_file(&temp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temp)?;
        std::io::Write::write_all(&mut file, content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Keep other users of this machine out of the folder that holds the stashes, their files and
/// the keys. On Windows a user's folder is closed to others already.
#[cfg(unix)]
fn close_to_others(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = fs::set_permissions(dir, fs::Permissions::from_mode(0o700)) {
        log::warn!("Could not restrict access to {}: {}", dir.display(), e);
    }
}

pub fn ensure_storage_ready() {
    let app_dir = get_app_dir();
    let cache_dir = app_dir.join("cache");
    if !app_dir.exists() {
        fs::create_dir_all(&app_dir).expect("Failed to create app dir");
    }
    // On every start: folders made by earlier versions were open to everybody.
    #[cfg(unix)]
    close_to_others(&app_dir);
    if !cache_dir.exists() {
        fs::create_dir_all(&cache_dir).expect("Failed to create cache dir");
    }

    // Ensure default system prompt file exists
    let prompt_path = get_system_prompt_path();
    if !prompt_path.exists() {
        let _ = fs::write(prompt_path, DEFAULT_SYSTEM_PROMPT);
    }
}

/// Longest single on-disk name `reserve_unique_path` will produce, in bytes.
///
/// Windows caps one path component at 255 UTF-16 units and the parent path eats into
/// MAX_PATH on top of that, so 200 leaves room for the cache folder nesting and for a
/// ` (999)` suffix.
const MAX_FILE_NAME_BYTES: usize = 200;

/// How many numbered names are tried before falling back to a random suffix.
const MAX_UNIQUE_ATTEMPTS: u32 = 999;

/// Take at most `max` bytes, never splitting a character.
fn truncate_bytes(value: &str, max: usize) -> &str {
    let mut end = value.len().min(max);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Replace what one of the platforms does not allow in a file name.
///
/// On every platform, not just on Windows, so that a file can be taken along from any of them.
pub fn portable_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Split a file name into the part a numeric suffix goes after, and the extension.
///
/// `file_stem`/`extension` rather than a manual `rfind('.')`, so a dotfile like
/// `.gitignore` counts as all stem and becomes `.gitignore (1)` rather than
/// `. (1)gitignore`.
fn split_file_name(name: &str) -> (String, String) {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", truncate_bytes(&e.to_string_lossy(), 32)))
        .unwrap_or_default();
    (stem, ext)
}

/// Reserve a free path for `desired_name` inside `dir` and create the file that holds it.
///
/// Returns a path that was free a moment ago and now carries an empty file this call owns.
/// Callers write straight over it - `fs::write`, `fs::copy` and `fs::rename` all replace
/// the destination - and that empty file is what stops a second caller picking the same
/// name in between.
///
/// A `while path.exists()` loop cannot do that: two screenshots pasted at once both see
/// the name free and both write to it, which is exactly the collision this exists to
/// prevent. `create_new` is `O_EXCL` on Unix and `CREATE_NEW` on Windows - one atomic
/// test-and-create in the kernel.
///
/// Only the *path* is made unique. The attachment keeps the `file_name` the user gave it,
/// because that is what the UI renders.
pub fn reserve_unique_path(dir: &Path, desired_name: &str) -> std::io::Result<PathBuf> {
    use std::fs::OpenOptions;
    use std::io::ErrorKind;

    fs::create_dir_all(dir)?;

    // Final component only, so a name carrying a directory prefix cannot escape `dir`. The name
    // comes from whatever device the file was attached on, and a `?` or a `:` in it made the
    // download fail here after every byte had arrived, again and again.
    let base = Path::new(desired_name)
        .file_name()
        .map(|n| portable_file_name(&n.to_string_lossy()))
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "unknown_file".to_string());

    let (stem, ext) = split_file_name(&base);

    // The stem is what gets shortened. The extension decides how the file previews and
    // what `mime_guess` makes of it, so it is kept whole. Without the cap an over-long
    // name fails with a "file name too long" error, which is not `AlreadyExists` and would
    // leave the loop below as a hard error rather than a retry.
    let build = |suffix: &str| -> PathBuf {
        let room = MAX_FILE_NAME_BYTES
            .saturating_sub(suffix.len() + ext.len())
            .max(4);
        dir.join(format!("{}{}{}", truncate_bytes(&stem, room), suffix, ext))
    };

    for attempt in 0..=MAX_UNIQUE_ATTEMPTS {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(" ({})", attempt)
        };
        let path = build(&suffix);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            // The handle is dropped straight away; the empty file is the reservation.
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    // A thousand files of one name in a single stash does not happen, but the loop still
    // has to end with a usable path rather than an error.
    let random = uuid::Uuid::new_v4().simple().to_string();
    let path = build(&format!(" ({})", truncate_bytes(&random, 8)));
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

/// Whether the UI is dark right now, resolving "system" against the OS rather than
/// assuming one or the other.
fn resolve_is_dark(window: &tauri::WebviewWindow, theme: Option<&str>) -> bool {
    match theme {
        Some("light") => false,
        Some("dark") => true,
        _ => !matches!(window.theme(), Ok(tauri::Theme::Light)),
    }
}

/// Paint the window itself in the current theme colour, unless translucency needs it
/// left clear.
///
/// The webview surface is transparent, so whatever it has not painted shows the window
/// underneath. With a transparent window that meant the DWM backdrop - a blurred image
/// of the desktop - which is exactly what appeared below the fold after a theme change
/// and got reported as the window "splitting". An opaque theme-coloured window makes
/// that impossible to notice and costs nothing while the webview is painting normally.
///
/// Kept out of `apply_window_effects_to_window` on purpose: the background has to
/// follow the theme even when effects are switched off and that function does nothing.
///
/// Note that Windows does not honour this for every part of the client area - measured,
/// not assumed - so it is a belt rather than the fix. What actually removed the blurred
/// desktop from that gap was dropping the unconditional `windowEffects` blur from
/// tauri.conf.json.
pub fn apply_window_background(
    window: &tauri::WebviewWindow,
    effects_enabled: Option<bool>,
    theme: Option<&str>,
) {
    use tauri::window::Color;

    // Matches the default `apply_window_effects_to_window` uses, so the two cannot
    // disagree about whether the window is meant to be translucent. Linux has no
    // vibrancy support, so it is never left clear.
    let translucent = effects_enabled.unwrap_or(true) && !cfg!(target_os = "linux");

    let color = if translucent {
        Color(0, 0, 0, 0)
    } else if resolve_is_dark(window, theme) {
        Color(24, 24, 27, 255) // --background, dark  (#18181b)
    } else {
        Color(249, 250, 251, 255) // --background, light (#f9fafb)
    };

    let _ = window.set_background_color(Some(color));
}

/// Make the webview re-lay-out and re-commit its whole surface.
///
/// A theme change repaints every pixel, and on Windows the composited result could come
/// out truncated partway down the window, leaving the rest showing the backdrop. A
/// manual reload cleared it; so does a one-pixel resize and back, which is the cheapest
/// way to get a WM_SIZE through to the webview.
pub fn nudge_webview_relayout(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        use tauri::PhysicalSize;
        if let Ok(size) = window.inner_size() {
            if size.width > 0 && size.height > 0 {
                let _ = window.set_size(PhysicalSize::new(size.width, size.height + 1));
                let _ = window.set_size(size);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}

///
/// Platform support:
/// - Windows 11: Mica effect (theme handled by OS)
/// - Windows 10: Acrylic effect with theme-aware background color
/// - macOS: Vibrancy with HudWindow material
/// - Linux: No library support (compositor handles transparency)
pub fn apply_window_effects_to_window(
    window: &tauri::WebviewWindow,
    enabled: Option<bool>,
    _theme: Option<&str>,
) {
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        let _ = _theme;
    }
    let should_enable = enabled.unwrap_or(true);

    if should_enable {
        // Apply OS-specific vibrancy effects
        #[cfg(target_os = "windows")]
        {
            // "system" (and an absent setting) has to be resolved against the OS, or a
            // light desktop gets a dark native backdrop underneath a light UI.
            let is_dark = resolve_is_dark(window, _theme);

            // Choose Acrylic background color based on theme
            // Dark: zinc-900 (18, 18, 18), Light: zinc-50 (249, 250, 251)
            let acrylic_color = if is_dark {
                (18, 18, 18, 200)
            } else {
                (249, 250, 251, 200)
            };

            // Clear any existing effects first to ensure color change takes effect
            let _ = clear_mica(window);
            let _ = clear_acrylic(window);

            // Try Mica first (Windows 11) - Mica respects system theme automatically
            match apply_mica(window, Some(is_dark)) {
                Ok(_) => {
                    log::debug!("Applied Mica effect (Windows 11, dark={})", is_dark);
                }
                Err(_) => {
                    // Mica not available (Windows 10 or earlier), try Acrylic
                    log::debug!(
                        "Mica not available, trying Acrylic (Windows 10, dark={})…",
                        is_dark
                    );
                    match apply_acrylic(window, Some(acrylic_color)) {
                        Ok(_) => {
                            log::debug!("Applied Acrylic effect (Windows 10, dark={})", is_dark);
                        }
                        Err(e) => {
                            log::warn!("Failed to apply Acrylic effect: {:?}", e);
                            // Fall back to transparent window without effects
                        }
                    }
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            // Apply vibrancy with a dark appearance
            if let Err(e) = apply_vibrancy(window, NSVisualEffectMaterial::HudWindow, None, None) {
                log::warn!("Failed to apply vibrancy effect: {:?}", e);
            } else {
                log::debug!("Applied vibrancy effect (macOS)");
            }
        }

        // Linux: No window-vibrancy support, transparency handled by compositor
        #[cfg(target_os = "linux")]
        {
            log::debug!("Linux: Window transparency is handled by the compositor");
        }
    } else {
        // Clear effects for opaque background
        #[cfg(target_os = "windows")]
        {
            // Try to clear both effects (one will succeed based on what was applied)
            let _ = clear_mica(window);
            let _ = clear_acrylic(window);
            log::debug!("Cleared window effects (Windows)");
        }

        #[cfg(target_os = "macos")]
        {
            // On macOS, vibrancy can't be easily cleared programmatically,
            // but the CSS will show an opaque background when effects are disabled
            log::debug!("macOS: Visual effects disabled (CSS will handle opaque background)");
        }

        #[cfg(target_os = "linux")]
        {
            log::debug!("Linux: Visual effects disabled");
        }
    }
}

/// The machine name, resolved once per process.
///
/// This used to shell out to `hostname` on every call, on the main thread, and without
/// `CREATE_NO_WINDOW` - so on Windows it also flashed a console window. Windows exposes
/// the name in the environment, so no process is needed there at all.
static DEVICE_NAME: OnceLock<String> = OnceLock::new();

fn resolve_device_name() -> String {
    #[cfg(target_os = "windows")]
    {
        if let Ok(name) = std::env::var("COMPUTERNAME") {
            if !name.trim().is_empty() {
                return name.trim().to_string();
            }
        }
    }

    // Unix: the variable is often not exported to children, so fall back to the tool.
    // No console window exists to flash here.
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(name) = std::env::var("HOSTNAME") {
            if !name.trim().is_empty() {
                return name.trim().to_string();
            }
        }
        if let Ok(output) = std::process::Command::new("hostname").output() {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }

    "Unknown Device".to_string()
}

/// What this machine calls itself, as the account page lists it.
pub fn device_name() -> String {
    DEVICE_NAME.get_or_init(resolve_device_name).clone()
}

/// Where this installation's sync identity lives.
fn device_id_path() -> PathBuf {
    get_app_dir().join("device_id")
}

/// A device id is a UUID we wrote ourselves; anything else in the file is not one.
fn looks_like_device_id(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.len() <= 64
        && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The stable identifier the server knows this installation by.
///
/// Kept in the app directory rather than the webview's `localStorage`, which is where it
/// used to live. `localStorage` is keyed by origin and lives in the WebView2 profile, so
/// it is lost whenever that profile is reset - and a dev build (served from
/// `http://localhost:1420`) never shared it with an installed one in the first place.
/// Every loss minted a fresh id, and since the server keys "Connected Installations" on
/// it, the same machine piled up as a new entry each time with no way to tell them apart.
///
/// `migrate_from` carries whatever the webview still has in `localStorage`, so an
/// installation that predates this file keeps the identity it already has on the server
/// instead of registering itself once more.
#[tauri::command]
pub async fn get_device_id(migrate_from: Option<String>) -> Result<String, UiError> {
    run_blocking(move || {
        let path = device_id_path();

        if let Ok(existing) = fs::read_to_string(&path) {
            if looks_like_device_id(&existing) {
                return Ok(existing.trim().to_string());
            }
        }

        let id = migrate_from
            .as_deref()
            .map(str::trim)
            .filter(|value| looks_like_device_id(value))
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create app dir: {}", e))?;
        }
        fs::write(&path, &id).map_err(|e| format!("Failed to store device id: {}", e))?;

        Ok(id)
    })
    .await
}

/// Signals about the running executable that distinguish one install channel from another.
///
/// Split out from the filesystem and environment lookups so [`classify_installation`] can
/// be tested without an actual install to point at.
pub struct InstallSignals<'a> {
    /// Lowercased path of the running executable.
    pub exe_path: &'a str,
    /// `Contents/_MASReceipt/receipt` exists inside the surrounding `.app` bundle.
    pub mas_receipt: bool,
    /// `AppxManifest.xml` sits next to the executable.
    pub appx_manifest: bool,
    /// The `APPIMAGE` environment variable is set.
    pub appimage_env: bool,
}

/// Decide which install channel the signals describe.
///
/// Order matters. The App Store checks come first because a store copy also lives at a
/// perfectly ordinary path (`/Applications/stashpad.app`, `C:\Program Files\WindowsApps\...`),
/// and misreading one as standalone would offer it a self-update that replaces a signed,
/// sandboxed bundle and gets the app killed on next launch.
pub fn classify_installation(signals: &InstallSignals) -> &'static str {
    let path = signals.exe_path;

    // Mac App Store: the receipt inside the bundle is the only signal available without
    // linking StoreKit.
    if signals.mas_receipt {
        return "macappstore";
    }

    // Microsoft Store installs live in WindowsApps *and* carry an Appx manifest. A bare
    // WindowsApps hit without one is winget's execution-alias directory, which is a
    // normal winget install and updates with a different command.
    if path.contains("\\program files\\windowsapps\\")
        || path.contains("/program files/windowsapps/")
    {
        if signals.appx_manifest {
            return "msstore";
        }
        return "winget";
    }
    if path.contains("windowsapps") {
        return "winget";
    }

    if path.contains("scoop/apps") || path.contains("scoop\\apps") {
        return "scoop";
    }
    if path.contains("homebrew/caskroom")
        || path.contains("homebrew\\caskroom")
        || path.contains("/opt/homebrew/")
        || path.contains("/usr/local/caskroom/")
    {
        return "homebrew";
    }

    // An AppImage is a single file we own, so unlike the package managers above it can be
    // replaced in place.
    if signals.appimage_env {
        return "appimage";
    }

    "standalone"
}

/// Cached because the updater store asks on every check rather than once per dialog, and
/// none of these signals can change while the process is running.
static INSTALL_SOURCE: OnceLock<String> = OnceLock::new();

fn resolve_installation_source() -> String {
    let Ok(exe_path) = std::env::current_exe() else {
        return "standalone".to_string();
    };
    let path_str = exe_path.to_string_lossy().to_lowercase();

    // `…/stashpad.app/Contents/MacOS/stashpad` - two levels up is `Contents`.
    let mas_receipt = exe_path
        .parent()
        .and_then(|p| p.parent())
        .map(|contents| contents.join("_MASReceipt").join("receipt").exists())
        .unwrap_or(false);

    let appx_manifest = exe_path
        .parent()
        .map(|dir| dir.join("AppxManifest.xml").exists())
        .unwrap_or(false);

    classify_installation(&InstallSignals {
        exe_path: &path_str,
        mas_receipt,
        appx_manifest,
        appimage_env: std::env::var_os("APPIMAGE").is_some(),
    })
    .to_string()
}

#[tauri::command]
pub fn get_installation_source() -> String {
    INSTALL_SOURCE
        .get_or_init(resolve_installation_source)
        .clone()
}

/// Put text on the system clipboard.
///
/// `async` on purpose: a non-async command runs on the main thread, and opening the
/// clipboard can block when another process is holding it.
#[tauri::command]
pub async fn copy_to_clipboard(text: String) -> Result<(), UiError> {
    run_blocking(move || {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        clipboard.set_text(text).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
}

/// Reads text content from the system clipboard.
///
/// Used by the Shift+Paste override on macOS where
/// `navigator.clipboard.readText()` triggers a permission prompt.
#[tauri::command]
pub async fn read_clipboard_text() -> Result<String, UiError> {
    run_blocking(|| {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        clipboard
            .get_text()
            .map_err(|e| e.to_string())
            .map_err(UiError::from)
    })
    .await
}

/// Begin an OS drag from the stash.
///
/// Deliberately **not** `async`: on Windows this ends in `DoDragDrop`, which must run on
/// the thread that owns the window and runs its own modal message loop until the drop
/// completes. Moving it to a worker would break dragging outright. The trade-off is that
/// a drag which never receives its mouse-up holds the UI thread, so the work done before
/// the drag call is kept minimal.
#[tauri::command]
pub fn start_drag(window: tauri::Window, text: String, files: Vec<String>) -> Result<(), UiError> {
    log::debug!("Starting drag with {} files", files.len());

    let items = if !files.is_empty() {
        let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        drag::DragItem::Files(paths)
    } else {
        // Create temporary text file for text-only stashes
        let cache_dir = get_app_dir().join("cache").join("drags");
        let _ = fs::create_dir_all(&cache_dir);

        // Use a hash or sanitized content for filename
        let safe_name = text
            .chars()
            .take(20)
            .filter(|c| c.is_alphanumeric())
            .collect::<String>();
        let filename = if safe_name.is_empty() {
            "stash.txt".to_string()
        } else {
            format!("{}.txt", safe_name)
        };
        let temp_path = cache_dir.join(filename);

        if let Err(e) = fs::write(&temp_path, &text) {
            log::error!("Failed to write temp drag file: {}", e);
            return Err("Failed to create drag data".into());
        }

        drag::DragItem::Files(vec![temp_path])
    };

    let image = drag::Image::Raw(vec![]);

    #[cfg(target_os = "linux")]
    {
        let gtk_window = window.gtk_window().map_err(|e| e.to_string())?;
        drag::start_drag(&gtk_window, items, image, |_, _| {}, Default::default())
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "linux"))]
    {
        drag::start_drag(&window, items, image, |_, _| {}, Default::default())
            .map_err(|e| e.to_string())?;
    }

    Ok(())
}

// Basic list of terminal/CLI applications
const CLI_APPS: &[&str] = &[
    "alacritty",
    "iterm2",
    "terminal",
    "powershell",
    "cmd",
    "wsl",
    "bash",
    "zsh",
    "fish",
    "windowsterminal",
    "conhost",
    "warp",
    "hyper",
];

#[tauri::command]
pub fn get_smart_transfer_target(state: State<Arc<Mutex<TrackerState>>>) -> String {
    let state = lock_or_recover(&state);
    if let Some(app) = &state.last_external_app {
        let lower = app.process_name.to_lowercase();
        // aggressive matching
        for cli in CLI_APPS {
            if lower.contains(cli) {
                return "CLI".into();
            }
        }
    }
    "GUI".into()
}

/// Reveal a file in the platform file manager.
///
/// `async` because `canonicalize` blocks on a disconnected network path or a removed
/// drive, and on the main thread that freezes the window itself.
#[tauri::command]
pub async fn show_in_folder(path: String) {
    let _ = tauri::async_runtime::spawn_blocking(move || show_in_folder_blocking(path)).await;
}

/// Whether the file manager may be opened at `path`: a file Stashpad keeps, or one the user
/// handed over. A path in a stash may have come from another device, and on Windows a
/// network path is enough to send the user's sign-in to whoever is named in it.
fn may_reveal(path: &Path) -> bool {
    crate::handover::is_handed_over(path) || is_inside_cache(path)
}

fn show_in_folder_blocking(path: String) {
    let file_path = Path::new(&path);
    if !may_reveal(file_path) {
        log::warn!("Refused to show a file that is not one of Stashpad's");
        return;
    }
    let canonical = match file_path.canonicalize() {
        Ok(p) => p,
        Err(_) => return, // Silently fail if path doesn't exist
    };

    // Windows and macOS select the file itself; Linux has no portable way to, so it opens
    // the folder instead and needs no string form of the path.
    #[cfg(target_os = "windows")]
    {
        let safe_path = canonical.to_string_lossy();
        let _ = std::process::Command::new("explorer")
            .args(["/select,", &safe_path])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let safe_path = canonical.to_string_lossy();
        let _ = std::process::Command::new("open")
            .args(["-R", &safe_path])
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(parent) = canonical.parent() {
            let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
        }
    }
}

/// Checks if the app has macOS Screen Recording permission.
/// This is required for `active-win-pos-rs` to read window titles.
/// Returns `true` on non-macOS platforms (permission not needed).
#[tauri::command]
pub fn check_screen_recording_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        // Use FFI to call CGPreflightScreenCaptureAccess from CoreGraphics
        extern "C" {
            fn CGPreflightScreenCaptureAccess() -> bool;
        }
        // Safety: This is a well-known CoreGraphics API that returns a simple bool
        unsafe { CGPreflightScreenCaptureAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true // Permission not required on other platforms
    }
}

/// Opens macOS System Settings to the Screen Recording permission pane.
/// No-op on non-macOS platforms.
#[tauri::command]
pub fn open_macos_screen_recording_settings() {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn();
    }
}

/// Whether this is Windows 10 rather than 11, resolved once per process.
///
/// The answer cannot change while the app is running, but this ran a `cmd /c ver`
/// subprocess on the main thread on every call - and it is called on both the app mount
/// and the settings mount. Process creation under AV or EDR is not cheap.
static IS_WINDOWS_10: OnceLock<bool> = OnceLock::new();

#[tauri::command]
pub async fn is_windows_10() -> bool {
    if let Some(cached) = IS_WINDOWS_10.get() {
        return *cached;
    }
    let detected = tauri::async_runtime::spawn_blocking(detect_windows_10)
        .await
        .unwrap_or(false);
    *IS_WINDOWS_10.get_or_init(|| detected)
}

fn detect_windows_10() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let output = Command::new("cmd")
            .args(["/c", "ver"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        if let Ok(o) = output {
            let s = String::from_utf8_lossy(&o.stdout);
            // Format: Microsoft Windows [Version 10.0.xxxxx.xxx]
            // We look for "Version 10.0." and then the build number
            if let Some(ver_idx) = s.find("Version 10.0.") {
                let start = ver_idx + "Version 10.0.".len();
                let rest = &s[start..];
                // rest starts with build number, e.g. "19045.3693]"
                // find the next dot or closing bracket
                let end = rest
                    .find('.')
                    .or_else(|| rest.find(']'))
                    .unwrap_or(rest.len());
                if let Ok(build) = rest[..end].parse::<u32>() {
                    // Windows 11 starts at build 22000
                    return build < 22000;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Enable or disable launch-at-login. Registry (or launch agent) I/O, so off-thread.
#[tauri::command]
pub async fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<(), UiError> {
    run_blocking(move || {
        use tauri_plugin_autostart::ManagerExt;

        let autostart_manager = app.autolaunch();

        if enabled {
            autostart_manager
                .enable()
                .map_err(|e| format!("Failed to enable autostart: {}", e))?;
            log::info!("Autostart enabled");
        } else {
            autostart_manager
                .disable()
                .map_err(|e| format!("Failed to disable autostart: {}", e))?;
            log::info!("Autostart disabled");
        }

        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn get_autostart_enabled(app: tauri::AppHandle) -> Result<bool, UiError> {
    run_blocking(move || {
        use tauri_plugin_autostart::ManagerExt;

        let autostart_manager = app.autolaunch();
        autostart_manager
            .is_enabled()
            .map_err(|e| format!("Failed to check autostart status: {}", e).into())
    })
    .await
}

#[tauri::command]
pub fn check_apple_intelligence_available() -> Result<bool, UiError> {
    #[cfg(all(target_os = "macos", feature = "macos-apple-intelligence"))]
    {
        use fm_rs::SystemLanguageModel;
        let model = SystemLanguageModel::new().map_err(|e| e.to_string())?;
        match model.ensure_available() {
            Ok(_) => Ok(true),
            Err(_) => Ok(false),
        }
    }
    #[cfg(any(not(target_os = "macos"), not(feature = "macos-apple-intelligence")))]
    {
        Ok(false)
    }
}

#[tauri::command]
pub async fn apple_intelligence_enhance(
    content: String,
    system_prompt: String,
) -> Result<String, UiError> {
    #[cfg(all(target_os = "macos", feature = "macos-apple-intelligence"))]
    {
        use fm_rs::{GenerationOptions, Session, SystemLanguageModel};
        let model = SystemLanguageModel::new().map_err(|e| e.to_string())?;
        let session =
            Session::with_instructions(&model, &system_prompt).map_err(|e| e.to_string())?;
        let response = session
            .respond(&content, &GenerationOptions::default())
            .map_err(|e| e.to_string())?;
        Ok(response.content().to_string())
    }
    #[cfg(any(not(target_os = "macos"), not(feature = "macos-apple-intelligence")))]
    {
        let _ = content;
        let _ = system_prompt;
        Err("Apple Intelligence is not available in this build".into())
    }
}

#[tauri::command]
pub fn get_system_prompt() -> String {
    let path = get_system_prompt_path();
    if path.exists() {
        fs::read_to_string(path).unwrap_or_else(|_| DEFAULT_SYSTEM_PROMPT.to_string())
    } else {
        DEFAULT_SYSTEM_PROMPT.to_string()
    }
}

#[tauri::command]
pub fn get_system_prompt_path_str() -> String {
    get_system_prompt_path().to_string_lossy().to_string()
}

#[tauri::command]
pub fn check_system_prompt_exists() -> bool {
    get_system_prompt_path().exists()
}

#[tauri::command]
pub fn create_system_prompt_file() -> Result<(), UiError> {
    let path = get_system_prompt_path();
    if !path.exists() {
        fs::write(path, DEFAULT_SYSTEM_PROMPT).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn open_system_prompt_file() {
    let path = get_system_prompt_path();
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(&path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(&path).spawn();
    }
}

#[tauri::command]
pub fn get_previous_app_info(state: State<Arc<Mutex<TrackerState>>>) -> AppContext {
    let state = lock_or_recover(&state);
    if let Some(app) = &state.last_external_app {
        let mut app_ctx = app.clone();
        app_ctx.detected_context_id = state.current_context_id.clone();
        app_ctx
    } else {
        AppContext {
            window_title: "".into(),
            process_name: "".into(),
            detected_context_id: None,
        }
    }
}

#[cfg(test)]
mod reserve_unique_path_tests {
    use super::reserve_unique_path;
    use std::fs;

    /// The component the caller actually gets, for asserting on names rather than paths.
    fn name_of(path: &std::path::Path) -> String {
        path.file_name().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn a_free_name_is_used_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = reserve_unique_path(dir.path(), "image.png").unwrap();
        assert_eq!(name_of(&path), "image.png");
        assert!(
            path.exists(),
            "the reservation is a real file, not just a name"
        );
    }

    #[test]
    fn a_taken_name_gets_a_numeric_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let first = reserve_unique_path(dir.path(), "image.png").unwrap();
        fs::write(&first, b"first").unwrap();

        let second = reserve_unique_path(dir.path(), "image.png").unwrap();
        assert_eq!(name_of(&second), "image (1).png");

        // The whole point: the first file's bytes are still there.
        assert_eq!(fs::read(&first).unwrap(), b"first");
    }

    #[test]
    fn repeated_collisions_keep_counting() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..5)
            .map(|_| name_of(&reserve_unique_path(dir.path(), "image.png").unwrap()))
            .collect();

        assert_eq!(
            names,
            vec![
                "image.png",
                "image (1).png",
                "image (2).png",
                "image (3).png",
                "image (4).png"
            ]
        );
        for name in &names {
            assert!(dir.path().join(name).exists());
        }
    }

    #[test]
    fn a_name_without_an_extension_keeps_the_suffix_last() {
        let dir = tempfile::tempdir().unwrap();
        reserve_unique_path(dir.path(), "README").unwrap();
        let second = reserve_unique_path(dir.path(), "README").unwrap();
        assert_eq!(name_of(&second), "README (1)");
    }

    #[test]
    fn a_dotfile_is_all_stem() {
        let dir = tempfile::tempdir().unwrap();
        reserve_unique_path(dir.path(), ".gitignore").unwrap();
        let second = reserve_unique_path(dir.path(), ".gitignore").unwrap();

        // Treating the leading dot as an extension separator would give ". (1)gitignore",
        // which is both unrecognisable and a different file type.
        assert_eq!(name_of(&second), ".gitignore (1)");
    }

    #[test]
    fn a_very_long_name_stays_within_the_filesystem_limit() {
        let dir = tempfile::tempdir().unwrap();
        let long = format!("{}.png", "a".repeat(400));

        let first = reserve_unique_path(dir.path(), &long).unwrap();
        let first_name = name_of(&first);
        assert!(
            first_name.chars().count() <= 200,
            "got {} chars",
            first_name.chars().count()
        );
        assert!(
            first_name.ends_with(".png"),
            "the extension decides the mime type"
        );

        // The truncated name now collides with itself, which is the case that would fail
        // with a "file name too long" error rather than retrying.
        let second = reserve_unique_path(dir.path(), &long).unwrap();
        assert_ne!(first, second);
        assert!(name_of(&second).chars().count() <= 200);
        assert!(name_of(&second).ends_with(".png"));
    }

    /// Linux counts bytes, and 200 of these are 600.
    #[test]
    fn a_long_name_of_wide_characters_stays_within_the_limit_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = reserve_unique_path(dir.path(), &format!("{}.png", "暂".repeat(200))).unwrap();
        assert!(name_of(&path).len() <= 200);
        assert!(name_of(&path).ends_with("暂.png"));
    }

    #[test]
    fn a_name_windows_does_not_allow_is_made_to_fit() {
        let dir = tempfile::tempdir().unwrap();
        for (name, expected) in [
            ("Was ist das?.png", "Was ist das_.png"),
            ("Bildschirmfoto 10:42:07.png", "Bildschirmfoto 10_42_07.png"),
            ("a<b>|c*.txt", "a_b__c_.txt"),
        ] {
            let path = reserve_unique_path(dir.path(), name).unwrap();
            assert_eq!(name_of(&path), expected);
            assert!(path.is_file());
        }
    }

    #[test]
    fn a_name_carrying_a_directory_cannot_escape_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = reserve_unique_path(dir.path(), "../escaped.png").unwrap();
        assert_eq!(path.parent().unwrap(), dir.path());
        assert_eq!(name_of(&path), "escaped.png");
    }

    #[test]
    fn an_empty_name_falls_back_rather_than_failing() {
        let dir = tempfile::tempdir().unwrap();
        let path = reserve_unique_path(dir.path(), "   ").unwrap();
        assert_eq!(name_of(&path), "unknown_file");
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_installation, InstallSignals};

    /// Only the path varies in most cases; the flags default to "no special signal".
    fn signals(exe_path: &str) -> InstallSignals<'_> {
        InstallSignals {
            exe_path,
            mas_receipt: false,
            appx_manifest: false,
            appimage_env: false,
        }
    }

    #[test]
    fn plain_install_is_standalone() {
        assert_eq!(
            classify_installation(&signals(
                "/applications/stashpad.app/contents/macos/stashpad"
            )),
            "standalone"
        );
        assert_eq!(
            classify_installation(&signals(r"c:\program files\stashpad\stashpad.exe")),
            "standalone"
        );
    }

    #[test]
    fn mas_receipt_wins_over_the_path() {
        // A store copy sits at an ordinary path, so the receipt is the only thing that
        // distinguishes it - and getting this wrong offers a sandboxed bundle a self-update.
        let mut s = signals("/applications/stashpad.app/contents/macos/stashpad");
        s.mas_receipt = true;
        assert_eq!(classify_installation(&s), "macappstore");
    }

    #[test]
    fn windowsapps_needs_a_manifest_to_be_the_store() {
        let path = r"c:\program files\windowsapps\stashpad_1.6.3_x64__abc\stashpad.exe";
        assert_eq!(classify_installation(&signals(path)), "winget");

        let mut s = signals(path);
        s.appx_manifest = true;
        assert_eq!(classify_installation(&s), "msstore");
    }

    #[test]
    fn package_managers_are_recognised() {
        assert_eq!(
            classify_installation(&signals(
                r"c:\users\nico\scoop\apps\stashpad\current\stashpad.exe"
            )),
            "scoop"
        );
        assert_eq!(
            classify_installation(&signals(
                "/usr/local/caskroom/stashpad/1.6.3/stashpad.app/contents/macos/stashpad"
            )),
            "homebrew"
        );
        assert_eq!(
            classify_installation(&signals("/opt/homebrew/bin/stashpad")),
            "homebrew"
        );
    }

    #[test]
    fn appimage_env_marks_a_self_updatable_build() {
        let mut s = signals("/tmp/.mount_stashpXYZ/usr/bin/stashpad");
        s.appimage_env = true;
        assert_eq!(classify_installation(&s), "appimage");
    }
}
