//! Rollcopy desktop app (binary: `rollcopy`).
// A window app on Windows: no console window behind it. Logs still go to
// rollcopy.log.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod about;
mod awake;
mod columns;
mod config;
mod crash;
mod desktop;
mod events;
mod filters;
#[cfg(unix)]
mod flatpak;
#[cfg(windows)]
#[path = "flatpak_none.rs"]
mod flatpak;
mod format;
mod grid;
mod guide;
mod icons;
mod instance;
mod library_bar;
mod lifecycle;
mod list;
mod log;
mod menus;
mod notify;
mod palette;
mod paths;
mod players;
mod prefs;
mod prefs_window;
mod preview;
mod report;
mod sections;
mod selection;
mod sidebar;
mod status_bar;
mod theme;
mod toolbar;
mod transfers;
mod tray;
mod tree;
mod update;
mod view;
mod viewer;
mod welcome;
mod widgets;
mod worker;

use std::borrow::Cow;

use gpui_kit::*;

const APP_NAME: &str = "Rollcopy";
pub(crate) const APP_ID: &str = "io.github.ankurk91.rollcopy-desktop-app";
/// Smallest main window: room for the side pane and one grid column.
const MIN_W: f32 = 640.;
const MIN_H: f32 = 480.;

// Lucide icons used by the app, on top of the component set.
gpui_kit_assets::icon_assets!(
    AppAssets,
    [
        ArrowDownWideNarrow,
        ArrowUpNarrowWide,
        Battery,
        BatteryCharging,
        BookImage,
        CalendarX,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        CircleAlert,
        CloudOff,
        TriangleAlert,
        CircleDot,
        Heart,
        Scan,
        UserRound,
        Copy,
        CopyPlus,
        Eye,
        FileDown,
        EyeOff,
        LayoutGrid,
        MapPin,
        List,
        Github,
        Settings,
        FolderCheck,
        FolderOpen,
        Menu,
        PanelRight,
        Pause,
        PanelRightClose,
        Moon,
        Sun,
        SunMoon,
        Trash,
        X,
        Image,
        Info,
        Images,
        CheckCheck,
        Lock,
        Plug,
        RefreshCw,
        Search,
        ZoomIn,
        ZoomOut,
        ShieldCheck,
        ShieldX,
        Smartphone,
        Terminal,
        TriangleAlert,
        Unplug,
        Usb,
        Video,
        // Kinds in the sidebar, and the disk in the status bar.
        Aperture,
        Clapperboard,
        HardDrive,
        Snail,
        // Window buttons, when Rollcopy draws its own title bar (GNOME/Wayland).
        WindowClose,
        WindowMaximize,
        WindowMinimize,
        WindowRestore,
    ]
);

/// Lucide icons plus the full-colour app icon (for the About dialog).
struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == about::APP_ICON {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../../../packaging/icons/io.github.ankurk91.rollcopy-desktop-app.svg"
            ))));
        }
        AppAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AppAssets.list(path)
    }
}

/// Saved window geometry, if it still makes sense.
fn restored_bounds(cx: &App) -> Option<WindowBounds> {
    let w = prefs::Prefs::get(cx).ui.window?;
    if w.width < MIN_W || w.height < MIN_H {
        return None;
    }
    let b = Bounds {
        origin: point(px(w.x), px(w.y)),
        size: size(px(w.width), px(w.height)),
    };
    Some(if w.maximized {
        WindowBounds::Maximized(b)
    } else {
        WindowBounds::Windowed(b)
    })
}

fn app_paths() -> worker::CachePaths {
    let dirs = paths::app_dirs();
    worker::CachePaths {
        root: dirs.cache.clone(),
        state: dirs.state.clone(),
    }
}

