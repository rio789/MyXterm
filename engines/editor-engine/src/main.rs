use std::{
    cell::RefCell,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{
    App, AppContext as _, AsyncApp, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions,
    WindowBounds, WindowHandle, WindowOptions, px, size,
};
use gpui_component::Root;

mod editor_window;
#[cfg(target_os = "macos")]
mod macos;

use editor_window::{Close, EditorWindow, Find, Open, Quit, Replace, Save};

const APP_NAME: &str = "JettyEditor";
const USAGE: &str =
    "Usage: jettyterm-editor-engine [--] [FILE]\n       jettyterm-editor-engine --version";

enum Command {
    Run(Option<PathBuf>),
    Version,
    Help,
}

fn command(args: impl IntoIterator<Item = OsString>) -> Result<Command, &'static str> {
    let mut args = args.into_iter();
    let Some(mut path) = args.next() else {
        return Ok(Command::Run(None));
    };
    match path.to_str() {
        Some("--version" | "-V") if args.next().is_none() => return Ok(Command::Version),
        Some("--help" | "-h") if args.next().is_none() => return Ok(Command::Help),
        Some("--") => {
            let Some(next) = args.next() else {
                return Ok(Command::Run(None));
            };
            path = next;
        }
        _ if path.as_encoded_bytes().starts_with(b"-") => return Err("Unknown option."),
        _ => {}
    }
    if args.next().is_some() {
        return Err("Open one file at a time.");
    }
    Ok(Command::Run(Some(path.into())))
}

#[derive(Default)]
struct Launch {
    // The platform can deliver Finder documents before GPUI finishes launching.
    pending: Vec<String>,
    app: Option<AsyncApp>,
}

#[derive(Default)]
struct Windows {
    current: Option<(WindowHandle<Root>, gpui::WeakEntity<EditorWindow>)>,
}

impl gpui::Global for Windows {}

fn show(cx: &mut App, request: Option<Result<PathBuf, &'static str>>) {
    let current = cx.global::<Windows>().current.clone();
    if let Some((handle, editor)) = current
        && handle
            .update(cx, |_, window, cx| {
                if let Some(request) = request.as_ref() {
                    let _ = editor.update(cx, |view, cx| view.receive(request.clone(), window, cx));
                }
                window.activate_window();
            })
            .is_ok()
    {
        cx.activate(true);
        return;
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(960.), px(660.)),
            cx,
        ))),
        window_min_size: Some(size(px(500.), px(320.))),
        titlebar: Some(TitlebarOptions {
            title: Some(APP_NAME.into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut editor = None;
    match cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| EditorWindow::new(window, cx));
        if let Some(request) = request {
            view.update(cx, |view, cx| view.receive(request, window, cx));
        }
        editor = Some(view.downgrade());
        cx.new(|cx| Root::new(view, window, cx))
    }) {
        Ok(handle) => {
            cx.global_mut::<Windows>().current = editor.map(|editor| (handle, editor));
            cx.activate(true);
        }
        Err(error) => eprintln!("{APP_NAME}: could not open a window: {error}"),
    }
}

fn file_url(raw: &str) -> Option<PathBuf> {
    let url = url::Url::parse(raw).ok()?;
    url.to_file_path().ok()
}

fn finder_request(urls: Vec<String>) -> Result<PathBuf, &'static str> {
    let mut paths = urls.iter().filter_map(|url| file_url(url));
    let path = paths.next().ok_or("Only local file URLs can be opened.")?;
    if paths.next().is_some() {
        return Err("Open one file at a time.");
    }
    Ok(path)
}

fn approved_quit(cx: &App) {
    #[cfg(target_os = "macos")]
    macos::approve();
    cx.quit();
}

fn request_quit(cx: &mut App) {
    if let Some((handle, editor)) = cx.global::<Windows>().current.clone()
        && handle
            .update(cx, |_, window, cx| {
                let _ = editor.update(cx, |view, cx| view.quit(window, cx));
            })
            .is_ok()
    {
        return;
    }
    // A failed window update must never grant permission to lose a draft.
    if cx.windows().is_empty() {
        approved_quit(cx);
    }
}

fn editor_key_bindings(macos: bool) -> [KeyBinding; 4] {
    let [open, save, close, quit] = if macos {
        ["cmd-o", "cmd-s", "cmd-w", "cmd-q"]
    } else {
        ["ctrl-o", "ctrl-s", "ctrl-w", "ctrl-q"]
    };
    [
        KeyBinding::new(open, Open, None),
        KeyBinding::new(save, Save, None),
        KeyBinding::new(close, Close, None),
        KeyBinding::new(quit, Quit, None),
    ]
}

