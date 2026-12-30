//! Desktop translations (APP-111). Saved language and translation packs belong to the application,
//! so switching languages updates the menu and every window in the same GPUI update.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use fluent_templates::{ArcLoader, LanguageIdentifier, langid};
use gpui::{App, Global};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};

fluent_templates::static_loader! {
    static BUNDLED = {
        locales: "./locales",
        fallback_language: "en-US",
    };
}

static ENGLISH: LanguageIdentifier = langid!("en-US");
static SIMPLIFIED_CHINESE: LanguageIdentifier = langid!("zh-CN");
const PACK_FILES: [&str; 2] = ["en-US.ftl", "zh-CN.ftl"];
const MAX_PACK_BYTES: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) enum Language {
    #[serde(rename = "en-US")]
    English,
    #[default]
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

impl Language {
    fn id(self) -> &'static LanguageIdentifier {
        match self {
            Self::English => &ENGLISH,
            Self::SimplifiedChinese => &SIMPLIFIED_CHINESE,
        }
    }

    fn sync_component_locale(self) {
        // The component's native input menu uses its own locale catalog.
        gpui_component::set_locale(match self {
            Self::English => "en",
            Self::SimplifiedChinese => "zh-CN",
        });
    }
}

#[derive(Default)]
struct Translations {
    language: Language,
    overrides: Option<ArcLoader>,
    reload_error: Option<String>,
    revision: u64,
}

impl Global for Translations {}

pub(crate) fn language(cx: &App) -> Language {
    cx.try_global::<Translations>()
        .map_or(Language::default(), |t| t.language)
}

pub(crate) fn revision(cx: &App) -> u64 {
    cx.try_global::<Translations>().map_or(0, |t| t.revision)
}

pub(crate) fn reload_error(cx: &App) -> Option<&str> {
    cx.try_global::<Translations>()?.reload_error.as_deref()
}

/// `fallback` also supplies the English label for surfaces being migrated to Fluent in stages.
pub(crate) fn text(cx: &App, key: &str, fallback: &str) -> String {
    let overrides = cx
        .try_global::<Translations>()
        .and_then(|t| t.overrides.as_ref());
    resolve(overrides, language(cx), key).unwrap_or_else(|| fallback.to_owned())
}

fn resolve(overrides: Option<&ArcLoader>, language: Language, key: &str) -> Option<String> {
    let lookup = |id| {
        overrides
            .and_then(|pack| pack.lookup_single_language::<&str>(id, key, None).ok())
            .or_else(|| BUNDLED.lookup_single_language::<&str>(id, key, None).ok())
    };
    lookup(language.id()).or_else(|| lookup(&ENGLISH))
}

fn pack_dir() -> Option<PathBuf> {
    jettyterm_paths::config_dir().map(|root| root.join("locales"))
}

pub(crate) fn install_initial_language(language: Language, cx: &mut App) {
    if cx.try_global::<Translations>().is_some() {
        return;
    }
    let mut t = Translations {
        language,
        ..Translations::default()
    };
    if !cx.background_executor().is_test()
        && let Some(dir) = pack_dir()
    {
        t.apply_reload(load_packs(&dir));
    }
    language.sync_component_locale();
    cx.set_global(t);
    #[cfg(target_os = "macos")]
    crate::tray::refresh_language(cx);
}

pub(crate) fn change_language(language: Language, cx: &mut App) -> Result<(), String> {
    if language != self::language(cx) {
        crate::app_settings::save_language(language)?;
        change_language_in_memory(language, cx);
    }
    Ok(())
}

pub(crate) fn change_language_in_memory(language: Language, cx: &mut App) {
    let state = cx.global_mut::<Translations>();
    state.language = language;
    state.revision += 1;
    language.sync_component_locale();
    refresh(cx);
}

fn refresh(cx: &mut App) {
    crate::menus(cx);
    #[cfg(target_os = "macos")]
    crate::tray::refresh_language(cx);
    cx.refresh_windows();
}

impl Translations {
    fn apply_reload(&mut self, result: Result<Option<ArcLoader>, String>) -> bool {
        match result {
            Ok(overrides) => {
                self.overrides = overrides;
                self.reload_error = None;
                self.revision += 1;
                true
            }
            Err(error) => {
                self.reload_error = Some(error);
                false
            }
        }
    }
}

