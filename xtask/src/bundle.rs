//! `cargo xtask bundle-macos [--fast]`: builds the binary and wraps it in `target/<profile>/JettyTerm.app`.
//! `release` = shipping build (fat LTO, 1 CGU, ~75 s after any change); `fast` = everyday build (no LTO, 16 CGUs,
//! incremental, ~2 s after a one-file change).
//! Identity values mirror docs/PROJECT_INFO.md. Unsigned until a Developer ID exists (owner gate).

use jettyterm_update::target::MAC_APP_BUNDLE;
use std::path::Path;
use std::process::Command;

const BUNDLE_ID: &str = "org.jettyterm.JettyTerm";
const EXECUTABLE: &str = "JettyTerm";
const LEGACY_RDP_ENGINE: &str = "jettyterm-rdp-legacy-engine";
/// Where the app icon lives in the repo, and the files copied into `Contents/Resources`.
const ICON_DIR: &str = "packaging/icon/macos";
const ICON_FILES: [&str; 2] = ["AppIcon.icns", "Assets.car"];

pub fn macos(root: &Path, profile: &str) -> Result<String, String> {
    let version = workspace_version(root)?;
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    let status = Command::new("cargo")
        .args([
            "build",
            "--profile",
            profile,
            "-p",
            "jettyterm-desktop",
            "-p",
            "jettyterm-vnc-engine",
            "-p",
            "jettyterm-compare-engine",
        ])
        .env("MYXTERM_COMMIT", &commit)
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!("{profile} build failed"));
    }
    build_rdp_engine(root, profile)?;
    let legacy_rdp = profile == "fast" && build_legacy_rdp_engine(root, profile)?;
    let out = root.join("target").join(profile);
    let app = out.join(MAC_APP_BUNDLE);
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    if app.exists() {
        std::fs::remove_dir_all(&app).map_err(|e| format!("{}: {e}", app.display()))?;
    }
    std::fs::create_dir_all(&macos).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&resources).map_err(|e| e.to_string())?;
    std::fs::copy(out.join("jettyterm"), macos.join(EXECUTABLE))
        .map_err(|e| format!("copy binary: {e}"))?;
    // The RDP helper sits next to the app's executable, where the app looks for it (PROTO-003).
    std::fs::copy(
        out.join("jettyterm-rdp-engine"),
        macos.join("jettyterm-rdp-engine"),
    )
    .map_err(|e| format!("copy RDP engine: {e}"))?;
    // The VNC helper, same place (PROTO-004; a member of the main workspace, built with the app above).
    std::fs::copy(
        out.join("jettyterm-vnc-engine"),
        macos.join("jettyterm-vnc-engine"),
    )
    .map_err(|e| format!("copy VNC engine: {e}"))?;
    std::fs::copy(
        out.join("jettyterm-compare-engine"),
        macos.join("jettyterm-compare-engine"),
    )
    .map_err(|e| format!("copy compare engine: {e}"))?;
    std::fs::copy(
        root.join("scripts/vnc/jettyterm-vnc-file-helper"),
        resources.join("jettyterm-vnc-file-helper"),
    )
    .map_err(|e| format!("copy Linux VNC file helper: {e}"))?;
    // The app icon (docs/design/APP_ICON.md): macOS 26 draws the layered icon from Assets.car (CFBundleIconName);
    // older systems read AppIcon.icns (CFBundleIconFile). With only the .icns, macOS 26 puts it on a grey plate at
    // 16 and 32 px, so both are required.
    for icon in ICON_FILES {
        std::fs::copy(root.join(ICON_DIR).join(icon), resources.join(icon))
            .map_err(|e| format!("copy {ICON_DIR}/{icon}: {e}"))?;
    }
    for doc in ["LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md"] {
        let _ = std::fs::copy(root.join(doc), resources.join(doc));
    }
    std::fs::write(
        app.join("Contents/Info.plist"),
        info_plist(&version, &commit),
    )
    .map_err(|e| e.to_string())?;
    let mut helpers = vec![
        macos.join("jettyterm-rdp-engine"),
        macos.join("jettyterm-vnc-engine"),
        macos.join("jettyterm-compare-engine"),
    ];
    if legacy_rdp {
        let destination = macos.join(LEGACY_RDP_ENGINE);
        std::fs::copy(out.join(LEGACY_RDP_ENGINE), &destination)
            .map_err(|e| format!("copy FreeRDP compatibility helper: {e}"))?;
        helpers.push(destination);
    }
    adhoc_sign(&app, &helpers)?;
    Ok(format!(
        "built {} ({version}, {commit}, {profile}); ad-hoc signed, not notarized",
        app.display()
    ))
}

/// Builds an independent editor bundle with explicit document-open support.
pub fn editor_macos(root: &Path, profile: &str) -> Result<String, String> {
    standalone_macos(
        root,
        profile,
        "JettyEditor.app",
        "jettyterm-editor-engine",
        "engines/editor-engine/Cargo.toml",
        editor_info_plist,
    )
}

