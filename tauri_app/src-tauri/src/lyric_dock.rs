use serde::{Deserialize, Serialize};
use std::{
    mem::size_of,
    sync::{mpsc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager};
use windows_sys::{
    core::BOOL,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        Shell::{
            DefSubclassProc, RemoveWindowSubclass, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM,
            ABE_TOP, ABM_ACTIVATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS,
            ABM_WINDOWPOSCHANGED, ABN_FULLSCREENAPP, ABN_POSCHANGED, APPBARDATA,
        },
        WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetCursorPos, GetWindowRect, GetWindowThreadProcessId,
            IsWindowVisible, PostMessageW, RegisterWindowMessageW, SetWindowPos, ShowWindow,
            HWND_BOTTOM, HWND_TOPMOST, SPI_SETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WINDOWPOS, WM_ACTIVATE, WM_APP,
            WM_DISPLAYCHANGE, WM_DPICHANGED, WM_NCDESTROY, WM_SETTINGCHANGE,
            WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING,
        },
    },
    },
};

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

use crate::{finish_quiz_sync, set_lyrics_visible_flag, window_preferences, AppState};

pub const LABEL: &str = "lyric-dock";
const SUBCLASS_ID: usize = 1;
const SHELL_CALLBACK: u32 = WM_APP + 0x4A0;
const UPDATE_POSITION: u32 = WM_APP + 0x4A1;
const HEIGHT_DIP: u32 = 50;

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
    hwnd: isize,
    anchor: isize,
    monitor: isize,
    edge: Edge,
    dragging: bool,
    in_place: bool,
    proposal: Option<[i32; 4]>,
    taskbar_created: u32,
}

static DRAG_LOOP_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static ACTIVE: Mutex<Option<Dock>> = Mutex::new(None);

fn lock_active() -> std::sync::MutexGuard<'static, Option<Dock>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

fn active_dock() -> Option<Dock> {
    *lock_active()
}

fn set_active_dock(dock: Option<Dock>) {
    *lock_active() = dock;
}

fn run_on_ui_thread<R, F>(app: &AppHandle, f: F) -> Result<R, String>
where
    R: Send + 'static,
    F: FnOnce(&AppHandle) -> R + Send + 'static,
{
    let ui_tid = active_dock()
        .map(|d| d.hwnd as HWND)
        .or_else(|| {
            app.get_webview_window(LABEL)
                .and_then(|w| w.hwnd().ok())
                .map(|h| h.0 as HWND)
        })
        .or_else(|| {
            app.get_webview_window("lyrics")
                .and_then(|w| w.hwnd().ok())
                .map(|h| h.0 as HWND)
        })
        .map(|hwnd| unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) })
        .unwrap_or(0);
    let cur_tid = unsafe { GetCurrentThreadId() };
    if ui_tid != 0 && ui_tid == cur_tid {
        return Ok(f(app));
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let app_cb = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(f(&app_cb));
    })
    .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|_| "歌词条主线程操作未完成。".to_string())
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

fn unregister(hwnd: HWND) {
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut appbar_data(hwnd));
    }
}

fn reregister(hwnd: HWND) -> bool {
    unregister(hwnd);
    register(hwnd)
}

unsafe extern "system" fn collect_taskbar_enum(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut class_buf = [0u16; 64];
    let len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
    if len <= 0 {
        return 1;
    }
    let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
    if class_name == "Shell_TrayWnd" || class_name == "Shell_SecondaryTrayWnd" {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) != 0 {
            let rects = &mut *(lparam as *mut Vec<RECT>);
            rects.push(rect);
        }
    }
    1
}