/// Read only the supported flat files, with a byte limit. A private snapshot keeps ArcLoader's
/// directory traversal away from unrelated files and gives it a consistent, validated input.
fn load_packs(dir: &Path) -> Result<Option<ArcLoader>, String> {
    let mut snapshot = None;
    for name in PACK_FILES {
        let path = dir.join(name);
        let bytes = read_pack(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let Some(bytes) = bytes else { continue };
        if snapshot.is_none() {
            snapshot = Some(tempfile::tempdir().map_err(|error| error.to_string())?);
        }
        let tmp = snapshot.as_ref().expect("pack snapshot initialized");
        fs::write(tmp.path().join(name), bytes).map_err(|error| error.to_string())?;
    }
    snapshot
        .map(|tmp| {
            ArcLoader::builder(tmp.path(), ENGLISH.clone())
                .build()
                .map_err(|error| format!("{}: {error}", dir.display()))
        })
        .transpose()
}

fn read_pack(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.is_file() || meta.len() > MAX_PACK_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular .ftl file of at most 256 KiB",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_PACK_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PACK_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "language pack exceeds 256 KiB",
        ));
    }
    Ok(Some(bytes))
}

/// Watch the app's config directory for creation or replacement of `locales`, and the language
/// folder for file edits and atomic saves. There is no polling when the filesystem is quiet.
pub(crate) fn watch_language_packs(cx: &mut App) {
    let Some(dir) = pack_dir() else { return };
    let (mut watcher, mut rx) = match start_watcher(&dir) {
        Ok(watcher) => watcher,
        Err(error) => {
            cx.global_mut::<Translations>().reload_error = Some(error);
            return;
        }
    };
    cx.spawn(async move |cx| {
        let mut watched_dir = None;
        // Read once with the watcher in place in case an edit landed during startup.
        loop {
            let path = dir.clone();
            let (next, identity, result) = cx
                .background_executor()
                .spawn(async move {
                    if dir_identity(&path) != watched_dir {
                        let _ = watcher.unwatch(&path);
                        watched_dir = None;
                    }
                    let watch_result = if watched_dir.is_none() {
                        watch_dir(&mut watcher, &path).map(|identity| watched_dir = identity)
                    } else {
                        Ok(())
                    };
                    let result = watch_result.and_then(|()| load_packs(&path));
                    (watcher, watched_dir, result)
                })
                .await;
            watcher = next;
            watched_dir = identity;
            cx.update(|cx| {
                if cx.global_mut::<Translations>().apply_reload(result) {
                    refresh(cx);
                } else {
                    cx.refresh_windows();
                }
            });
            if rx.recv().await.is_none() {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            while rx.try_recv().is_ok() {}
        }
    })
    .detach();
}

fn start_watcher(
    dir: &Path,
) -> Result<(RecommendedWatcher, tokio::sync::mpsc::Receiver<()>), String> {
    let root = dir
        .parent()
        .ok_or("Missing language pack config directory")?;
    if jettyterm_paths::ensure_writable().is_ok() {
        fs::create_dir_all(root).map_err(|error| format!("{}: {error}", root.display()))?;
    }
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let watched = dir.to_path_buf();
    let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if event.as_ref().is_err() || event.is_ok_and(|event| relevant(&event, &watched)) {
            let _ = tx.try_send(());
        }
    });
    let mut watcher = watcher.map_err(|error| error.to_string())?;
    watcher
        .watch(root, RecursiveMode::NonRecursive)
        .map_err(|error| format!("{}: {error}", root.display()))?;
    Ok((watcher, rx))
}

fn relevant(event: &Event, dir: &Path) -> bool {
    !matches!(event.kind, EventKind::Access(_))
        && (event.need_rescan()
            || event.paths.iter().any(|path| {
                path == dir
                    || (path.parent() == Some(dir)
                        && path
                            .file_name()
                            .is_some_and(|name| PACK_FILES.iter().any(|file| name == *file)))
            }))
}