/// Builds and signs the standalone comparison GUI.
pub fn compare_macos(root: &Path, profile: &str) -> Result<String, String> {
    standalone_macos(
        root,
        profile,
        "JettyCompare.app",
        COMPARE_EXECUTABLE,
        "apps/compare/Cargo.toml",
        compare_info_plist,
    )
}

const COMPARE_EXECUTABLE: &str = "jettyterm-compare-app";

fn standalone_macos(
    root: &Path,
    profile: &str,
    bundle_name: &str,
    executable: &str,
    manifest: &str,
    info_plist: fn(&str) -> String,
) -> Result<String, String> {
    if !cfg!(target_os = "macos") {
        return Err(format!("{bundle_name} packaging requires macOS"));
    }
    let version = manifest_version(root, manifest)?;
    let status = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--profile",
            profile,
            "-p",
            executable,
            "--bin",
            executable,
        ])
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!("{profile} {executable} build failed"));
    }

    let out = root.join("target").join(profile);
    let app = out.join(bundle_name);
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    if app.exists() {
        std::fs::remove_dir_all(&app).map_err(|e| format!("{}: {e}", app.display()))?;
    }
    std::fs::create_dir_all(&macos).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&resources).map_err(|e| e.to_string())?;
    std::fs::copy(out.join(executable), macos.join(executable))
        .map_err(|e| format!("copy {executable}: {e}"))?;
    for doc in ["LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md"] {
        std::fs::copy(root.join(doc), resources.join(doc))
            .map_err(|e| format!("copy {doc}: {e}"))?;
    }
    std::fs::write(app.join("Contents/Info.plist"), info_plist(&version))
        .map_err(|e| e.to_string())?;
    adhoc_sign(&app, &[])?;
    Ok(format!(
        "built {} ({version}, {profile}); ad-hoc signed, not notarized",
        app.display()
    ))
}

fn editor_info_plist(version: &str) -> String {
    let short = version.split(['-', '+']).next().unwrap_or(version);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>JettyEditor</string>
  <key>CFBundleDisplayName</key><string>JettyEditor</string>
  <key>CFBundleIdentifier</key><string>org.myxterm.JettyEditor</string>
  <key>CFBundleExecutable</key><string>jettyterm-editor-engine</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{short}</string>
  <key>CFBundleVersion</key><string>{short}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Text document</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array><string>public.text</string></array>
    </dict>
  </array>
</dict>
</plist>
"#
    )
}

fn compare_info_plist(version: &str) -> String {
    let short = version.split(['-', '+']).next().unwrap_or(version);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>JettyCompare</string>
  <key>CFBundleDisplayName</key><string>JettyCompare</string>
  <key>CFBundleIdentifier</key><string>org.myxterm.JettyCompare</string>
  <key>CFBundleExecutable</key><string>{COMPARE_EXECUTABLE}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{short}</string>
  <key>CFBundleVersion</key><string>{short}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    )
}

/// Ad-hoc signs the bundle (no Developer ID yet) and checks the result. Without it only the linker's signature on
/// the executable exists, the resources are not sealed, and macOS calls a downloaded (quarantined) copy "damaged"
/// with no Open Anyway (seen 2026-11-30 on a second Mac). Ad-hoc signed, Gatekeeper shows its normal "can't be
/// verified" prompt and Privacy & Security offers Open Anyway. Nested code first, then the bundle (no `--deep`).
fn adhoc_sign(app: &Path, helpers: &[std::path::PathBuf]) -> Result<(), String> {
    let run = |args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let status = Command::new("codesign")
            .args(args)
            .status()
            .map_err(|e| format!("codesign: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("codesign {args:?} failed"))
        }
    };
    use std::ffi::OsStr;
    for helper in helpers {
        run(&[
            OsStr::new("--force"),
            OsStr::new("--sign"),
            OsStr::new("-"),
            helper.as_os_str(),
        ])?;
    }
    run(&[
        OsStr::new("--force"),
        OsStr::new("--sign"),
        OsStr::new("-"),
        app.as_os_str(),
    ])?;
    run(&[
        OsStr::new("--verify"),
        OsStr::new("--deep"),
        OsStr::new("--strict"),
        OsStr::new("--verbose=2"),
        app.as_os_str(),
    ])
}

/// Builds `jettyterm-rdp-engine` (its own workspace, RDP_EMBED_R1 B1) into the same `target/<profile>`.
pub fn build_rdp_engine(root: &Path, profile: &str) -> Result<(), String> {
    let status = Command::new("cargo")
        .args([
            "build",
            "--profile",
            profile,
            "--manifest-path",
            "engines/rdp-engine/Cargo.toml",
            "--target-dir",
            "target",
        ])
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!("RDP engine {profile} build failed"));
    }
    Ok(())
}

