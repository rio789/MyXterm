#!/usr/bin/env bash
# Rebuild every MyXterm icon asset from the SVG masters in packaging/icon/src (design: docs/design/APP_ICON.md).
#
#   packaging/icon/build.sh
#
# Writes (all committed, so release builds need none of the tools below):
#   packaging/icon/macos/AppIcon.icns     flattened icon for macOS < 26 (iconutil; macOS only)
#   packaging/icon/macos/Assets.car       the layered AppIcon.icon compiled for macOS 26+ (actool from Xcode 26; macOS only)
#   packaging/icon/png/                   mac-1024.png, mac-dark-1024.png, tile-<n>.png
#   packaging/icon/macos/AppIcon.icon/Assets/   chevron.svg, accent.svg (copied from src) and glow.png
#   packaging/windows/myxterm.ico         16-256 px
#   website/favicon.ico, favicon.svg, apple-touch-icon.png
#
# Needs Python 3 with Pillow, and an SVG rasteriser: rsvg-convert on PATH, else the CairoSVG Python package.
# Nothing is installed system-wide: if the Python at hand lacks them, a private venv is created under
# $MYXTERM_ICON_VENV (default: $TMPDIR/jettyterm-icon-venv) and Pillow + CairoSVG are installed there.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/jettyterm-icon.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# CairoSVG loads libcairo at run time; Homebrew's copy is not on the default search path.
for lib in /opt/homebrew/lib /usr/local/lib; do
  [[ -e "$lib/libcairo.2.dylib" ]] && export DYLD_FALLBACK_LIBRARY_PATH="$lib${DYLD_FALLBACK_LIBRARY_PATH:+:$DYLD_FALLBACK_LIBRARY_PATH}"
done

py="${PYTHON:-python3}"
have_deps() {
  "$1" -c 'import PIL' 2>/dev/null && { command -v rsvg-convert >/dev/null || "$1" -c 'import cairosvg' 2>/dev/null; }
}
if ! have_deps "$py"; then
  venv="${MYXTERM_ICON_VENV:-${TMPDIR:-/tmp}/jettyterm-icon-venv}"
  if [[ ! -x "$venv/bin/python" ]]; then
    echo "build: creating a private venv at $venv"
    "$py" -m venv "$venv"
  fi
  py="$venv/bin/python"
  if ! have_deps "$py"; then
    "$py" -m pip install --quiet --disable-pip-version-check 'pillow>=10,<12' 'cairosvg>=2.7,<3'
  fi
  have_deps "$py" || { echo "build: no SVG rasteriser (install librsvg or cairo, e.g. 'brew install cairo')" >&2; exit 1; }
fi

"$py" "$here/render.py" "$here/src" "$work"

mkdir -p "$here/macos" "$here/png"
cp "$work"/mac-1024.png "$work"/mac-dark-1024.png "$work"/tile-*.png "$here/png/"
cp "$work/myxterm.ico" "$repo/packaging/windows/myxterm.ico"
cp "$work/favicon.ico" "$work/favicon.svg" "$work/apple-touch-icon.png" "$repo/website/"

# The layered icon carries the same masters: the chevron and accent layers (outlined, no strokes) and the glow.
mkdir -p "$here/macos/AppIcon.icon/Assets"
cp "$here/src/chevron.svg" "$here/src/accent.svg" "$work/glow.png" "$here/macos/AppIcon.icon/Assets/"

if command -v iconutil >/dev/null; then
  iconutil -c icns "$work/AppIcon.iconset" -o "$here/macos/AppIcon.icns"
  echo "build: wrote macos/AppIcon.icns"
else
  echo "build: iconutil not found (not macOS): macos/AppIcon.icns left as committed" >&2
fi

if command -v xcrun >/dev/null && xcrun --find actool >/dev/null 2>&1; then
  mkdir "$work/car"
  if xcrun actool "$here/macos/AppIcon.icon" --compile "$work/car" --app-icon AppIcon --platform macosx \
      --minimum-deployment-target 11.0 --output-partial-info-plist "$work/car/partial.plist" >"$work/actool.log" 2>&1 \
      && [[ -s "$work/car/Assets.car" ]]; then
    cp "$work/car/Assets.car" "$here/macos/Assets.car"
    echo "build: wrote macos/Assets.car"
  else
    echo "build: actool could not compile AppIcon.icon (needs Xcode 26+): macos/Assets.car left as committed" >&2
    sed 's/^/  actool: /' "$work/actool.log" >&2 || true
  fi
else
  echo "build: actool not found (needs Xcode 26+): macos/Assets.car left as committed" >&2
fi
echo "build: done"
