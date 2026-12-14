#!/usr/bin/env bash
# The macOS .dmg of a release build (docs/release/SIGNING.md). Used by two jobs of .github/workflows/release-build.yml:
# `build` (the unsigned app, launched from the mounted image) and `sign-macos` (the Developer ID app, never launched:
# that job holds the signing secrets and runs nothing it built).
#
#   macos-dmg.sh create <JettyTerm.app> <note file> <out.dmg>   JettyTerm.app + an Applications link + the note, HFS+ UDZO
#   macos-dmg.sh check <file.dmg> <notices> [--launch]        mount read-only and check the layout, the notices file
#                                                             (byte-identical to <notices>) and Info.plist; --launch
#                                                             also runs `MyXterm --version` from the image
set -euo pipefail

fail() { echo "::error::$*"; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
tmp=${RUNNER_TEMP:-${TMPDIR:-/tmp}}

cmd=${1:?usage: macos-dmg.sh create <app> <note> <out.dmg> | check <dmg> <notices> [--launch]}
case "$cmd" in
  create)
    app=${2:?} note=${3:?} dmg=${4:?}
    [[ -d "$app" ]] || fail "no app at $app"
    [[ -f "$note" ]] || fail "no note file at $note"
    stage=$(mktemp -d "$tmp/dmg-stage.XXXXXX")
    ditto "$app" "$stage/JettyTerm.app"
    ln -s /Applications "$stage/Applications"
    cp "$note" "$stage/"
    rm -f "$dmg"
    # hdiutil sometimes fails with "Resource busy" on hosted runners: retry a few times.
    for attempt in 1 2 3 4; do
      hdiutil create -volname JettyTerm -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg" && break
      echo "hdiutil create failed (attempt $attempt)"; sleep 10
    done
    rm -rf "$stage"
    [[ -f "$dmg" ]] || fail "hdiutil could not create $dmg"
    echo "created $dmg"
    ;;
  check)
    dmg=${2:?} notices=${3:?} launch=${4:-}
    [[ -f "$dmg" ]] || fail "no dmg at $dmg"
    mnt=$(mktemp -d "$tmp/dmg-mount.XXXXXX")
    hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$mnt" "$dmg"
    trap 'hdiutil detach "$mnt" > /dev/null 2>&1 || true' EXIT
    ls -la "$mnt"
    test -L "$mnt/Applications" || fail "the dmg has no Applications link"
    test -d "$mnt/JettyTerm.app" || fail "the dmg has no JettyTerm.app"
    if find "$mnt" -iname 'MyXterm.portable' | grep -c . > /dev/null; then fail "the dmg must not carry the portable marker"; fi
    notes=$(find "$mnt" -maxdepth 1 -type f \( -name SIGNED.txt -o -name UNSIGNED.txt \) | wc -l | tr -d ' ')
    [[ "$notes" == 1 ]] || fail "the dmg must carry exactly one of SIGNED.txt / UNSIGNED.txt (found $notes)"
    if [[ "$launch" == --launch ]]; then
      echo "--- --version from inside the mounted dmg"
      "$mnt/JettyTerm.app/Contents/MacOS/JettyTerm" --version
    fi
    plutil -p "$mnt/JettyTerm.app/Contents/Info.plist" | grep -E 'Version|Identifier'
    "$here/check-notices.sh" "$mnt/JettyTerm.app/Contents/Resources/THIRD_PARTY_LICENSES.md" "$notices"
    hdiutil detach "$mnt"
    trap - EXIT
    echo "dmg ok: $(basename "$dmg")"
    ;;
  *) fail "unknown command $cmd" ;;
esac
