use serde::{Deserialize, Serialize};
use std::{cell::Cell, mem::size_of, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{
            DefSubclassProc, RemoveWindowSubclass, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM,
            ABE_TOP, ABM_ACTIVATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS,
            ABM_WINDOWPOSCHANGED, ABN_FULLSCREENAPP, ABN_POSCHANGED, APPBARDATA,
        },
        WindowsAndMessaging::{
            PostMessageW, RegisterWindowMessageW, SetWindowPos, ShowWindow, HWND_BOTTOM,
            HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
            SW_HIDE, WM_ACTIVATE, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_NCDESTROY,
            WM_WINDOWPOSCHANGED,
        },
    },
};

use crate::{finish_quiz, window_preferences, AppState};

pub const LABEL: &str = "lyric-dock";
const SUBCLASS_ID: usize = 1;
const SHELL_CALLBACK: u32 = WM_APP + 0x4A0;
const UPDATE_POSITION: u32 = WM_APP + 0x4A1;
const HEIGHT_DIP: u32 = 42;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    #[default]
    Top,
    Bottom,
}

impl Edge {
    fn apply_height(self, rect: &mut RECT, height: i32) {
        match self {
            Self::Top => rect.bottom = rect.top + height,
            Self::Bottom => rect.top = rect.bottom - height,
        }
    }
}

#[derive(Clone, Copy)]
struct Dock {
    hwnd: HWND,
    anchor: HWND,
    edge: Edge,
    proposal: Option<[i32; 4]>,
    taskbar_created: u32,
}

thread_local! {
    // Windows subclassing and all mutations of the AppBar run on the UI thread.
    static ACTIVE: Cell<Option<Dock>> = const { Cell::new(None) };
}

fn appbar_data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    }
}

fn register(hwnd: HWND) -> bool {
    let mut data = appbar_data(hwnd);
    data.uCallbackMessage = SHELL_CALLBACK;
    unsafe { SHAppBarMessage(ABM_NEW, &mut data) != 0 }
}