/// The local Fast bundle uses externally installed FreeRDP libraries and does not redistribute them.
fn build_legacy_rdp_engine(root: &Path, profile: &str) -> Result<bool, String> {
    let sdk = Command::new("pkg-config")
        .args(["--exists", "freerdp3 = 3.33.2", "winpr3 = 3.33.2"])
        .status()
        .is_ok_and(|status| status.success());
    if !sdk {
        eprintln!("FreeRDP 3.33.2 SDK unavailable; omitting the RDP compatibility helper.");
        return Ok(false);
    }
    let status = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--profile",
            profile,
            "--manifest-path",
            "engines/rdp-engine/Cargo.toml",
            "--target-dir",
            "target",
            "--features",
            "freerdp-legacy",
            "--bin",
            LEGACY_RDP_ENGINE,
        ])
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!(
            "FreeRDP compatibility helper {profile} build failed"
        ));
    }
    Ok(true)
}

/// `MYXTERM_VERSION` (set by the release workflow from the tag), else the desktop crate's version.
fn workspace_version(root: &Path) -> Result<String, String> {
    if let Ok(v) = std::env::var("MYXTERM_VERSION")
        && !v.is_empty()
    {
        return Ok(v);
    }
    manifest_version(root, "apps/desktop/Cargo.toml")
}

fn manifest_version(root: &Path, path: &str) -> Result<String, String> {
    let manifest = std::fs::read_to_string(root.join(path)).map_err(|e| e.to_string())?;
    manifest
        .lines()
        .find_map(|l| {
            l.strip_prefix("version = \"")
                .and_then(|v| v.strip_suffix('"'))
        })
        .map(str::to_string)
        .ok_or_else(|| format!("no version in {path}"))
}

fn info_plist(version: &str, commit: &str) -> String {
    // CFBundleShortVersionString is "major.minor.patch" only; the full version (pre-release, build) goes in CFBundleVersion.
    let short = version.split(['-', '+']).next().unwrap_or(version);
    let build = if version.contains('+') {
        version.to_string()
    } else {
        format!("{version}+{commit}")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>JettyTerm</string>
  <key>CFBundleDisplayName</key><string>JettyTerm</string>
  <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
  <key>CFBundleExecutable</key><string>{EXECUTABLE}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{short}</string>
  <key>CFBundleVersion</key><string>{build}</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleIconName</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>A program you started in a JettyTerm tab wants to control another app.</string>
  <key>NSHumanReadableCopyright</key><string>© 2026 Pavel Stegnii and MyXterm contributors. Apache-2.0. Free and open source forever.</string>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plist_names_the_icon_for_both_old_and_new_macos() {
        let plist = info_plist("1.2.3-beta.1", "abc1234");
        assert!(plist.contains("<key>CFBundleIconFile</key><string>AppIcon</string>"));
        assert!(plist.contains("<key>CFBundleIconName</key><string>AppIcon</string>"));
        assert!(plist.contains("<key>CFBundleShortVersionString</key><string>1.2.3</string>"));
    }

    #[test]
    fn the_plist_uses_the_jettyterm_macos_identity() {
        let plist = info_plist("1.2.3", "abc1234");
        assert!(plist.contains("<key>CFBundleName</key><string>JettyTerm</string>"));
        assert!(plist.contains("<key>CFBundleDisplayName</key><string>JettyTerm</string>"));
        assert!(
            plist.contains("<key>CFBundleIdentifier</key><string>org.jettyterm.JettyTerm</string>")
        );
        assert!(plist.contains("<key>CFBundleExecutable</key><string>JettyTerm</string>"));
    }

    #[test]
    fn the_editor_bundle_has_its_own_identity_and_alternate_text_role() {
        let plist = editor_info_plist("1.2.3");
        for value in [
            "<key>CFBundleIdentifier</key><string>org.myxterm.JettyEditor</string>",
            "<key>CFBundleExecutable</key><string>jettyterm-editor-engine</string>",
            "<key>CFBundleTypeRole</key><string>Editor</string>",
            "<key>LSHandlerRank</key><string>Alternate</string>",
            "<array><string>public.text</string></array>",
        ] {
            assert!(plist.contains(value), "{value}");
        }
    }

    #[test]
    fn the_compare_bundle_has_its_own_identity_and_no_document_types() {
        let plist = compare_info_plist("1.2.3-beta.1+abc1234");
        for value in [
            "<key>CFBundleName</key><string>JettyCompare</string>",
            "<key>CFBundleDisplayName</key><string>JettyCompare</string>",
            "<key>CFBundleIdentifier</key><string>org.myxterm.JettyCompare</string>",
            "<key>CFBundleExecutable</key><string>jettyterm-compare-app</string>",
            "<key>CFBundlePackageType</key><string>APPL</string>",
            "<key>CFBundleShortVersionString</key><string>1.2.3</string>",
            "<key>CFBundleVersion</key><string>1.2.3</string>",
        ] {
            assert!(plist.contains(value), "{value}");
        }
        assert!(!plist.contains("CFBundleDocumentTypes"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_compare_bundle_requires_macos() {
        for profile in ["fast", "release"] {
            assert_eq!(
                compare_macos(Path::new(""), profile),
                Err("JettyCompare.app packaging requires macOS".into())
            );
        }
    }

    #[test]
    fn the_icon_files_the_bundle_copies_are_in_the_repo() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for icon in ICON_FILES {
            let path = root.join(ICON_DIR).join(icon);
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            assert!(len > 0, "{} is missing or empty", path.display());
        }
    }
}