fn main() -> std::process::ExitCode {
    let path = match command(std::env::args_os().skip(1)) {
        Ok(Command::Version) => {
            println!("jettyterm-editor-engine {}", env!("CARGO_PKG_VERSION"));
            return std::process::ExitCode::SUCCESS;
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        Ok(Command::Run(path)) => path,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return std::process::ExitCode::from(2);
        }
    };

    let launch = Rc::new(RefCell::new(Launch::default()));
    let from_finder = launch.clone();
    let app = gpui_platform::application().with_assets(gpui_kit_assets::Assets);
    #[cfg(target_os = "macos")]
    if !macos::install() {
        eprintln!("{APP_NAME}: could not install the macOS quit safeguard.");
        return std::process::ExitCode::FAILURE;
    }
    app.on_open_urls(move |urls| {
        let app = {
            let mut launch = from_finder.borrow_mut();
            let Some(app) = launch.app.clone() else {
                launch.pending.extend(urls);
                return;
            };
            app
        };
        app.spawn(async move |cx| cx.update(|cx| show(cx, Some(finder_request(urls)))))
            .detach();
    });
    app.on_reopen(|cx| show(cx, None));
    app.run(move |cx| {
        jettyterm_editor_ui::init(cx);
        cx.set_global(Windows::default());
        cx.bind_keys(editor_key_bindings(cfg!(target_os = "macos")));
        cx.on_action(|_: &Open, cx| {
            show(cx, None);
            if let Some((handle, editor)) = cx.global::<Windows>().current.clone() {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = editor.update(cx, |view, cx| view.choose(window, cx));
                });
            }
        });
        // Dispatch can temporarily remove the active window from GPUI's
        // window map. Defer the request until that window is available again.
        cx.on_action(|_: &Quit, cx| cx.defer(request_quit));
        cx.set_menus(vec![
            Menu::new(APP_NAME).items([MenuItem::action("Quit JettyEditor", Quit)]),
            Menu::new("File").items([
                MenuItem::action("Open…", Open),
                MenuItem::action("Save", Save),
                MenuItem::action("Close", Close),
            ]),
            Menu::new("Search").items([
                MenuItem::action("Find", Find),
                MenuItem::action("Replace", Replace),
            ]),
        ]);
        let mut launch = launch.borrow_mut();
        let pending = std::mem::take(&mut launch.pending);
        launch.app = Some(cx.to_async());
        drop(launch);
        #[cfg(target_os = "macos")]
        macos::set_app(cx.to_async());

        let request = if pending.is_empty() {
            path.map(absolute_path)
        } else {
            Some(finder_request(pending))
        };
        show(cx, request);
    });
    std::process::ExitCode::SUCCESS
}

fn absolute_path(path: PathBuf) -> Result<PathBuf, &'static str> {
    if Path::is_absolute(&path) {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .map_err(|_| "Could not resolve the working directory.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_shortcuts_parse_for_both_platform_variants() {
        for macos in [true, false] {
            // KeyBinding::new parses each string and panics on unsupported modifiers.
            let _ = editor_key_bindings(macos);
        }
    }

    #[test]
    fn finder_accepts_local_urls_and_decodes_file_names() {
        assert_eq!(
            finder_request(vec!["file:///tmp/hello%20%E4%B8%96.txt".into()]).unwrap(),
            PathBuf::from("/tmp/hello 世.txt")
        );
        assert!(finder_request(vec!["https://example.com/file.txt".into()]).is_err());
        assert!(finder_request(vec!["file://another-host/tmp/file.txt".into()]).is_err());
        assert!(finder_request(vec!["file:///tmp/one".into(), "file:///tmp/two".into()]).is_err());
    }

    #[test]
    fn cli_accepts_one_path_and_preserves_option_like_names() {
        assert!(matches!(
            command(["--version".into()]),
            Ok(Command::Version)
        ));
        assert!(matches!(
            command(["--".into(), "-note.txt".into()]),
            Ok(Command::Run(Some(path))) if path == Path::new("-note.txt")
        ));
        assert!(command(["--version".into(), "file".into()]).is_err());
        assert!(command(["one".into(), "two".into()]).is_err());
    }
}