fn collect_taskbar_rects(monitor: HMONITOR) -> Vec<RECT> {
    let mut all = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect_taskbar_enum),
            (&mut all as *mut Vec<RECT>) as LPARAM,
        );
    }
    let mut monitor_info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut monitor_info) } == 0 {
        return all;
    }
    let mr = monitor_info.rcMonitor;
    all.into_iter()
        .filter(|tr| {
            let cx = (tr.left + tr.right) / 2;
            let cy = (tr.top + tr.bottom) / 2;
            (cx >= mr.left && cx < mr.right && cy >= mr.top && cy < mr.bottom)
                || (tr.right > mr.left
                    && tr.left < mr.right
                    && tr.bottom > mr.top
                    && tr.top < mr.bottom)
        })
        .collect()
}

fn sanitize_edge_rect_for_taskbar(
    monitor_rect: RECT,
    taskbar_rects: &[RECT],
    edge: Edge,
    queried_rc: RECT,
    height: i32,
) -> RECT {
    let mut left_bound = monitor_rect.left;
    let mut top_bound = monitor_rect.top;
    let mut right_bound = monitor_rect.right;
    let mut bottom_bound = monitor_rect.bottom;
    let mid_x = (monitor_rect.left + monitor_rect.right) / 2;
    let mid_y = (monitor_rect.top + monitor_rect.bottom) / 2;

    // Only real docked taskbars (>= 8px thickness inside the monitor) should reserve space between
    // our Bar and the monitor border; stale/phantom self-reservations never belong there.
    for &tb in taskbar_rects {
        let h_overlap = tb.left < monitor_rect.right && tb.right > monitor_rect.left;
        let v_overlap = tb.top < monitor_rect.bottom && tb.bottom > monitor_rect.top;
        if h_overlap && tb.top <= monitor_rect.top + 4 && tb.bottom < mid_y {
            let thickness = tb.bottom - monitor_rect.top;
            if thickness >= 8 {
                top_bound = top_bound.max(tb.bottom);
            }
        }
        if h_overlap && tb.bottom >= monitor_rect.bottom - 4 && tb.top > mid_y {
            let thickness = monitor_rect.bottom - tb.top;
            if thickness >= 8 {
                bottom_bound = bottom_bound.min(tb.top);
            }
        }
        if v_overlap && tb.left <= monitor_rect.left + 4 && tb.right < mid_x {
            let thickness = tb.right - monitor_rect.left;
            if thickness >= 8 {
                left_bound = left_bound.max(tb.right);
            }
        }
        if v_overlap && tb.right >= monitor_rect.right - 4 && tb.left > mid_x {
            let thickness = monitor_rect.right - tb.left;
            if thickness >= 8 {
                right_bound = right_bound.min(tb.left);
            }
        }
    }

    let mut rect = RECT {
        left: queried_rc.left.max(left_bound).min(monitor_rect.right),
        top: queried_rc.top,
        right: queried_rc.right.min(right_bound).max(monitor_rect.left),
        bottom: queried_rc.bottom,
    };
    if rect.left > left_bound {
        rect.left = left_bound;
    }
    if rect.right < right_bound {
        rect.right = right_bound;
    }
    match edge {
        Edge::Top => rect.top = top_bound,
        Edge::Bottom => rect.bottom = bottom_bound,
    }
    edge.apply_height(&mut rect, height);
    rect
}

fn current_window_rect(hwnd: HWND) -> Option<[i32; 4]> {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
        Some([rect.left, rect.top, rect.right, rect.bottom])
    } else {
        None
    }
}

fn clamp_windowpos_to_proposal(wp: &mut WINDOWPOS, proposal: [i32; 4]) {
    let [left, top, right, bottom] = proposal;
    if (wp.flags & SWP_NOMOVE) == 0 {
        wp.x = left;
        wp.y = top;
    }
    if (wp.flags & SWP_NOSIZE) == 0 {
        wp.cx = right - left;
        wp.cy = bottom - top;
    }
}

fn should_reposition_dock(
    cached_proposal: Option<[i32; 4]>,
    next_proposal: [i32; 4],
    actual_rect: Option<[i32; 4]>,
    show: bool,
) -> (bool, bool) {
    let actual_matches = actual_rect == Some(next_proposal);
    if cached_proposal == Some(next_proposal) && !show {
        (false, !actual_matches)
    } else {
        (true, true)
    }
}