fn place(show: bool) -> bool {
    let Some(mut dock) = ACTIVE.get() else {
        return false;
    };
    let monitor = unsafe { MonitorFromWindow(dock.anchor, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return false;
    }

    let (mut dpi, mut dpi_y) = (96, 96);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) } < 0 {
        dpi_y = 96;
    }
    let height = (HEIGHT_DIP * dpi_y + 48) as i32 / 96;
    let mut data = appbar_data(dock.hwnd);
    data.uEdge = match dock.edge {
        Edge::Top => ABE_TOP,
        Edge::Bottom => ABE_BOTTOM,
    };
    data.rc = info.rcMonitor;
    dock.edge.apply_height(&mut data.rc, height);
    unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut data) };
    dock.edge.apply_height(&mut data.rc, height);
    let rect = data.rc;
    let proposal = [rect.left, rect.top, rect.right, rect.bottom];
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return false;
    }
    if dock.proposal == Some(proposal) && !show {
        return true;
    }
    unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
    let rect = data.rc;
    let flags = SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { SWP_NOZORDER };
    let positioned = unsafe {
        SetWindowPos(
            dock.hwnd,
            HWND_TOPMOST,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            flags,
        ) != 0
    };
    if positioned {
        dock.proposal = Some(proposal);
        ACTIVE.set(Some(dock));
    }
    positioned
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if let Some(mut dock) = ACTIVE.get().filter(|dock| dock.hwnd == hwnd) {
        match msg {
            SHELL_CALLBACK if wparam as u32 == ABN_POSCHANGED => {
                // Defer negotiation so a shell callback cannot re-enter SHAppBarMessage.
                unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
                return 0;
            }
            SHELL_CALLBACK if wparam as u32 == ABN_FULLSCREENAPP => {
                let order = if lparam == 0 {
                    HWND_TOPMOST
                } else {
                    HWND_BOTTOM
                };
                unsafe {
                    SetWindowPos(
                        hwnd,
                        order,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                    )
                };
                return 0;
            }
            UPDATE_POSITION => {
                place(false);
                return 0;
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                dock.proposal = None;
                ACTIVE.set(Some(dock));
                unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
            }
            WM_ACTIVATE | WM_WINDOWPOSCHANGED => {
                let message = if msg == WM_ACTIVATE {
                    ABM_ACTIVATE
                } else {
                    ABM_WINDOWPOSCHANGED
                };
                unsafe { SHAppBarMessage(message, &mut appbar_data(hwnd)) };
            }
            WM_NCDESTROY => release(),
            _ if msg == dock.taskbar_created && dock.taskbar_created != 0 => {
                if register(hwnd) {
                    dock.proposal = None;
                    ACTIVE.set(Some(dock));
                    unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
                }
            }
            _ => {}
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

pub fn release() {
    if let Some(dock) = ACTIVE.take() {
        unsafe {
            SHAppBarMessage(ABM_REMOVE, &mut appbar_data(dock.hwnd));
            RemoveWindowSubclass(dock.hwnd, Some(on_message), SUBCLASS_ID);
            ShowWindow(dock.hwnd, SW_HIDE);
        }
    }
}

fn activate(app: &AppHandle, edge: Edge) -> Result<(), String> {
    if let Some(mut dock) = ACTIVE.get() {
        let previous = dock;
        dock.edge = edge;
        dock.proposal = None;
        ACTIVE.set(Some(dock));
        if !place(false) {
            ACTIVE.set(Some(Dock {
                proposal: None,
                ..previous
            }));
            place(false);
            return Err("Windows 无法切换歌词条的位置。".into());
        }
        return Ok(());
    }
    let handle = |label| {
        app.get_webview_window(label)
            .and_then(|window| window.hwnd().ok())
            .map(|hwnd| hwnd.0 as HWND)
            .ok_or("无法找到歌词窗口。")
    };
    let hwnd = handle(LABEL)?;
    let anchor = handle("lyrics")?;
    if unsafe { SetWindowSubclass(hwnd, Some(on_message), SUBCLASS_ID, 0) } == 0 {
        return Err("Windows 无法初始化歌词条。".into());
    }
    if !register(hwnd) {
        unsafe { RemoveWindowSubclass(hwnd, Some(on_message), SUBCLASS_ID) };
        return Err("Windows 未能为歌词条预留桌面空间。".into());
    }
    let message: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
    let taskbar_created = unsafe { RegisterWindowMessageW(message.as_ptr()) };
    ACTIVE.set(Some(Dock {
        hwnd,
        anchor,
        edge,
        taskbar_created,
        proposal: None,
    }));
    if !place(true) {
        release();
        return Err("Windows 无法定位歌词条。".into());
    }
    Ok(())
}

pub fn startup(app: &AppHandle, edge: Edge) {
    if activate(app, edge).is_err() {
        app.state::<Mutex<AppState>>()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .lyric_dock = None;
        window_preferences::show_saved_windows(app);
    }
}

pub fn preferred_edge(app: &AppHandle) -> Edge {
    let state = app.state::<Mutex<AppState>>();
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.settings.last_lyric_dock_edge
}

pub fn set_mode(app: &AppHandle, edge: Option<Edge>) -> Result<(), String> {
    let previous = ACTIVE.get().map(|dock| dock.edge);
    if previous == edge {
        return Ok(());
    }
    if let Some(edge) = edge {
        activate(app, edge)?;
    }
    let saved = {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = st.settings.clone();
        settings.lyric_dock = edge;
        if let Some(edge) = edge {
            settings.last_lyric_dock_edge = edge;
        }
        settings
            .try_save(&st.media_dir)
            .map(|()| st.settings = settings)
    };
    if saved.is_err() {
        match previous {
            Some(edge) => {
                let _ = activate(app, edge);
            }
            None => release(),
        }
        return Err("未能保存歌词条设置。".into());
    }
    if edge.is_some() {
        finish_quiz(app.clone(), app.state(), true);
        for label in ["bot", "lyrics"] {
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.hide();
            }
        }
    } else {
        release();
        window_preferences::show_saved_windows(app);
    }
    let _ = app.emit("lyric-dock-mode", edge);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_keeps_its_height_on_the_shell_negotiated_edge() {
        let work_area = RECT {
            left: -1920,
            right: 0,
            top: 20,
            bottom: 1040,
        };
        let mut top = work_area;
        Edge::Top.apply_height(&mut top, 63);
        assert_eq!(
            (top.left, top.right, top.top, top.bottom),
            (-1920, 0, 20, 83)
        );
        let mut bottom = work_area;
        Edge::Bottom.apply_height(&mut bottom, 63);
        assert_eq!(
            (bottom.left, bottom.right, bottom.top, bottom.bottom),
            (-1920, 0, 977, 1040)
        );
    }
}
