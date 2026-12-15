#!/bin/sh
# Builds the phone release tarball: FilesCtrl-Linux-<version>-aarch64-alpine.tar.gz
# (filesctrl, icon, desktop entries, install.sh).
set -eu
cd "$(dirname "$0")/.."
V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sh scripts/build-phone.sh --release
R=target/release-pkg/FilesCtrl-Linux-$V-aarch64-alpine
rm -rf "$R"; mkdir -p "$R"
cp target/aarch64-unknown-linux-musl/release/filesctrl "$R/"
cp data/com.vknxworks.FilesCtrl.desktop data/com.vknxworks.FilesCtrl.Editor.desktop data/com.vknxworks.FilesCtrl.SaveTo.desktop data/com.vknxworks.FilesCtrl.metainfo.xml data/icons/com.vknxworks.FilesCtrl.png LICENSE "$R/"
cat > "$R/install.sh" <<'INST'
#!/bin/sh
# Installs FilesCtrl for the current user (no root). Run on the phone:  sh install.sh
# Needs GTK, libadwaita, the keyring, gvfs, glycin's image loaders, poppler, GStreamer and the
# libraries for NFS, SFTP and archives (most are on Phosh already):
#   sudo apk add gtk4.0 libadwaita gnome-keyring gvfs gvfs-smb gvfs-dav gvfs-mtp libnfs libssh libarchive poppler-glib glycin-loaders-all gst-plugins-base gst-plugins-good
set -eu
cd "$(dirname "$0")"
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
install -m 755 filesctrl ~/.local/bin/filesctrl.new && mv -f ~/.local/bin/filesctrl.new ~/.local/bin/filesctrl
for f in com.vknxworks.FilesCtrl.desktop com.vknxworks.FilesCtrl.Editor.desktop com.vknxworks.FilesCtrl.SaveTo.desktop; do
  sed "s#^Exec=filesctrl#Exec=$HOME/.local/bin/filesctrl#" "$f" > ~/.local/share/applications/$f
done
install -m 644 com.vknxworks.FilesCtrl.png ~/.local/share/icons/hicolor/256x256/apps/
update-desktop-database -q ~/.local/share/applications 2>/dev/null || true
gtk4-update-icon-cache -q -t -f ~/.local/share/icons/hicolor 2>/dev/null || true
echo "FilesCtrl installed. Open it from the app grid."
INST
chmod +x "$R/install.sh"
tar -czf "$R.tar.gz" -C target/release-pkg "$(basename "$R")"
sha256sum "$R.tar.gz" | sed 's# .*/#  #' > "$R.tar.gz.sha256"
echo "$R.tar.gz"