fn place(show: bool) -> bool {
    let Some(mut dock) = active_dock() else {
        return false;
    };
    if dock.in_place || dock.dragging {
        return true;
    }
    let hwnd = dock.hwnd as HWND;
    let anchor = dock.anchor as HWND;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut monitor = dock.monitor as HMONITOR;
    if monitor.is_null() || unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        monitor = unsafe { MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST) };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return false;
        }
        dock.monitor = monitor as isize;
        set_active_dock(Some(dock));
    }

    let (mut dpi, mut dpi_y) = (96, 96);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) } < 0 {
        dpi_y = 96;
    }
    let height = (HEIGHT_DIP * dpi_y + 48) as i32 / 96;
    let mut data = appbar_data(hwnd);
    data.uEdge = match dock.edge {
        Edge::Top => ABE_TOP,
        Edge::Bottom => ABE_BOTTOM,
    };
    data.rc = info.rcMonitor;
    dock.edge.apply_height(&mut data.rc, height);
    unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut data) };
    let taskbars = collect_taskbar_rects(monitor);
    data.rc = sanitize_edge_rect_for_taskbar(info.rcMonitor, &taskbars, dock.edge, data.rc, height);
    let rect = data.rc;
    let proposal = [rect.left, rect.top, rect.right, rect.bottom];
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return false;
    }
    let actual_rect = current_window_rect(hwnd);
    let (needs_appbar, needs_window) =
        should_reposition_dock(dock.proposal, proposal, actual_rect, show);
    if !needs_appbar && !needs_window {
        return true;
    }

    let previous_proposal = dock.proposal;
    dock.proposal = Some(proposal);
    dock.in_place = true;
    set_active_dock(Some(dock));

    let final_rect = if needs_appbar {
        unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
        sanitize_edge_rect_for_taskbar(info.rcMonitor, &taskbars, dock.edge, data.rc, height)
    } else {
        rect
    };
    let final_proposal = [
        final_rect.left,
        final_rect.top,
        final_rect.right,
        final_rect.bottom,
    ];
    let flags = SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { SWP_NOZORDER };
    let positioned = unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            final_rect.left,
            final_rect.top,
            final_rect.right - final_rect.left,
            final_rect.bottom - final_rect.top,
            flags,
        ) != 0
    };

    if let Some(mut current) = active_dock().filter(|d| d.hwnd == dock.hwnd) {
        current.in_place = false;
        current.proposal = if positioned {
            Some(final_proposal)
        } else {
            previous_proposal
        };
        set_active_dock(Some(current));
    }
    if positioned {
        unsafe { SHAppBarMessage(ABM_WINDOWPOSCHANGED, &mut appbar_data(hwnd)) };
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
    if let Some(mut dock) = active_dock().filter(|dock| dock.hwnd as HWND == hwnd) {
        if dock.dragging {
            if msg == WM_NCDESTROY {
                release();
            }
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        match msg {
            SHELL_CALLBACK if wparam as u32 == ABN_POSCHANGED => {
                if !dock.in_place {
                    // Defer negotiation so a shell callback cannot re-enter SHAppBarMessage.
                    unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
                }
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
                set_active_dock(Some(dock));
                unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
            }
            WM_SETTINGCHANGE if wparam as u32 == SPI_SETWORKAREA => {
                if !dock.in_place {
                    unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
                }
            }
            WM_WINDOWPOSCHANGING => {
                if !dock.in_place && lparam != 0 {
                    if let Some(proposal) = dock.proposal {
                        // Prevent SPI_SETWORKAREA (xxxDesktopRecalc) from pushing the docked AppBar into rcWork.
                        let wp = unsafe { &mut *(lparam as *mut WINDOWPOS) };
                        clamp_windowpos_to_proposal(wp, proposal);
                    }
                }
            }
            WM_ACTIVATE | WM_WINDOWPOSCHANGED => {
                if !dock.in_place {
                    let message = if msg == WM_ACTIVATE {
                        ABM_ACTIVATE
                    } else {
                        ABM_WINDOWPOSCHANGED
                    };
                    unsafe { SHAppBarMessage(message, &mut appbar_data(hwnd)) };
                    if msg == WM_WINDOWPOSCHANGED {
                        if let Some(proposal) = dock.proposal {
                            if current_window_rect(hwnd) != Some(proposal) {
                                unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
                            }
                        }
                    }
                }
            }
            WM_NCDESTROY => release(),
            _ if msg == dock.taskbar_created && dock.taskbar_created != 0 => {
                if register(hwnd) {
                    dock.proposal = None;
                    set_active_dock(Some(dock));
                    unsafe { PostMessageW(hwnd, UPDATE_POSITION, 0, 0) };
                }
            }
            _ => {}
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

pub fn release() {
    let taken = {
        let mut guard = lock_active();
        guard.take()
    };
    if let Some(dock) = taken {
        let hwnd = dock.hwnd as HWND;
        unsafe {
            SHAppBarMessage(ABM_REMOVE, &mut appbar_data(hwnd));
            RemoveWindowSubclass(hwnd, Some(on_message), SUBCLASS_ID);
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn saved_monitor_handle(app: &AppHandle) -> isize {
    let saved = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .lyric_dock_monitor;
    if let Some([mx, my]) = saved {
        unsafe {
            MonitorFromPoint(
                POINT {
                    x: mx.saturating_add(64),
                    y: my.saturating_add(64),
                },
                MONITOR_DEFAULTTONEAREST,
            ) as isize
        }
    } else {
        0
    }
}

fn activate(app: &AppHandle, edge: Edge) -> Result<(), String> {
    if let Some(mut dock) = active_dock() {
        let previous = dock;
        if dock.edge != edge {
            let _ = reregister(dock.hwnd as HWND);
        }
        dock.edge = edge;
        dock.proposal = None;
        dock.in_place = false;
        set_active_dock(Some(dock));
        if !place(false) {
            if previous.edge != edge {
                let _ = reregister(previous.hwnd as HWND);
            }
            set_active_dock(Some(Dock {
                proposal: None,
                in_place: false,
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
    set_active_dock(Some(Dock {
        hwnd: hwnd as isize,
        anchor: anchor as isize,
        monitor: saved_monitor_handle(app),
        edge,
        dragging: false,
        in_place: false,
        taskbar_created,
        proposal: None,
    }));
    if !place(true) {
        release();
        return Err("Windows 无法定位歌词条。".into());
    }
    Ok(())
}

fn save_dock_location(app: &AppHandle, edge: Edge, monitor_rect: RECT) {
    let (settings, media_dir) = {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = st.settings.clone();
        settings.lyric_dock = Some(edge);
        settings.last_lyric_dock_edge = edge;
        settings.lyric_dock_monitor = Some([monitor_rect.left, monitor_rect.top]);
        st.settings = settings.clone();
        (settings, st.media_dir.clone())
    };
    let _ = settings.try_save(&media_dir);
}

fn move_dragged_window(cur_pt: POINT, grab_dip: i32) {
    let Some(dock) = active_dock().filter(|d| d.dragging) else {
        return;
    };
    let hwnd = dock.hwnd as HWND;
    let monitor = unsafe { MonitorFromPoint(cur_pt, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return;
    }
    let (mut dpi_x, mut dpi_y) = (96, 96);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } < 0 {
        dpi_x = 96;
        dpi_y = 96;
    }
    let height = (HEIGHT_DIP * dpi_y + 48) as i32 / 96;
    let mon_w = (info.rcMonitor.right - info.rcMonitor.left).max(360);
    let drag_w = ((920 * dpi_x + 48) as i32 / 96)
        .min((mon_w * 88) / 100)
        .max(400.min(mon_w));
    let offset_x = ((grab_dip * dpi_x as i32 + 48) / 96).clamp(14, (drag_w - 24).max(14));
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            cur_pt.x - offset_x,
            cur_pt.y - height / 2,
            drag_w,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

fn detach_for_drag(cur_pt: POINT, grab_dip: i32) {
    let Some(mut dock) = active_dock() else {
        return;
    };
    dock.dragging = true;
    dock.in_place = false;
    dock.proposal = None;
    set_active_dock(Some(dock));
    unregister(dock.hwnd as HWND);
    move_dragged_window(cur_pt, grab_dip);
}

fn finish_interactive_drag(app: &AppHandle, end_pt: POINT, was_detached: bool) {
    if was_detached {
        if let Some(mut dock) = active_dock() {
            let hwnd = dock.hwnd as HWND;
            dock.dragging = false;
            dock.in_place = false;
            let _ = reregister(hwnd);
            let monitor = unsafe { MonitorFromPoint(end_pt, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
                let mid_y = (info.rcMonitor.top + info.rcMonitor.bottom) / 2;
                let next_edge = if end_pt.y < mid_y {
                    Edge::Top
                } else {
                    Edge::Bottom
                };
                dock.monitor = monitor as isize;
                dock.edge = next_edge;
                dock.proposal = None;
                set_active_dock(Some(dock));
                place(true);
                save_dock_location(app, next_edge, info.rcMonitor);
                let _ = app.emit("lyric-dock-mode", Some(next_edge));
            } else {
                dock.proposal = None;
                set_active_dock(Some(dock));
                place(true);
            }
        }
    }
    let _ = app.emit("lyric-dock-drag-ended", was_detached);
}

pub fn start_interactive_drag(app: &AppHandle, grab_dip_x: f64) -> Result<(), String> {
    if DRAG_LOOP_ACTIVE
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return Ok(());
    }
    let mut start_pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut start_pt) } == 0 {
        DRAG_LOOP_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
        return Err("无法读取鼠标位置。".into());
    }
    let grab_dip = (grab_dip_x.round() as i32).clamp(14, 860);
    let app_bg = app.clone();
    std::thread::spawn(move || {
        let mut detached = false;
        let mut last_pt = start_pt;
        let started_at = std::time::Instant::now();
        while started_at.elapsed() < std::time::Duration::from_secs(30) {
            let down = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0;
            let mut cur_pt = last_pt;
            if unsafe { GetCursorPos(&mut cur_pt) } == 0 {
                cur_pt = last_pt;
            }
            if !down {
                last_pt = cur_pt;
                break;
            }
            let dist = ((cur_pt.x - start_pt.x) as f64).hypot((cur_pt.y - start_pt.y) as f64);
            if !detached && dist >= 5.0 {
                detached = true;
                last_pt = cur_pt;
                let _ = app_bg.run_on_main_thread(move || detach_for_drag(cur_pt, grab_dip));
            } else if detached && (cur_pt.x != last_pt.x || cur_pt.y != last_pt.y) {
                last_pt = cur_pt;
                let _ = app_bg.run_on_main_thread(move || move_dragged_window(cur_pt, grab_dip));
            }
            std::thread::sleep(std::time::Duration::from_millis(14));
        }
        let mut end_pt = last_pt;
        if unsafe { GetCursorPos(&mut end_pt) } == 0 {
            end_pt = last_pt;
        }
        let app_cb = app_bg.clone();
        if app_bg
            .run_on_main_thread(move || {
                finish_interactive_drag(&app_cb, end_pt, detached);
                DRAG_LOOP_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
            })
            .is_err()
        {
            DRAG_LOOP_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    });
    Ok(())
}

pub fn startup(app: &AppHandle, edge: Edge) {
    let ok = run_on_ui_thread(app, move |app| activate(app, edge)).is_ok_and(|res| res.is_ok());
    if !ok {
        app.state::<Mutex<AppState>>()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .lyric_dock = None;
        window_preferences::show_saved_windows(app);
    }
}

fn move_to_point_on_ui(
    app: &AppHandle,
    screen_x: i32,
    screen_y: i32,
    pick_edge: bool,
) -> Result<(), String> {
    let Some(mut dock) = active_dock() else {
        return Ok(());
    };
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: screen_x,
                y: screen_y,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err("未能识别目标屏幕。".into());
    }
    let next_edge = if pick_edge {
        let mid_y = (info.rcMonitor.top + info.rcMonitor.bottom) / 2;
        if screen_y < mid_y {
            Edge::Top
        } else {
            Edge::Bottom
        }
    } else {
        dock.edge
    };
    if dock.monitor == monitor as isize && dock.edge == next_edge {
        return Ok(());
    }
    let previous = dock;
    let _ = reregister(dock.hwnd as HWND);
    dock.monitor = monitor as isize;
    dock.edge = next_edge;
    dock.proposal = None;
    dock.in_place = false;
    set_active_dock(Some(dock));
    if !place(false) {
        let _ = reregister(previous.hwnd as HWND);
        set_active_dock(Some(Dock {
            proposal: None,
            in_place: false,
            ..previous
        }));
        place(false);
        return Err("无法移动歌词条到目标屏幕。".into());
    }
    save_dock_location(app, next_edge, info.rcMonitor);
    let _ = app.emit("lyric-dock-mode", Some(next_edge));
    Ok(())
}

pub fn move_to_point(
    app: &AppHandle,
    screen_x: i32,
    screen_y: i32,
    pick_edge: bool,
) -> Result<(), String> {
    run_on_ui_thread(app, move |app| {
        move_to_point_on_ui(app, screen_x, screen_y, pick_edge)
    })?
}

fn cycle_screen_on_ui(app: &AppHandle) -> Result<(), String> {
    let Some(dock) = active_dock() else {
        return Ok(());
    };
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    if monitors.len() < 2 {
        return Ok(());
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let cur_rect = if dock.monitor != 0
        && unsafe { GetMonitorInfoW(dock.monitor as HMONITOR, &mut info) } != 0
    {
        Some(info.rcMonitor)
    } else {
        None
    };
    let cur_idx = cur_rect
        .and_then(|r| {
            monitors.iter().position(|m| {
                let p = m.position();
                (p.x - r.left).abs() <= 4 && (p.y - r.top).abs() <= 4
            })
        })
        .unwrap_or(0);
    let next = &monitors[(cur_idx + 1) % monitors.len()];
    let pos = next.position();
    let sz = next.size();
    move_to_point_on_ui(
        app,
        pos.x + sz.width as i32 / 2,
        pos.y + sz.height as i32 / 2,
        false,
    )
}

pub fn cycle_screen(app: &AppHandle) -> Result<(), String> {
    run_on_ui_thread(app, cycle_screen_on_ui)?
}

pub fn preferred_edge(app: &AppHandle) -> Edge {
    let state = app.state::<Mutex<AppState>>();
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.settings.last_lyric_dock_edge
}

fn set_mode_on_ui(app: &AppHandle, edge: Option<Edge>) -> Result<(), String> {
    let previous = active_dock().map(|dock| dock.edge);
    if previous == edge {
        return Ok(());
    }
    if let Some(edge) = edge {
        activate(app, edge)?;
    }
    let saved = {
        let (settings, media_dir) = {
            let state = app.state::<Mutex<AppState>>();
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let mut settings = st.settings.clone();
            settings.lyric_dock = edge;
            if let Some(edge) = edge {
                settings.last_lyric_dock_edge = edge;
            }
            st.settings = settings.clone();
            (settings, st.media_dir.clone())
        };
        settings.try_save(&media_dir)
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
        finish_quiz_sync(app, true);
        set_lyrics_visible_flag(false);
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

pub fn set_mode(app: &AppHandle, edge: Option<Edge>) -> Result<(), String> {
    run_on_ui_thread(app, move |app| set_mode_on_ui(app, edge))?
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

    #[test]
    fn edge_switching_clamps_stale_gap_while_respecting_windows_taskbar() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let bottom_taskbar = [RECT {
            left: 0,
            top: 1040,
            right: 1920,
            bottom: 1080,
        }];
        // Switching Bottom -> Top: even if ABM_QUERYPOS shifted top down by 63px (stale reservation),
        // there is no top taskbar, so the Bar clamps flush to monitor top (0..63).
        let stale_top_query = RECT {
            left: 0,
            top: 63,
            right: 1920,
            bottom: 126,
        };
        let top = sanitize_edge_rect_for_taskbar(monitor, &bottom_taskbar, Edge::Top, stale_top_query, 63);
        assert_eq!((top.left, top.top, top.right, top.bottom), (0, 0, 1920, 63));

        // Switching Top -> Bottom: even if ABM_QUERYPOS shifted bottom up by 63px above taskbar,
        // the bottom taskbar is at y=1040..1080, so the Bar clamps flush above taskbar (977..1040).
        let stale_bottom_query = RECT {
            left: 0,
            top: 914,
            right: 1920,
            bottom: 977,
        };
        let bottom =
            sanitize_edge_rect_for_taskbar(monitor, &bottom_taskbar, Edge::Bottom, stale_bottom_query, 63);
        assert_eq!(
            (bottom.left, bottom.top, bottom.right, bottom.bottom),
            (0, 977, 1920, 1040)
        );
    }

    #[test]
    fn windowposchanging_blocks_workarea_recalc_push_and_keeps_zorder_only_updates() {
        let mut top_push = WINDOWPOS {
            x: 0,
            y: 63,
            cx: 1920,
            cy: 63,
            flags: SWP_NOACTIVATE | SWP_NOZORDER,
            ..unsafe { std::mem::zeroed() }
        };
        clamp_windowpos_to_proposal(&mut top_push, [0, 0, 1920, 63]);
        assert_eq!((top_push.x, top_push.y, top_push.cx, top_push.cy), (0, 0, 1920, 63));

        let mut bottom_push = WINDOWPOS {
            x: 0,
            y: 914,
            cx: 1920,
            cy: 63,
            flags: SWP_NOACTIVATE | SWP_NOZORDER,
            ..unsafe { std::mem::zeroed() }
        };
        clamp_windowpos_to_proposal(&mut bottom_push, [0, 977, 1920, 1040]);
        assert_eq!(
            (bottom_push.x, bottom_push.y, bottom_push.cx, bottom_push.cy),
            (0, 977, 1920, 63)
        );

        let mut zorder_only = WINDOWPOS {
            x: 0,
            y: 0,
            cx: 0,
            cy: 0,
            flags: SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            ..unsafe { std::mem::zeroed() }
        };
        clamp_windowpos_to_proposal(&mut zorder_only, [0, 977, 1920, 1040]);
        assert_eq!(
            (zorder_only.x, zorder_only.y, zorder_only.cx, zorder_only.cy),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn reposition_heals_drifted_window_rect_without_re_reserving_appbar() {
        let top = [0, 0, 1920, 63];
        let drifted_top = [0, 63, 1920, 126];
        assert_eq!(
            should_reposition_dock(Some(top), top, Some(drifted_top), false),
            (false, true)
        );
        let bottom = [0, 977, 1920, 1040];
        let drifted_bottom = [0, 914, 1920, 977];
        assert_eq!(
            should_reposition_dock(Some(bottom), bottom, Some(drifted_bottom), false),
            (false, true)
        );
        assert_eq!(
            should_reposition_dock(Some(top), top, Some(top), false),
            (false, false)
        );
    }
}
