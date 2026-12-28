//! `paraglide ui [--live] [run options]`: the app window. A native window with a web view
//! (ui.html) over the same agent as `run`: every session log event is forwarded to the page, and
//! the page sends back typed requests and Allow/Skip answers.

pub mod bridge;
pub mod control;
pub mod doctor;
pub mod mcp;
pub mod settings;

use std::sync::atomic::Ordering;

use serde_json::{json, Value};
use tao::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon, WindowBuilder};
use wry::WebViewBuilder;

const PAGE: &str = include_str!("ui.html");
const LOGO_SVG: &str = include_str!("../../assets/logo.svg");
const BAR: &str = include_str!("bar.html");
const INK: &str = include_str!("ink.html");
const STEPS: &str = include_str!("steps.js");
const CURSOR: &str = include_str!("cursor.html");
const ICON_PNG: &[u8] = include_bytes!("../../assets/icon-256.png");

pub fn main(args: Vec<String>) -> anyhow::Result<()> {
    // GNOME on Wayland lets no window keep itself on top or choose where it goes, and the live
    // overlay needs both: use XWayland when it is there.
    #[cfg(target_os = "linux")]
    gtk::gdk::set_allowed_backends("x11,wayland");
    let event_loop = EventLoopBuilder::<Value>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // Agent events -> the window's event loop -> both pages.
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let _ = crate::app::bridge::UI.set(tx);
    let p = proxy.clone();
    std::thread::spawn(move || {
        for v in rx {
            if p.send_event(v).is_err() {
                break;
            }
        }
    });
    let live = args.iter().any(|a| a == "--live");
    crate::app::bridge::ui_send(json!({"event": "mode", "live": live}));
    // The agent runs on its own thread and runtime; the window needs the main thread.
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        if let Err(e) = rt.block_on(crate::agent::run(&args)) {
            crate::app::bridge::ui_send(json!({"event": "fatal", "error": format!("{e:#}")}));
        }
    });

    // The agent must see the focus move to this window, or it won't know what is behind it.
    for _ in 0..50 {
        if crate::app::bridge::WATCHING.get().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let icon = image::load_from_memory(ICON_PNG)?.to_rgba8();
    let (w, h) = icon.dimensions();
    let builder = WindowBuilder::new()
        .with_title("Paraglide")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(760.0, 520.0))
        .with_maximized(true)
        .with_window_icon(Icon::from_rgba(icon.into_raw(), w, h).ok());
    // The page draws its own title bar and window buttons. A Mac window without decorations can't be
    // minimized, so there it keeps an invisible title bar.
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_decorations(false);
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder.with_titlebar_transparent(true).with_title_hidden(true).with_titlebar_buttons_hidden(true).with_fullsize_content_view(true)
    };
    let window = builder.build(&event_loop)?;

    // See-through windows over everything: they never take focus, and clicks go through them.
    let overlay = |title: &str, size: LogicalSize<f64>| {
        #[cfg(target_os = "linux")]
        use tao::platform::unix::WindowBuilderExtUnix;
        #[cfg(windows)]
        use tao::platform::windows::WindowBuilderExtWindows;
        let b = WindowBuilder::new()
            .with_title(title)
            .with_inner_size(size)
            .with_resizable(false)
            .with_decorations(false)
            .with_always_on_top(true)
            .with_focused(false)
            .with_focusable(false)
            .with_visible(false)
            .with_transparent(true);
        #[cfg(not(target_os = "macos"))]
        let b = b.with_skip_taskbar(true);
        #[cfg(target_os = "macos")]
        let b = tao::platform::macos::WindowBuilderExtMacOS::with_has_shadow(b, false);
        let w = b.build(&event_loop)?;
        // As docks they may cover the panels, and are never next in line for the focus: when the main
        // window minimized, GNOME gave it to one of these, which refuses it, and typed keys went nowhere.
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::GtkWindowExt;
            use tao::platform::unix::WindowExtUnix;
            w.gtk_window().set_type_hint(gtk::gdk::WindowTypeHint::Dock);
        }
        anyhow::Ok(w)
    };
    let (scale, area, at) = window.current_monitor().map_or((1.0, Default::default(), Default::default()), |m| (m.scale_factor(), m.size(), m.position()));
    // The bar: while the agent works the window is minimized, and this shows what it hears, does and
    // answers. Top center, below GNOME's top bar. Room for its tallest card; the rest stays see-through.
    const BAR_W: f64 = 500.0;
    let hud = overlay("Paraglide overlay", LogicalSize::new(BAR_W, 290.0))?;
    let top = if cfg!(target_os = "linux") { 32.0 } else if cfg!(target_os = "macos") { 40.0 } else { 6.0 }; // below the panel or menu bar
    let hud_at = PhysicalPosition::new(at.x as f64 + (area.width as f64 - BAR_W * scale) / 2.0, at.y as f64 + top * scale);
    hud.set_outer_position(hud_at);
    // What it writes on the screen: rings and notes. Paraglide's own pointer: where it is about to click.
    let ink = overlay("Paraglide notes", area.to_logical(scale))?;
    let cursor = overlay("Paraglide pointer", LogicalSize::new(300.0, 80.0))?;
    let mut asking = false;

    let page = PAGE.replace("%LOGO%", LOGO_SVG).replace("%STEPS%", STEPS);
    let ipc = |p: tao::event_loop::EventLoopProxy<Value>, who: &'static str| {
        move |req: wry::http::Request<String>| {
            let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
            match msg["type"].as_str() {
                Some("send") => crate::app::bridge::send_typed(msg["text"].as_str().unwrap_or_default().to_string()),
                Some("stop") => crate::app::bridge::STOP.store(true, Ordering::Relaxed),
                Some("routine_delete") => {
                    if let Err(e) = crate::agent::routines::delete(msg["name"].as_str().unwrap_or_default()) {
                        crate::app::bridge::ui_send(json!({"event": "routine_error", "error": format!("{e:#}")}));
                    }
                }
                Some("key_save" | "key_remove") => {
                    std::thread::spawn(move || crate::app::settings::change_key(&msg));
                }
                Some("settings") => {
                    std::thread::spawn(move || crate::app::settings::apply(&msg));
                }
                Some(t @ ("ready" | "drag" | "close" | "minimize" | "maximize")) => {
                    let _ = p.send_event(json!({"event": format!("__{t}"), "from": who}));
                }
                _ => {}
            }
        }
    };
    let mut cursor_shown = false;
    let cursor_view = WebViewBuilder::new().with_html(CURSOR).with_transparent(true);
    let ink_view = WebViewBuilder::new().with_html(INK).with_transparent(true);
    let main_view = WebViewBuilder::new().with_html(page).with_ipc_handler(ipc(proxy.clone(), "main"));
    let hud_view = WebViewBuilder::new().with_html(BAR.replace("%STEPS%", STEPS)).with_transparent(true).with_ipc_handler(ipc(proxy.clone(), "hud"));
    #[cfg(target_os = "linux")]
    let (webview, hud_webview, cursor_webview, ink_webview) = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        (main_view.build_gtk(window.default_vbox().expect("gtk window"))?, hud_view.build_gtk(hud.default_vbox().expect("gtk window"))?, cursor_view.build_gtk(cursor.default_vbox().expect("gtk window"))?, ink_view.build_gtk(ink.default_vbox().expect("gtk window"))?)
    };
    #[cfg(not(target_os = "linux"))]
    let (webview, hud_webview, cursor_webview, ink_webview) = (main_view.build(&window)?, hud_view.build(&hud)?, cursor_view.build(&cursor)?, ink_view.build(&ink)?);

    crate::app::bridge::WINDOW_UP.store(true, Ordering::Relaxed);
    // Every event goes to both pages; a page that loads late gets all of them first.
    let mut history: Vec<String> = Vec::new();
    let (mut main_ready, mut hud_ready) = (false, false);
    let send = |view: &wry::WebView, e: &str| {
        let _ = view.evaluate_script(&format!("pg.on({e})"));
    };
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(v) if v["event"] == "__ready" => {
                let (view, ready) = if v["from"] == "hud" { (&hud_webview, &mut hud_ready) } else { (&webview, &mut main_ready) };
                for e in &history {
                    send(view, e);
                }
                *ready = true;
            }
            Event::UserEvent(v) if v["event"] == "__drag" => {
                let _ = window.drag_window();
            }
            Event::UserEvent(v) if v["event"] == "__close" => *flow = ControlFlow::Exit,
            Event::UserEvent(v) if v["event"] == "__minimize" => window.set_minimized(true),
            Event::UserEvent(v) if v["event"] == "__maximize" => window.set_maximized(!window.is_maximized()),
            // The pointer glides to (x, y), the spot about to be clicked: its tip is 20 px into the window.
            Event::UserEvent(v) if v["event"] == "__cursor" => {
                let (x, y) = (v["x"].as_f64().unwrap_or_default(), v["y"].as_f64().unwrap_or_default());
                cursor.set_outer_position(LogicalPosition::new(x - 20.0, y - 20.0));
                if !cursor_shown {
                    cursor_shown = true;
                    cursor.set_visible(true);
                    cursor.set_always_on_top(true);
                    let _ = cursor.set_ignore_cursor_events(true);
                }
                let label = serde_json::to_string(v["label"].as_str().unwrap_or_default()).unwrap_or_default();
                let _ = cursor_webview.evaluate_script(&format!("at({label}, {})", v["click"] == true));
            }
            // A ring and a note at (x, y).
            Event::UserEvent(v) if v["event"] == "__ink" => {
                // Without XWayland no window can be placed, and a ring in the wrong spot misleads: the bar has the words.
                #[cfg(target_os = "linux")]
                {
                    use gtk::gdk::prelude::DisplayExtManual;
                    if gtk::gdk::Display::default().is_some_and(|d| d.backend().is_wayland()) {
                        return;
                    }
                }
                ink.set_visible(true);
                ink.set_always_on_top(true);
                let _ = ink.set_ignore_cursor_events(true);
                ink.set_outer_position(at);
                let off = at.to_logical::<f64>(scale);
                let (x, y) = (v["x"].as_f64().unwrap_or_default() - off.x, v["y"].as_f64().unwrap_or_default() - off.y);
                let _ = ink_webview.evaluate_script(&format!("mark({x}, {y}, {})", v["text"]));
            }
            // The agent is about to work on the desktop: out of the way, overlay on.
            Event::UserEvent(v) if v["event"] == "__hide" => {
                window.set_minimized(true);
                #[cfg(target_os = "macos")]
                std::thread::spawn(crate::platform::native::mac::yield_front);
                hud.set_visible(true);
                hud.set_outer_position(hud_at); // a window manager may only place it once it shows
                hud.set_always_on_top(true);
                let _ = hud.set_ignore_cursor_events(true); // only once it is on screen (tao needs its GDK window)
            }
            Event::UserEvent(v) => {
                // Notes on the screen are about the last request: a new one starts clean.
                if matches!(v["event"].as_str(), Some("heard" | "typed" | "early" | "stopped")) {
                    let _ = ink_webview.evaluate_script("clearInk()");
                    ink.set_visible(false);
                }
                // A risky step waits for Allow/Skip. With the window minimized the overlay asks:
                // it takes clicks until the answer comes.
                if v["event"] == "ask" && !crate::app::bridge::WINDOW_UP.load(Ordering::Relaxed) {
                    asking = true;
                    hud.set_visible(true);
                    let _ = hud.set_ignore_cursor_events(false);
                }
                // The pointer shows what happens next; it fades out by itself after done or an error.
                if cursor_shown {
                    let state = match v["event"].as_str() {
                        Some("action") => Some(("thinking", "Looking…")),
                        Some("ask") => Some(("paused", "Waiting for your OK")),
                        Some("end") => {
                            cursor_shown = false;
                            Some(match v["how"].as_str() {
                                Some("done") => ("done", "Done"),
                                Some("kill_switch") => ("error", "Stopped: you took over"),
                                Some("interrupted") => ("error", "Stopped"),
                                _ => ("error", "Didn’t finish"),
                            })
                        }
                        _ => None,
                    };
                    if let Some((s, label)) = state {
                        let _ = cursor_webview.evaluate_script(&format!("state('{s}', '{label}')"));
                    }
                }
                if asking && matches!(v["event"].as_str(), Some("answered" | "end")) {
                    asking = false;
                    let _ = hud.set_ignore_cursor_events(true);
                }
                let e = v.to_string();
                if main_ready {
                    send(&webview, &e);
                }
                if hud_ready {
                    send(&hud_webview, &e);
                }
                history.push(e);
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(true), .. } if window_id == window.id() => {
                hud.set_visible(false);
                cursor.set_visible(false);
                ink.set_visible(false);
                cursor_shown = false;
                crate::app::bridge::WINDOW_UP.store(true, Ordering::Relaxed);
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } if window_id == window.id() => *flow = ControlFlow::Exit,
            _ => {}
        }
    })
}
