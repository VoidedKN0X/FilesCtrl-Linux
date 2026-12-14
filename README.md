# FilesCtrl for Linux phones

**A file manager that opens your network shares, for postmarketOS / Phosh.**

The Linux port of [FilesCtrl](https://github.com/VoidedKN0X/FilesCtrl) for Android: the same app,
written natively in Rust with GTK 4 and libadwaita (no emulation, no web view). A high-contrast file
manager with network storage built in: **NFS, SMB, SFTP, FTP/FTPS and WebDAV**, archives opened like
folders, Cryptomator vaults, one-way sync and a storage analyser.

Part of the Ctrl series by VKNXWorks.

## Features

- **Local storage:** your home folder ("Internal storage"), SD cards and USB drives the system mounts,
  phones and cameras gvfs mounts (MTP), and the rest of the file system as far as your user may read it.
  Local folders refresh by themselves when something changes in them
- **Network storage** from one *Add network* button (Places tab):
  - **NFS** v3 and v4 (auto tries v3 first), with uid/gid, NFS port and mount port, "List the server's
    exports" and "Find NFS servers" (only when you tap it), through libnfs
  - **SMB** 2/3 with user, domain/workgroup or guest, through gvfs
  - **SFTP** with password or private key (plus passphrase), **jump hosts** (reach a server through
    another saved one, like `ssh -J`, both host keys checked), through libssh
  - **FTP and FTPS** (explicit TLS on the normal port), through gvfs
  - **WebDAV** (Nextcloud, ownCloud and others) over HTTPS by default; plain HTTP only after a one-time
    warning, and marked *Not encrypted (HTTP)* in Places, through gvfs
- **Checked connections:** SFTP host keys and self-signed FTPS/WebDAV certificates are only trusted after
  you confirm their fingerprint (SHA-256), before any password is sent; a changed key or certificate is
  refused. FilesCtrl reads the certificate itself before gvfs connects, so it can be pinned per server
- **Read-only servers:** switch it on and FilesCtrl hides every option that would change something there
- **Open network files in any app:** files on SMB, FTP and WebDAV servers go to the other app as gvfs
  locations, so videos stream and can be skipped through without downloading first. Files on NFS and SFTP
  servers, in archives and in vaults are copied to FilesCtrl's cache first. **Edit with** keeps the
  changes: a copy is watched and written back to the server every time the other app saves it
- **Copy, move, rename and delete** between the phone and any server, in the background. Names that are
  taken: keep both, replace (folders are merged) or skip. A half-copied file is never left behind
- **Transfers list:** pause, resume, cancel and retry copies, moves and other operations; a retried copy
  skips files that already arrived. Operations keep running when you close the window (FilesCtrl stays in
  the background and keeps the phone from suspending), and a notification says when they're done
- **One-way folder sync** between any two folders (phone or servers), with a dry run that lists every
  copy, replace and delete first, and an optional mirror mode. A sync only ever deletes what the dry run
  you confirmed showed, and a changed file is written next to the old one before it replaces it
- **Storage analyser:** what takes the space in any folder, on the phone or a server: by sub-folder,
  largest files and file type
- **Rename several at once:** find and replace, a name template with a counter, lower or upper case, with
  a preview that stops anything from being replaced
- **Archives:** open ZIP (also AES and ZipCrypto encrypted), 7z (also encrypted with hidden names), RAR
  (RAR4 and RAR5), TAR (.tar.gz, .tar.xz, .tar.zst, .tar.bz2 and more), CPIO, AR/DEB, ISO and single
  compressed files (.gz, .xz, .zst, .bz2 …) like folders, extract them (archive bombs are stopped before
  they fill the phone, and nothing is written outside the destination), and compress to ZIP, 7z or TAR.*
  with optional AES-256 passwords (ZIP and 7z). APKs, e-books, office files and other zip-based files can be
  browsed from their menu
- **Cryptomator vaults:** open a [Cryptomator](https://cryptomator.org) vault (format 8, made with
  Cryptomator 1.6 or newer) wherever it is, on your phone or on any server, with its password. Browse it,
  open, view and edit files, copy in and out, create folders, rename and delete like in any folder;
  everything is encrypted and decrypted on the fly. The password is checked on the phone (scrypt); the
  keys stay in memory only while the vault is unlocked and are wiped when you lock it, when FilesCtrl's app
  lock locks, and after FilesCtrl has been in the background for the time chosen in Settings (5 minutes by
  default). *Remember the password on this phone* saves it encrypted (keyring, and the app lock's key while
  the lock is on). Nothing decrypted is written outside the vault: pictures are decrypted in memory, there
  are no thumbnails for vault files, and tabs inside a vault are remembered as the folder the vault is in.
  A vault file opened in another app is a temporary decrypted copy in FilesCtrl's cache, read-only, deleted when the vault locks or FilesCtrl quits. FilesCtrl uses its own implementation of Cryptomator's published file format and is not made by or
  affiliated with Skymatic
- **Tabs**, restored when you open FilesCtrl again (after FilesCtrl was closed on a server it starts on the
  phone's storage instead of reconnecting), and **dual pane** in landscape and on wide screens: two folders
  side by side, with copy and move from one to the other in one tap
- **Built-in picture viewer** for JPEG, PNG, WebP, GIF, HEIC, AVIF, JPEG XL and more (the phone's own
  sandboxed image loaders), also on servers, in archives and in vaults: swipe through the folder, pinch or
  double-tap to zoom, rotate, photo info (camera, date, exposure, lens), share, delete or open in another app
- **Built-in PDF viewer** (poppler), **hex viewer** and **audio player** (GStreamer), also for files on
  servers, in archives and in vaults
- **Built-in text editor** for config files and notes (UTF-8 with or without BOM, Windows-1252, line
  wrapping, save a copy anywhere), also offered to other apps as *FilesCtrl Text Editor*
- **Checksums:** MD5, SHA-1, SHA-256, SHA-512 and CRC32 of any file, also on servers, with *Compare with*
  for a pasted hash
- **Save to FilesCtrl:** *Open with > Save to FilesCtrl* in any app (or `filesctrl --save-to FILE…`, or
  `--save-text TEXT`) saves a copy into any folder on your phone or a server, in the background. The last
  folder you used is offered first
- **Home screen shortcuts** to folders and bookmarks (entries in the app grid), and your first four
  bookmarks as actions of FilesCtrl's own app-grid entry
- **Your default file manager:** *Settings > Default apps > Use as default file manager* makes FilesCtrl
  open folders for every app (inode/directory in your mimeapps.list, as GNOME Settings sets it). FilesCtrl
  also answers `org.freedesktop.FileManager1` on the session bus (ShowFolders, ShowItems,
  ShowItemProperties), which apps use for "Show in folder"
- **Your servers in other apps' file choosers:** *Settings > Other apps* adds your saved servers as
  bookmarks to the GTK file chooser (removed again while FilesCtrl is locked)
- Multi-select, quick filter and search in subfolders, bookmarks, properties (with folder size on request)
  and permissions (chmod on the phone, NFS and SFTP), list and grid views, sorting (name, size, modified,
  type; descending; folders first) and hidden files
- **Thumbnails** for photos and videos on the phone (also from the shared freedesktop thumbnail store), and
  for photos on servers (up to 25 MB; can be turned off)
- **Back up and restore settings** to a file, in the same format as the Android app's, optionally with
  servers and bookmarks (never passwords, keys or trusted host keys and certificates; a restore never
  weakens privacy settings)
- **Passwords and keys are stored encrypted:** your saved servers, bookmarks, open tabs and last "Save to"
  folder are sealed with AES-256-GCM under a data key kept in the keyring (gnome-keyring); passwords and
  SSH keys are additionally encrypted one by one with a credentials key, and with the app lock's key while
  it's on
- **App lock** with its own PIN (at least 6 digits, PBKDF2 with 600,000 rounds, wrong-PIN waits that
  survive restarts) and optional fingerprint unlock through fprintd; lock again as soon as you leave, after
  1, 5 or 15 minutes or 1 hour away, or only when the app restarts. While locked, saved passwords stay
  encrypted with the PIN, every server connection no running operation needs is closed, and your servers
  disappear from other apps' file choosers. "Forgot PIN?" turns the lock off and forgets the saved
  passwords and keys (the servers stay)
- **English, Dutch, French and German**, following the phone's language
- **Ctrl Tonal look**, as in FilesCtrl 1.21 for Android: every screen built from deep tones of one colour
  family (soft light ones in light mode), cards and settings lists as solid rounded blocks one tone above
  the background with icons in small tiles, the storage ring on Places, and the floating pill tab bar
  (see-through in the bar tone over a blur of what scrolls under it; the selected tab on a soft accent pill with its name). Dark and light
  follow Phosh's dark-style setting or your choice (System, Light, Dark, Black). **Colour from wallpaper**
  (on by default) takes the tones from the phone's accent colour, otherwise from FilesCtrl's sky blue;
  **Reduce transparency** makes the tab bar solid and blurs nothing. Switches tick through feedbackd. The system fonts only
  (the phone's monospace font for sizes, paths and labels)
- **A hidden easter egg**: a folder called "secret" gets a wiggling padlock

## Install

On the phone (postmarketOS / Alpine edge with Phosh), the libraries FilesCtrl uses are mostly there
already; to be sure:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring gvfs gvfs-smb gvfs-dav gvfs-ftp gvfs-mtp libnfs libssh libarchive poppler-glib glycin-loaders-all gst-plugins-base gst-plugins-good
```

Then download `FilesCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the releases page, and:

```sh
tar -xzf FilesCtrl-Linux-*-aarch64-alpine.tar.gz
cd FilesCtrl-Linux-*-aarch64-alpine
sh install.sh
```

It installs into `~/.local` (no root): the binary, the app-grid entry (plus the hidden *FilesCtrl Text
Editor* and *Save to FilesCtrl* entries for "Open with") and the icon.

## Build

Cross-compiled on a PC for the phone (aarch64 musl), never on the phone itself:

```sh
scripts/make-sysroot.sh                          # an Alpine aarch64 sysroot (once)
scripts/build-phone.sh --release                 # cross-build for the phone
scripts/make-release.sh                          # the release tarball
PHONE=user@172.16.42.1 scripts/install-phone.sh  # build and install into the phone's ~/.local
cargo test                                       # unit tests (file systems, archives, vaults, sync, …)
scripts/test-sftp.sh                             # SFTP end to end against a throwaway local sshd
python3 -I scripts/i18n.py table . <android-res> # translation tables from the Android app's strings
sh scripts/gresource.sh                          # the resource list after adding an icon or CSS file
```

For checking on a device, `FILESCTRL_TEST=1` runs a separate instance (app id
`com.vknxworks.FilesCtrl.Test`, its own data folders, keyring items and D-Bus name
`com.vknxworks.FilesCtrl.Test.FileManager1`), so a test never touches the real one. With it,
`FILESCTRL_TAB=places` and `FILESCTRL_PAGE=<step>[;<step>…]` open screens directly: `you`, `settings`,
`server-new`, `transfers`, `places`, `loc:<location key>`, `view:<path>`, `pdf:<path>`, `hex:<path>`,
`audio:<path>`, `edit:<path>`, `props:<path>`, `checksum:<path>`, `analyse`, `sync`, `picker`,
`select:<names>`, `menu:more|sort|select|item=<name>`, `open:<name>`, `copy:<names>`, `paste`,
`extract:<name>`, `compress:<names>`, `batch:<names>`, `deep:<query>`, `unlockvault:<password>`;
`FILESCTRL_AUTO=ok` answers the next dialog. `filesctrl --test-add-server <json>`,
`--test-make-vault <folder> <password>` and `--test-forget-keys` (test runs only) set up and clean up.
`FILESCTRL_TEST_FRAMES=12` scrolls the visible list for 4 s after 12 s and prints the frame times
(`CTRL_BLUR=0` turns the blur behind the tab bar off, `CTRL_BLUR_RADIUS=<px>` changes its radius).

## Licence

GPL-3.0, like FilesCtrl. Archive support uses libarchive (BSD-2-Clause) and sevenz-rust2 (Apache-2.0),
NFS libnfs (LGPL-2.1), SFTP libssh (LGPL-2.1), PDFs poppler (GPL-2.0-or-later).

## What can't exist on Phosh

**Android/data and Android/obb through Shizuku**, **All files access** and **Background activity
(battery optimisation)** are Android permissions; on Linux FilesCtrl reads what your user may read, and
running operations keep the app alive and the phone awake by themselves. **Hide in screenshots** and
**Hide in recent apps**: Wayland compositors give apps no way to keep their window out of screenshots or
the app switcher, so those switches are left out (a settings file from Android that has them on is still
restored). **Your servers in the system file picker** (Android's DocumentsProvider): Linux apps ask for
files through the desktop portal, whose backend belongs to the desktop, so FilesCtrl adds your servers as
GTK file chooser bookmarks instead, and SMB/FTP/WebDAV files open in other apps through gvfs. **The share
sheet** doesn't exist on Phosh: *Share* opens the "Open with" chooser for one file and puts several on the
clipboard as files, and *Save to FilesCtrl* is an "Open with" entry. **Home screen shortcuts** become
app-grid entries, and the long-press shortcuts on the app icon become desktop entry actions. **SMB signing
and encryption switches** are kept with the server but can't be enforced per server: gvfs's SMB client
(Samba) negotiates signing and encryption itself. **NFS 4.2** connects as NFSv4 (libnfs has no minor
version choice). **The phone's screen lock for "Forgot PIN?"**: there is no API for apps to ask for it, so
the reset is confirmed in the app. **Android's Keystore** maps to the keyring (gnome-keyring). **Per-app
language** is an Android setting; FilesCtrl follows the phone's language. **Installing APKs** you tap
isn't possible on Linux: they open like any other zip-based file. **Colour from wallpaper**: Phosh
offers apps no wallpaper colours (Material You), so FilesCtrl works its tones out from the accent colour
chosen in the phone's settings (libadwaita's system accent) the same way Android does from its own
colour. **The app icon** is the Android one on its dark tile: a desktop icon can't switch between the
light and dark tile with the theme, and Phosh has no themed (monochrome) icons. **The Fonts row** in
About is left out: since 1.21 FilesCtrl bundles no fonts on either system, and the Android row still names
fonts it no longer ships.
