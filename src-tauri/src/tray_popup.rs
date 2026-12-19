//! Windows tray panel. Keep the native menu until the panel has subscribed.
use std::sync::atomic::{AtomicUsize, Ordering};

use tauri::ipc::Channel;
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};
use tokio::sync::watch;

use crate::tray_live::{TrayMenu, TRAY_ID};

const LABEL: &str = "tray-menu";
const WIDTH: f64 = 264.0;
// Logical pixels match the fixed rows and outer spacing in tray.css.
const FIXED_HEIGHT: f64 = 108.0;
const ROOM_HEIGHT: f64 = 40.0;
type Subscriber = Option<Channel<TrayMenu>>;

struct Popup {
    subscriber: watch::Sender<Subscriber>,
    // Zero while the native menu is attached. Empty lists use one placeholder row.
    rows: AtomicUsize,
}

pub(crate) fn setup(app: &AppHandle) -> watch::Receiver<Subscriber> {
    let (subscriber, updates) = watch::channel(None);
    app.manage(Popup {
        subscriber,
        rows: AtomicUsize::new(0),
    });
    if cfg!(windows) {
        if let Err(error) = create_window(app) {
            tracing::warn!(%error, "无法创建托盘面板，使用系统菜单");
        }
    }
    updates
}

fn create_window(app: &AppHandle) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("tray.html".into()))
        .title("推历 OshiCal")
        .inner_size(WIDTH, FIXED_HEIGHT + ROOM_HEIGHT)
        .visible(false)
        .focused(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .disable_drag_drop_handler()
        .build()?;
    let popup = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => {
            let _ = popup.hide();
        }
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = popup.hide();
        }
        _ => {}
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn subscribe_tray(window: WebviewWindow, updates: Channel<TrayMenu>) {
    if window.label() == LABEL {
        window
            .state::<Popup>()
            .subscriber
            .send_replace(Some(updates));
    }
}

#[tauri::command]
pub(crate) fn tray_action(window: WebviewWindow, id: String) {
    if window.label() == LABEL {
        let _ = window.hide();
        crate::handle_tray_action(window.app_handle(), &id);
    }
}

pub(crate) fn set_rows(app: &AppHandle, count: usize) -> tauri::Result<()> {
    let popup = app.state::<Popup>();
    if popup.rows.load(Ordering::Relaxed) == 0 {
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            tray.set_menu(None::<tauri::menu::Menu<tauri::Wry>>)?;
        }
    }
    popup.rows.store(count.clamp(1, 8), Ordering::Relaxed);
    Ok(())
}

pub(crate) fn show(app: &AppHandle, point: PhysicalPosition<f64>) {
    let Some(popup) = app.try_state::<Popup>() else {
        return;
    };
    let rows = popup.rows.load(Ordering::Relaxed);
    if rows == 0 {
        return;
    }
    if let Some(window) = app.get_webview_window(LABEL) {
        if let Err(error) = position_and_show(&window, point, rows) {
            tracing::warn!(%error, "打开托盘面板失败");
        }
    }
}

fn position_and_show(
    window: &WebviewWindow,
    point: PhysicalPosition<f64>,
    rows: usize,
) -> tauri::Result<()> {
    let monitor = window
        .monitor_from_point(point.x, point.y)?
        .or(window.primary_monitor()?);
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        let (position, size) = bounds(
            point,
            area.position,
            area.size,
            monitor.scale_factor(),
            rows,
        );
        window.set_position(position)?;
        window.set_size(size)?;
    }
    window.show()?;
    window.set_focus()
}

fn bounds(
    point: PhysicalPosition<f64>,
    origin: PhysicalPosition<i32>,
    work: PhysicalSize<u32>,
    scale: f64,
    rows: usize,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let width = ((WIDTH * scale).round() as u32).min(work.width);
    let height =
        (((FIXED_HEIGHT + rows as f64 * ROOM_HEIGHT) * scale).ceil() as u32).min(work.height);
    let right = origin.x + (work.width - width) as i32;
    let bottom = origin.y + (work.height - height) as i32;
    let x = (point.x as i32 - width as i32 / 2).clamp(origin.x, right);
    let above = point.y as i32 - height as i32;
    let y = if above >= origin.y {
        above
    } else {
        point.y as i32
    }
    .clamp(origin.y, bottom);
    (
        PhysicalPosition::new(x, y),
        PhysicalSize::new(width, height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_follow_work_area_and_monitor_dpi() {
        let (pos, size) = bounds(
            PhysicalPosition::new(-20., 1060.),
            PhysicalPosition::new(-1920, 0),
            PhysicalSize::new(1920, 1040),
            1.5,
            8,
        );
        assert_eq!(pos.x + size.width as i32, 0);
        assert_eq!(pos.y + size.height as i32, 1040);
        assert_eq!(size.width, 396);
        let (pos, size) = bounds(
            PhysicalPosition::new(10., 12.),
            PhysicalPosition::new(0, 48),
            PhysicalSize::new(800, 480),
            1.25,
            8,
        );
        assert_eq!(pos, PhysicalPosition::new(0, 48));
        assert_eq!(size.height, 480);
    }
}