fn watch_dir(
    watcher: &mut RecommendedWatcher,
    dir: &Path,
) -> Result<Option<DirectoryIdentity>, String> {
    let identity = dir_identity(dir);
    if identity.is_some() {
        watcher
            .watch(dir, RecursiveMode::NonRecursive)
            .map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    Ok(identity)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectoryIdentity {
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}

fn dir_identity(dir: &Path) -> Option<DirectoryIdentity> {
    let meta = fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(DirectoryIdentity {
        created: meta.created().ok(),
        #[cfg(unix)]
        inode: (meta.dev(), meta.ino()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_pack_falls_back_and_recovers_from_invalid_edits() {
        let dir = tempfile::tempdir().expect("pack directory");
        let en = dir.path().join("en-US.ftl");
        let zh = dir.path().join("zh-CN.ftl");
        fs::write(en, "pack-only = English fallback\n").unwrap();
        fs::write(&zh, "app-about = 自定义关于\n").unwrap();
        let mut state = Translations {
            language: Language::SimplifiedChinese,
            ..Translations::default()
        };
        let lookup =
            |state: &Translations, key| resolve(state.overrides.as_ref(), state.language, key);
        assert!(state.apply_reload(load_packs(dir.path())));
        assert_eq!(lookup(&state, "app-about").as_deref(), Some("自定义关于"));
        assert_eq!(
            lookup(&state, "app-quit").as_deref(),
            Some("退出 JettyTerm")
        );
        assert_eq!(
            lookup(&state, "pack-only").as_deref(),
            Some("English fallback")
        );
        assert_eq!(lookup(&state, "missing"), None);

        let revision = state.revision;
        fs::write(&zh, "app-about = {\n").unwrap();
        assert!(!state.apply_reload(load_packs(dir.path())));
        assert!(state.reload_error.is_some());
        assert_eq!(state.revision, revision);
        assert_eq!(lookup(&state, "app-about").as_deref(), Some("自定义关于"));

        fs::write(&zh, "app-about = 修复后的关于\n").unwrap();
        assert!(state.apply_reload(load_packs(dir.path())));
        assert!(state.reload_error.is_none());
        assert_eq!(lookup(&state, "app-about").as_deref(), Some("修复后的关于"));
        fs::remove_file(zh).unwrap();
        assert!(state.apply_reload(load_packs(dir.path())));
        assert_eq!(
            lookup(&state, "app-about").as_deref(),
            Some("关于 JettyTerm")
        );
    }

    #[test]
    fn rdp_connection_card_has_both_languages() {
        for (key, en, zh) in [
            ("rdp-connect", "Connect", "连接"),
            (
                "rdp-use-saved",
                "Use the saved credential “%label%”",
                "使用已保存的凭据“%label%”",
            ),
            (
                "rdp-saved-hint",
                "Saved credential in use",
                "正在使用已保存的凭据",
            ),
            (
                "rdp-prefer-info",
                "The password goes only",
                "验证服务器证书后",
            ),
            ("rdp-stored", "The saved credential", "仅为本次连接"),
            ("rdp-title", "Remote Desktop", "远程桌面"),
            ("rdp-unreachable", "Connection:", "无法连接到远程计算机"),
            ("rdp-details", "Details", "详细信息"),
            ("rdp-reconnect", "Reconnect", "重新连接"),
            ("remote-toolbar-fit", "Fit", "适应"),
            (
                "remote-toolbar-shortcuts",
                "Send keyboard shortcuts",
                "发送快捷键",
            ),
            (
                "remote-toolbar-clipboard",
                "Send local clipboard",
                "发送本地剪贴板内容",
            ),
            ("remote-toolbar-send-files", "Send files", "发送文件"),
            ("rdp-system", "Open in system client", "使用系统客户端打开"),
        ] {
            assert!(
                resolve(None, Language::English, key)
                    .unwrap()
                    .starts_with(en)
            );
            assert!(
                resolve(None, Language::SimplifiedChinese, key)
                    .unwrap()
                    .starts_with(zh)
            );
        }
    }

    #[test]
    fn sftp_toolbar_strings_resolve_in_both_languages() {
        check_file_strings("sftp-toolbar-", "$path", 18);
    }

    #[test]
    fn sftp_transfer_and_scp_tooltips_resolve_in_both_languages() {
        check_file_strings("sftp-transfer-", "$path", 2);
        check_file_strings("sftp-scp-", "$path", 3);
    }

    #[test]
    fn file_list_strings_resolve_in_both_languages() {
        check_file_strings("file-list-", "$count", 25);
    }

    #[test]
    fn sftp_menu_strings_resolve_in_both_languages() {
        check_file_strings("sftp-menu-", "$count", 26);
        check_file_strings("sftp-find-", "$count", 18);
        check_file_strings("remote-", "$path", 41);
        check_file_strings("sftp-new-", "$path", 4);
        check_file_strings("sftp-delete-", "$name", 7);
    }

    #[test]
    fn sftp_comparison_baseline_strings_resolve_in_both_languages() {
        for (key, english, chinese) in [
            (
                "sftp-compare-select-base",
                "Select for comparison",
                "选作对比基准",
            ),
            (
                "sftp-compare-with-base",
                "Compare with baseline",
                "与基准文件对比",
            ),
            (
                "sftp-compare-clear-base",
                "Clear comparison baseline",
                "清除对比基准",
            ),
            (
                "sftp-compare-base-status",
                "Comparison baseline: $path",
                "对比基准：$path",
            ),
        ] {
            assert_eq!(
                resolve(None, Language::English, key).as_deref(),
                Some(english)
            );
            assert_eq!(
                resolve(None, Language::SimplifiedChinese, key).as_deref(),
                Some(chinese),
            );
        }
    }

    #[test]
    fn sftp_transfer_reveal_hint_follows_interface_language() {
        let key = "sftp-transfer-reveal";
        assert_eq!(
            resolve(None, Language::English, key).as_deref(),
            Some("Click to open in file manager")
        );
        assert_eq!(
            resolve(None, Language::SimplifiedChinese, key).as_deref(),
            Some("点击在文件管理器中打开")
        );
    }

    fn check_file_strings(prefix: &str, marker: &str, expected: usize) {
        let settings = include_str!("../locales/en-US/settings.ftl");
        let mut count = 0;
        for (key, _) in settings
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .filter(|(key, _)| key.starts_with(prefix))
        {
            let en = resolve(None, Language::English, key).expect(key);
            let zh = resolve(None, Language::SimplifiedChinese, key).expect(key);
            assert_ne!(en, zh, "{key}");
            assert_eq!(en.contains(marker), zh.contains(marker), "{key}");
            count += 1;
        }
        assert_eq!(count, expected);
    }

    #[test]
    fn file_comparison_filters_and_swap_resolve_in_both_languages() {
        for (key, chinese) in [
            ("remote-diff-rules", "规则"),
            ("remote-diff-rule-trailing", "忽略行尾空白"),
            ("remote-diff-rule-space", "忽略空白变化"),
            ("remote-diff-rule-case", "忽略大小写"),
            ("remote-diff-rule-reset", "重置规则"),
            ("remote-diff-rules-working", "正在更新比较规则…"),
            ("remote-diff-filter-major", "主要差异"),
            ("remote-diff-no-major", "没有主要差异"),
            ("remote-diff-filter-minor", "次要差异"),
            ("remote-diff-no-minor", "没有次要差异"),
            ("remote-diff-filter-all", "全部"),
            ("remote-diff-filter-changes", "仅差异"),
            ("remote-diff-filter-equal", "仅相同"),
            ("remote-diff-filter-context", "上下文（3 行）"),
            ("remote-diff-no-matching-lines", "没有相同的行"),
            ("remote-compare-swap", "交换左右"),
            ("remote-compare-reload", "重载"),
            ("remote-compare-local", "本地"),
            ("compare-home-source-search", "搜索来源"),
            ("compare-home-source-no-match", "没有匹配的来源"),
            ("remote-merge-save-left", "保存左侧"),
            ("remote-merge-save-right", "保存右侧"),
            ("remote-merge-discard-close", "丢弃未保存的对比草稿？"),
            ("remote-compare-show-diff", "返回对比"),
        ] {
            let english = resolve(None, Language::English, key).expect(key);
            assert_ne!(english, chinese, "{key}");
            assert_eq!(
                resolve(None, Language::SimplifiedChinese, key).as_deref(),
                Some(chinese),
                "{key}"
            );
        }
    }

    #[test]
    fn difference_overview_tip_resolves_in_both_languages() {
        let key = "remote-diff-overview-tip";
        let en = resolve(None, Language::English, key).unwrap();
        let zh = resolve(None, Language::SimplifiedChinese, key).unwrap();
        assert!(en.contains("Difference overview"));
        assert!(zh.contains("差异概览"));
    }

    #[test]
    fn difference_merge_strings_resolve_in_both_languages() {
        let mut count = 0;
        for (key, _) in include_str!("../locales/en-US/file-comparison.ftl")
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .filter(|(key, _)| key.starts_with("remote-merge-"))
        {
            let en = resolve(None, Language::English, key).expect(key);
            let zh = resolve(None, Language::SimplifiedChinese, key).expect(key);
            assert_ne!(en, zh, "{key}");
            for marker in ["$side", "$old", "$new"] {
                assert_eq!(en.contains(marker), zh.contains(marker), "{key} {marker}");
            }
            count += 1;
        }
        assert_eq!(count, 18);
        let key = "remote-compare-resize";
        assert!(
            resolve(None, Language::English, key)
                .unwrap()
                .contains("double-click")
        );
        assert!(
            resolve(None, Language::SimplifiedChinese, key)
                .unwrap()
                .contains("双击")
        );
    }

    #[test]
    fn hexadecimal_comparison_strings_resolve_in_both_languages() {
        let mut count = 0;
        for (key, _) in include_str!("../locales/en-US/file-comparison.ftl")
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .filter(|(key, _)| key.starts_with("hex-compare-"))
        {
            let en = resolve(None, Language::English, key).expect(key);
            let zh = resolve(None, Language::SimplifiedChinese, key).expect(key);
            assert_ne!(en, zh, "{key}");
            for marker in ["$index", "$total", "$offset"] {
                assert_eq!(en.contains(marker), zh.contains(marker), "{key} {marker}");
            }
            count += 1;
        }
        assert_eq!(count, 10);
    }

    #[test]
    fn folder_comparison_strings_resolve_in_both_languages() {
        for marker in ["$path", "$source", "$count", "$reason"] {
            check_file_strings("folder-compare-", marker, 53);
        }
    }

    #[test]
    fn commander_strings_resolve_in_both_languages() {
        for marker in ["$host", "$name", "$marked", "$total", "$size"] {
            check_file_strings("commander-", marker, 10);
        }
    }

    #[test]
    fn ssh_password_card_strings_resolve_in_both_languages() {
        let settings = include_str!("../locales/en-US/settings.ftl");
        for (key, _) in settings
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .filter(|(key, _)| key.starts_with("ssh-auth-"))
        {
            let en = resolve(None, Language::English, key).expect(key);
            let zh = resolve(None, Language::SimplifiedChinese, key).expect(key);
            assert_ne!(en, zh, "{key}");
            for marker in ["$target", "$store", "$label", "$count", "$name"] {
                assert_eq!(en.contains(marker), zh.contains(marker), "{key} {marker}");
            }
        }
    }

    #[test]
    fn update_consent_strip_copy_has_english_and_simplified_chinese() {
        for (key, english, chinese) in [
            (
                "updates-consent-message",
                "Check for updates daily? Fetches a small signed file from github.com. No identifiers, no version, no system details. GitHub sees your IP address, as with any download.",
                "是否每天检查更新？JettyTerm 将从 github.com 获取一个小型签名文件。不含标识信息、版本号或系统详细信息。与任何下载一样，GitHub 会看到你的 IP 地址。",
            ),
            ("updates-consent-enable", "Turn on", "开启"),
            ("updates-consent-keep-off", "Keep off", "保持关闭"),
            ("updates-consent-details", "Details", "详情"),
            (
                "updates-consent-dismiss",
                "Not now (asked once more on a later launch)",
                "暂不处理（以后会再询问一次）",
            ),
        ] {
            assert_eq!(
                resolve(None, Language::English, key).as_deref(),
                Some(english)
            );
            assert_eq!(
                resolve(None, Language::SimplifiedChinese, key).as_deref(),
                Some(chinese)
            );
        }
    }

    #[test]
    fn language_pack_watcher_detects_new_directory_and_atomic_save() {
        fn wait_for_change(rx: &mut tokio::sync::mpsc::Receiver<()>) {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while rx.try_recv().is_err() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "missing filesystem notification"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let temp = tempfile::tempdir().expect("temp profile");
        let dir = fs::canonicalize(temp.path()).unwrap().join("locales");
        let (mut watcher, mut rx) = start_watcher(&dir).expect("watch config folder");
        fs::create_dir(&dir).unwrap();
        wait_for_change(&mut rx);
        assert!(watch_dir(&mut watcher, &dir).unwrap().is_some());

        let file = dir.join("zh-CN.ftl");
        fs::write(&file, "app-about = 关于测试\n").unwrap();
        wait_for_change(&mut rx);
        let mut edit = tempfile::NamedTempFile::new_in(&dir).unwrap();
        std::io::Write::write_all(&mut edit, "app-about = 保存成功\n".as_bytes()).unwrap();
        edit.persist(file).unwrap();
        wait_for_change(&mut rx);
        let packs = load_packs(&dir).unwrap().unwrap();
        assert_eq!(
            resolve(Some(&packs), Language::SimplifiedChinese, "app-about").as_deref(),
            Some("保存成功")
        );
    }
}
