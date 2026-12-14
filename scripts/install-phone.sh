#!/bin/sh
# Build FilesCtrl for the phone here, then install it into the phone user's ~/.local (no root
# needed): binary, app-grid entries and icon. A FilesCtrl that is running keeps the old binary
# until it is closed (nothing is killed).
#   PHONE=user@172.16.42.1 scripts/install-phone.sh
set -eu
cd "$(dirname "$0")/.."
PHONE="${PHONE:-user@172.16.42.1}"
SSH_OPTS="${SSH_OPTS:-}"
PROFILE="${PROFILE:-release}"
sh scripts/build-phone.sh --profile "$PROFILE"
tar -cf - -C target/aarch64-unknown-linux-musl/"$PROFILE" filesctrl -C "$PWD/data" com.vknxworks.FilesCtrl.desktop com.vknxworks.FilesCtrl.Editor.desktop com.vknxworks.FilesCtrl.SaveTo.desktop -C "$PWD/data/icons" com.vknxworks.FilesCtrl.png |
ssh $SSH_OPTS "$PHONE" 'set -e
  d=$(mktemp -d); tar -xf - -C "$d"
  mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
  install -m 755 "$d/filesctrl" ~/.local/bin/filesctrl.new && mv -f ~/.local/bin/filesctrl.new ~/.local/bin/filesctrl
  for f in com.vknxworks.FilesCtrl.desktop com.vknxworks.FilesCtrl.Editor.desktop com.vknxworks.FilesCtrl.SaveTo.desktop; do
    sed "s#^Exec=filesctrl#Exec=$HOME/.local/bin/filesctrl#" "$d/$f" > ~/.local/share/applications/$f
  done
  install -m 644 "$d/com.vknxworks.FilesCtrl.png" ~/.local/share/icons/hicolor/256x256/apps/
  rm -rf "$d"
  gtk4-update-icon-cache -q -t -f ~/.local/share/icons/hicolor 2>/dev/null || true
  update-desktop-database -q ~/.local/share/applications 2>/dev/null || true
  echo "installed: ~/.local/bin/filesctrl"'
