use serde::{Deserialize, Serialize};
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent,
};

use crate::{set_lyrics_visible_flag, AppState};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowPreferences {
    #[serde(default)]
    bot: WindowPreference,
    #[serde(default)]
    lyrics: WindowPreference,
}

impl WindowPreferences {
    pub fn lyrics_visible_or_default(&self) -> bool {
        self.lyrics.visible.unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WindowPreference {
    // Missing visibility preserves the first-run behavior of showing both windows.
    visible: Option<bool>,
    bounds: Option<WindowBounds>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct WindowBounds {
    x: i32,
    y: i32,
    width: f64,
    height: f64,
}

fn read_bounds(window: &WebviewWindow) -> Option<WindowBounds> {
    if window.is_minimized().ok()? || window.is_maximized().ok()? {
        return None;
    }
    let position = window.outer_position().ok()?;
    let size: LogicalSize<f64> = window
        .inner_size()
        .ok()?
        .to_logical(window.scale_factor().ok()?);
    (size.width > 0.0 && size.height > 0.0).then_some(WindowBounds {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    })
}

fn persist_bounds(app: &AppHandle, bot: Option<WindowBounds>, lyrics: Option<WindowBounds>) {
    let to_save = {
        let state = app.state::<Mutex<AppState>>();
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        let prefs = &mut state.settings.windows;
        let mut changed = false;
        if bot.is_some() && prefs.bot.bounds != bot {
            prefs.bot.bounds = bot;
            changed = true;
        }
        if lyrics.is_some() && prefs.lyrics.bounds != lyrics {
            prefs.lyrics.bounds = lyrics;
            changed = true;
        }
        changed.then(|| (state.settings.clone(), state.media_dir.clone()))
    };
    if let Some((settings, media_dir)) = to_save {
        settings.save(&media_dir);
    }
}

pub fn save_bounds(app: &AppHandle) {
    let bot = app.get_webview_window("bot").as_ref().and_then(read_bounds);
    let lyrics = app
        .get_webview_window("lyrics")
        .as_ref()
        .and_then(read_bounds);
    persist_bounds(app, bot, lyrics);
}

pub fn set_visible(app: &AppHandle, label: &str, visible: bool) -> bool {
    if visible && crate::lyric_dock::set_mode(app, None).is_err() {
        return false;
    }
    let Some(window) = app.get_webview_window(label) else {
        return false;
    };
    let result = if visible {
        window.show()
    } else {
        window.hide()
    };
    if result.is_err() {
        return false;
    }
    if label == "lyrics" {
        set_lyrics_visible_flag(visible);
    }
    if visible {
        let _ = window.set_focus();
    }
    let to_save = {
        let state = app.state::<Mutex<AppState>>();
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        let prefs = &mut state.settings.windows;
        let preference = match label {
            "bot" => &mut prefs.bot,
            "lyrics" => &mut prefs.lyrics,
            _ => return visible,
        };
        if preference.visible != Some(visible) {
            preference.visible = Some(visible);
            Some((state.settings.clone(), state.media_dir.clone()))
        } else {
            None
        }
    };
    if let Some((settings, media_dir)) = to_save {
        settings.save(&media_dir);
    }
    visible
}

pub fn toggle(app: &AppHandle, label: &str) -> bool {
    app.get_webview_window(label)
        .is_some_and(|window| set_visible(app, label, !window.is_visible().unwrap_or(false)))
}

fn fit_bounds(
    bounds: WindowBounds,
    origin: PhysicalPosition<i32>,
    area: PhysicalSize<u32>,
    scale: f64,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let size = LogicalSize::new(bounds.width, bounds.height).to_physical::<u32>(scale);
    let size = PhysicalSize::new(
        size.width.clamp(1, area.width),
        size.height.clamp(1, area.height),
    );
    let position = PhysicalPosition::new(
        bounds
            .x
            .clamp(origin.x, origin.x + (area.width - size.width) as i32),
        bounds
            .y
            .clamp(origin.y, origin.y + (area.height - size.height) as i32),
    );
    (position, size)
}

fn restore(window: &WebviewWindow, preference: WindowPreference, default_x: f64, default_y: f64) {
    let monitor = preference
        .bounds
        .and_then(|bounds| {
            window
                .monitor_from_point(f64::from(bounds.x), f64::from(bounds.y))
                .ok()
                .flatten()
        })
        .or_else(|| window.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        if area.size.width > 0 && area.size.height > 0 {
            let scale = monitor.scale_factor();
            let bounds = preference
                .bounds
                .filter(|bounds| bounds.width > 0.0 && bounds.height > 0.0)
                .unwrap_or(WindowBounds {
                    x: area.position.x + area.size.width as i32 / 2 + (default_x * scale) as i32,
                    y: area.position.y + area.size.height as i32 / 2 + (default_y * scale) as i32,
                    width: if window.label() == "bot" {
                        264.0
                    } else {
                        420.0
                    },
                    height: if window.label() == "bot" {
                        264.0
                    } else {
                        470.0
                    },
                });
            let (position, size) = fit_bounds(bounds, area.position, area.size, scale);
            let _ = window.set_position(position);
            if window.label() == "lyrics" {
                let _ = window.set_size(size);
            }
        }
    }
}

pub fn show_saved_windows(app: &AppHandle) {
    let prefs = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .settings
        .windows
        .clone();
    for (label, preference) in [("bot", prefs.bot), ("lyrics", prefs.lyrics)] {
        let show = preference.visible.unwrap_or(true);
        if label == "lyrics" {
            set_lyrics_visible_flag(show);
        }
        if show {
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.show();
            }
        }
    }
}

pub fn setup(app: &AppHandle) {
    let prefs = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .settings
        .windows
        .clone();
    let windows = [
        (
            app.get_webview_window("lyrics"),
            prefs.lyrics,
            -66.0,
            -235.0,
        ),
        (app.get_webview_window("bot"), prefs.bot, -350.0, -132.0),
    ];
    let (changed, pending) = mpsc::channel();
    for (window, prefs, x, y) in windows {
        let Some(window) = window else { continue };
        restore(&window, prefs, x, y);
        let changed = changed.clone();
        window.on_window_event(move |event| {
            if matches!(
                event,
                WindowEvent::Moved(_)
                    | WindowEvent::Resized(_)
                    | WindowEvent::ScaleFactorChanged { .. }
            ) {
                let _ = changed.send(());
            }
        });
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        while pending.recv().is_ok() {
            while pending.recv_timeout(Duration::from_millis(350)).is_ok() {}
            // Query window geometry on UI thread WITHOUT locking AppState, then persist off-UI-thread.
            let (tx, rx) = mpsc::channel();
            let app_ui = handle.clone();
            if handle
                .run_on_main_thread(move || {
                    let bot = app_ui.get_webview_window("bot").as_ref().and_then(read_bounds);
                    let lyrics = app_ui
                        .get_webview_window("lyrics")
                        .as_ref()
                        .and_then(read_bounds);
                    let _ = tx.send((bot, lyrics));
                })
                .is_ok()
            {
                if let Ok((bot, lyrics)) = rx.recv_timeout(Duration::from_millis(800)) {
                    persist_bounds(&handle, bot, lyrics);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_keep_negative_monitor_coordinates_and_logical_size() {
        let bounds = WindowBounds {
            x: -1550,
            y: 50,
            width: 420.0,
            height: 470.0,
        };
        let (position, size) = fit_bounds(
            bounds,
            PhysicalPosition::new(-1920, 0),
            PhysicalSize::new(1920, 1040),
            1.5,
        );
        assert_eq!(position, PhysicalPosition::new(-1550, 50));
        assert_eq!(size, PhysicalSize::new(630, 705));
    }

    #[test]
    fn bounds_fit_the_remaining_work_area_after_a_monitor_is_removed() {
        let bounds = WindowBounds {
            x: -2200,
            y: 1000,
            width: 1200.0,
            height: 470.0,
        };
        let (position, size) = fit_bounds(
            bounds,
            PhysicalPosition::new(0, 24),
            PhysicalSize::new(1000, 700),
            1.0,
        );
        assert_eq!(position, PhysicalPosition::new(0, 254));
        assert_eq!(size, PhysicalSize::new(1000, 470));
    }

    #[test]
    fn settings_save_and_reload_window_preferences_without_erasing_the_profile() {
        use crate::data::AppSettings;
        use std::{fs, time::SystemTime};

        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("singlingo-settings-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("settings.json");
        fs::write(&file, r#"{"study_level":"B2","volume":30}"#).unwrap();
        let mut settings = AppSettings::load(&dir);
        assert_eq!(settings.windows.lyrics.visible, None);
        settings.windows.lyrics.visible = Some(false);
        settings.windows.lyrics.bounds = Some(WindowBounds {
            x: -600,
            y: 40,
            width: 400.0,
            height: 320.0,
        });
        settings.loop_mode = "shuffle".into();
        settings.lyric_dock = Some(crate::lyric_dock::Edge::Bottom);
        settings.last_lyric_dock_edge = crate::lyric_dock::Edge::Bottom;
        settings.try_save(&dir).unwrap();

        let restored = AppSettings::load(&dir);
        assert_eq!(restored.study_level, "B2");
        assert_eq!(restored.volume, 30);
        assert_eq!(restored.loop_mode, "shuffle");
        assert_eq!(restored.lyric_dock, Some(crate::lyric_dock::Edge::Bottom));
        assert_eq!(restored.last_lyric_dock_edge, crate::lyric_dock::Edge::Bottom);
        assert_eq!(restored.windows.lyrics.visible, Some(false));
        assert_eq!(
            restored.windows.lyrics.bounds,
            settings.windows.lyrics.bounds
        );
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
