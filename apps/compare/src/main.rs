use gpui::{
    App, AppContext as _, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use gpui_component::Root;

mod model;
mod view;

gpui::actions!(jetty_compare, [Quit]);

fn show(cx: &mut App) {
    if !cx.windows().is_empty() {
        cx.activate(true);
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1110.), px(680.)),
            cx,
        ))),
        window_min_size: Some(size(px(620.), px(400.))),
        titlebar: Some(TitlebarOptions {
            title: Some("JettyCompare".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    match cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| view::CompareWindow::new(window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    }) {
        Ok(_) => cx.activate(true),
        Err(error) => {
            eprintln!("JettyCompare: {error}");
            cx.quit();
        }
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("JettyCompare {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
    if !args.is_empty() {
        eprintln!("Usage: jettyterm-compare-app [--version]");
        return std::process::ExitCode::from(2);
    }
    let app = gpui_platform::application().with_assets(gpui_kit_assets::Assets);
    app.on_reopen(show);
    app.run(|cx| {
        gpui_component::init(cx);
        cx.bind_keys([KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-q"
            } else {
                "ctrl-q"
            },
            Quit,
            None,
        )]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![
            Menu::new("JettyCompare").items([MenuItem::action("Quit JettyCompare", Quit)]),
        ]);
        show(cx);
    });
    std::process::ExitCode::SUCCESS
}