fn main() {
    // A Flatpak relay helper started by the app (see `flatpak.rs`).
    if flatpak::run_relay_if_asked() {
        return;
    }
    let paths = app_paths();
    log::init(&paths::app_dirs().log());
    crash::install(paths::app_dirs().crash_marker(), paths::home_dir());
    applog!("Rollcopy {} starting", update::current_version());
    // Held until exit; the OS releases it even after a crash.
    let _instance = match instance::lock(&paths.state) {
        instance::Lock::Held => {
            match instance::activate_running(&paths.state) {
                Ok(()) => applog!("Rollcopy is already running; showed its window."),
                Err(e) => applog!("Rollcopy is already running (couldn't show it: {e})."),
            }
            return;
        }
        instance::Lock::Acquired(f) => Some(f),
        instance::Lock::Unavailable => None,
    };
    // Before anything opens the settings, the history or the cache.
    prefs::reset_if_asked(paths::app_dirs());
    // After the lock, so a second launch doesn't take it.
    crash::take_marker(&paths::app_dirs().crash_marker());
    // Tells the installer Rollcopy is running; held until exit.
    #[cfg(windows)]
    let _app_mutex = instance::hold_app_mutex();
    // Before any phone access; held until exit.
    let _relay = flatpak::start_relay();
    let worker = worker::spawn(paths.clone());
    let paths_at_exit = paths.clone();
    let queue_at_exit = worker.queue.clone();

    gpui_kit::application().with_assets(Assets).run(move |cx| {
        gpui_kit::init(cx);
        cx.set_global(prefs::Prefs::load());
        view::bind_keys(cx);
        // App-wide actions; the main window handles Quit itself first so
        // it can save its state.
        cx.on_action(|_: &view::OpenPreferences, cx| prefs_window::open(cx));
        cx.on_action(|_: &view::ViewOnGitHub, cx| cx.open_url(update::REPO_URL));
        // With rollcopy.log selected where the file manager can do that.
        cx.on_action(|_: &view::OpenLogsFolder, _| {
            desktop::show_in_folder(&paths::app_dirs().log())
        });
        // The main window answers this itself, adding the phone model.
        // Collected in the background: it runs `usbmuxd` and `ffmpeg`.
        cx.on_action(|_: &view::ReportIssue, cx| {
            let task = cx
                .background_executor()
                .spawn(async { report::DebugInfo::collect(None).issue_url(None) });
            cx.spawn(async move |cx| {
                let url = task.await;
                cx.update(|cx| cx.open_url(&url));
            })
            .detach();
        });
        cx.on_action(|_: &view::Quit, cx| cx.quit());
        if crash::debug_panic_in("main") {
            cx.spawn(async |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                panic!("{}", crash::DEBUG_PANIC);
            })
            .detach();
        }
        // At quit: stop the copy queue (it starts nothing more, and its
        // running jobs end as Cancelled, not as recorded failures), stop
        // conversions (a child ffmpeg outlives its parent), remove this
        // session's unfinished copies, then the session-only files (viewer
        // images, opened files). In that order, so no job creates a
        // temporary file after the sweep. Synchronous: gpui gives the
        // returned future only 200 ms (reviews C4, N4).
        cx.on_app_quit(move |cx| {
            crash::set_quitting();
            prefs::Prefs::flush_ui(cx);
            if let Some(queue) = queue_at_exit.get() {
                let (done, stopped) = std::sync::mpsc::channel();
                queue.send(rollcopy_queue::QueueCommand::Shutdown { done });
                if stopped
                    .recv_timeout(std::time::Duration::from_millis(300))
                    .is_err()
                {
                    applog!("the copy queue didn't stop in time at quit");
                }
            }
            if !rollcopy_convert::shutdown(std::time::Duration::from_millis(500)) {
                applog!("a conversion was still running at quit");
            }
            rollcopy_queue::remove_own_parts();
            paths_at_exit.tidy();
            async {}
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(
                restored_bounds(cx)
                    .unwrap_or_else(|| WindowBounds::centered(None, size(px(1100.), px(720.)), cx)),
            ),
            app_id: Some(APP_ID.into()),
            window_decorations: widgets::requested_decorations(),
            window_background: widgets::window_background(),
            window_min_size: Some(size(px(MIN_W), px(MIN_H))),
            titlebar: Some(widgets::titlebar(APP_NAME)),
            ..Default::default()
        };
        // Opening a window is asynchronous (gpui-kit 0.13): the window and
        // its view exist once this task finishes.
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            let choice = prefs::Prefs::get(cx).config.app.theme.into();
            theme::apply(choice, window, cx);
            cx.new(|cx| view::MainView::new(worker, paths, window, cx))
        });
        cx.spawn(async move |cx| match opening.await {
            Ok((main_window, _)) => {
                // Closing the main window quits; closing Preferences doesn't.
                let main_id = main_window.window_id();
                cx.update(|cx| {
                    cx.on_window_closed(move |cx, id| {
                        if id == main_id {
                            cx.quit();
                        }
                    })
                    .detach();
                });
            }
            // Nothing to run without a window.
            Err(e) => {
                applog!("couldn't open the main window: {e}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui_kit::AssetSource as _;

    /// `IconName::ArrowDownWideNarrow` -> `icons/arrow-down-wide-narrow.svg`.
    fn icon_path(name: &str) -> String {
        let mut kebab = String::new();
        let mut prev_letter = false;
        for c in name.chars() {
            if (c.is_ascii_uppercase() || (c.is_ascii_digit() && prev_letter)) && !kebab.is_empty()
            {
                kebab.push('-');
            }
            kebab.push(c.to_ascii_lowercase());
            prev_letter = c.is_ascii_alphabetic();
        }
        format!("icons/{kebab}.svg")
    }

    fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// An icon missing from `icon_assets!` compiles but draws nothing, so
    /// every `IconName::…` in the code must load.
    #[test]
    fn every_icon_used_is_bundled() {
        let mut files = Vec::new();
        rust_files(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut missing = std::collections::BTreeSet::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for (at, _) in text.match_indices("IconName::") {
                let name: String = text[at + "IconName::".len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                if name.is_empty() {
                    continue;
                }
                let path = icon_path(&name);
                if !matches!(super::AppAssets.load(&path), Ok(Some(_))) {
                    missing.insert(format!("{name} ({path})"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "add to icon_assets! in main.rs: {missing:?}"
        );
    }

    #[test]
    fn icon_paths_are_kebab_case() {
        assert_eq!(
            icon_path("ArrowDownWideNarrow"),
            "icons/arrow-down-wide-narrow.svg"
        );
        assert_eq!(icon_path("X"), "icons/x.svg");
    }
}
