use super::*;
use crate::connect::SshTarget;
use crate::file_conn::FileConn;
use crate::files_panel::FilesPanel;
use crate::remote_editor::{
    RemoteEditor,
    integration_tests::{LocalSftp, wait},
};
use gpui::{
    AppContext, Context, Entity, IntoElement, Modifiers, Render, TestAppContext, Window, px, size,
};
use std::{cell::RefCell, fs, sync::Arc};

thread_local! {
    static FIXTURE_BUNDLE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub(super) fn fixture_bundle(editor: FileEditor) -> Option<PathBuf> {
    (editor == FileEditor::System)
        .then(|| FIXTURE_BUNDLE.with(|bundle| bundle.borrow().clone()))
        .flatten()
}

struct FixtureBundle;

impl Drop for FixtureBundle {
    fn drop(&mut self) {
        FIXTURE_BUNDLE.with(|bundle| bundle.replace(None));
    }
}

// Launch Services sends the selected document as an open-file event. Read its
// actual bytes and write back a receipt inside the fixture's temporary directory.
const APP_SOURCE: &str = r#"
#import <Cocoa/Cocoa.h>

@interface Receiver : NSObject <NSApplicationDelegate>
@end

@implementation Receiver
- (BOOL)application:(NSApplication *)app openFile:(NSString *)path {
    NSData *document = [NSData dataWithContentsOfFile:path];
    NSString *directory = [[[NSBundle mainBundle] bundlePath] stringByDeletingLastPathComponent];
    NSString *receipt = [directory stringByAppendingPathComponent:@"receipt.txt"];
    NSString *contents = [[NSString alloc] initWithData:document encoding:NSUTF8StringEncoding];
    BOOL ok = contents && [[NSString stringWithFormat:@"%@\n%@", path, contents]
        writeToFile:receipt atomically:YES encoding:NSUTF8StringEncoding error:NULL];
    [self performSelector:@selector(stop:) withObject:app afterDelay:0];
    return ok;
}

- (void)stop:(NSApplication *)app {
    [app terminate:nil];
}
@end

int main(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        Receiver *receiver = [Receiver new];
        app.delegate = receiver;
        [app run];
    }
    return 0;
}
"#;

fn build_fixture(root: &Path) -> PathBuf {
    let app = root.join("Editor Launch Fixture.app");
    let contents = app.join("Contents");
    let executable = contents.join("MacOS/receipt-editor");
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    let id = root.file_name().unwrap().to_str().unwrap();
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.jettyterm.test.{id}</string>
<key>CFBundleExecutable</key><string>receipt-editor</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSBackgroundOnly</key><true/>
</dict></plist>"#
        ),
    )
    .unwrap();
    let source = root.join("receipt-editor.m");
    fs::write(&source, APP_SOURCE).unwrap();
    let built = Command::new("/usr/bin/clang")
        .args(["-fobjc-arc", "-framework", "Cocoa"])
        .arg(source)
        .arg("-o")
        .arg(executable)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "fixture compiler failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    app
}

struct Harness(Entity<RemoteEditor>);

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

#[gpui::test]
#[ignore = "requires macOS Launch Services in a logged-in GUI session and Xcode Command Line Tools"]
fn sftp_external_editor_receives_private_download(cx: &mut TestAppContext) {
    let scratch = tempfile::Builder::new()
        .prefix("jettyterm-editor-")
        .tempdir()
        .unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let bundle = build_fixture(&root);
    assert!(
        FIXTURE_BUNDLE
            .with(|slot| slot.replace(Some(bundle)))
            .is_none()
    );
    let _reset = FixtureBundle;

    let remote = root.join("remote");
    fs::create_dir(&remote).unwrap();
    let name = "configuration with spaces.yaml";
    let source = remote.join(name);
    let contents = "fixture: 中文\n";
    fs::write(&source, contents).unwrap();
    let provider = Arc::new(LocalSftp {
        program: "/usr/libexec/sftp-server".into(),
        root: remote.clone(),
    });
    assert!(provider.program.is_file());
    let target = SshTarget {
        host: "fixture.invalid".into(),
        options: jettyterm_sessions::SshOptions {
            engine: jettyterm_sessions::Engine::Builtin,
            ..Default::default()
        },
        ..Default::default()
    };
    cx.executor().allow_parking();
    let panel = cx.update(|cx| {
        crate::remote_editor::init(cx);
        crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
        conn.update(cx, |conn, cx| conn.attach_test_channels(provider, cx));
        cx.new(|cx| FilesPanel::new(conn, &target, None, Default::default(), None, cx))
    });
    let dir = remote.to_str().unwrap().to_owned();
    let (_view, cx) = cx.add_window_view(|window, cx| {
        Harness(cx.new(|cx| RemoteEditor::new(panel.clone(), dir, name.into(), window, cx)))
    });
    cx.simulate_resize(size(px(1024.), px(700.)));
    cx.run_until_parked();
    wait(cx, |cx| {
        cx.read(|cx| panel.read(cx).editor_files(cx).is_some())
    });
    let button = cx
        .debug_bounds("remote-open-external")
        .expect("external editor button");
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    let receipt = root.join("receipt.txt");
    wait(cx, |_| receipt.is_file());

    let receipt = fs::read_to_string(receipt).unwrap();
    let (path, opened_contents) = receipt.split_once('\n').unwrap();
    let path = Path::new(path).canonicalize().unwrap();
    assert_ne!(path, source);
    assert_eq!(path.file_name().unwrap(), name);
    let directory = path.parent().unwrap();
    assert!(
        directory
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("jettyterm-edit-")
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        directory.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(opened_contents, contents);
    assert_eq!(fs::read_to_string(source).unwrap(), contents);
}
