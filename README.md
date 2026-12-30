# FilesCtrl for Linux phones

[![Tests](https://github.com/VoidedKN0X/FilesCtrl-Linux/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/VoidedKN0X/FilesCtrl-Linux/actions/workflows/ci.yml) [![Latest release](https://img.shields.io/github/v/release/VoidedKN0X/FilesCtrl-Linux?label=release)](https://github.com/VoidedKN0X/FilesCtrl-Linux/releases/latest) [![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue)](LICENSE)

**A file manager that opens your network shares, for postmarketOS / Phosh.**

The Linux port of [FilesCtrl](https://github.com/VoidedKN0X/FilesCtrl) for Android: the same app,
written natively in Rust with GTK 4 and libadwaita (no emulation, no web view). A file manager with
network storage built in: **NFS, SMB, SFTP, FTP/FTPS and WebDAV**, archives opened like folders,
Cryptomator vaults, one-way sync and a storage analyser.

Part of the Ctrl series by VKNXWorks.

## Screenshots

<p>
  <img src="data/screenshots/1-files.png" width="200" alt="Your files">
  <img src="data/screenshots/2-picture-viewer.png" width="200" alt="The built-in picture viewer">
  <img src="data/screenshots/3-settings.png" width="200" alt="Settings">
</p>

## Features

- **Local storage:** your home folder ("Internal storage"), SD cards and USB drives the system mounts,
  phones and cameras gvfs mounts (MTP), and the rest of the file system as far as your user may read it.
  Local folders refresh by themselves when something changes in them
- **Network storage** from one *Add network* button (Places tab):
  - **NFS** v3 and v4 (auto tries v3 first), with uid/gid, NFS port and mount port, "List the server's
    exports" and "Find NFS servers" (only when you tap it), through libnfs
  - **SMB** 2/3 with user, domain/workgroup or guest, through gvfs (needs the optional `gvfs-smb`
    package; without it the server form says so)
  - **SFTP** with password or private key (plus passphrase), **jump hosts** (reach a server through
    another saved one, like `ssh -J`, both host keys checked), through libssh
  - **FTP and FTPS** (explicit TLS on the normal port), through gvfs; plain FTP only after a one-time
    warning, and marked *Not encrypted (FTP)* in Places
  - **WebDAV** (Nextcloud, ownCloud and others) over HTTPS by default; plain HTTP only after a one-time
    warning, and marked *Not encrypted (HTTP)* in Places, through gvfs
- **Checked connections:** SFTP host keys and self-signed FTPS/WebDAV certificates are only trusted after
  you confirm their fingerprint (SHA-256), before any password is sent; a changed key or certificate is
  refused. FilesCtrl reads the certificate itself before gvfs connects, so it can be pinned per server,
  and only lets gvfs go on when its connection shows that same certificate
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
  Cryptomator 1.6 or newer) wherever it is, on your phone or on any server, with its password. Browse
  it, open, view and edit files, copy in and out, create folders, rename and delete like in any folder;
  everything is encrypted and decrypted on the fly. The password is checked on the phone (scrypt); the
  keys stay in memory only while the vault is unlocked and are wiped when you lock it, when FilesCtrl's
  app lock locks, and after FilesCtrl has been in the background for the time chosen in Settings (5
  minutes by default). *Remember the password on this phone* saves it encrypted (keyring, and the app
  lock's key while the lock is on). Nothing decrypted is written outside the vault: pictures are
  decrypted in memory, there are no thumbnails for vault files, and tabs inside a vault are remembered
  as the folder the vault is in. A vault file opened in another app is a temporary decrypted copy in
  FilesCtrl's cache, read-only, deleted when the vault locks or FilesCtrl quits. FilesCtrl uses its own
  implementation of Cryptomator's published file format and is not made by or affiliated with Skymatic
- **Tabs**, restored when you open FilesCtrl again (after FilesCtrl was closed on a server it starts on the
  phone's storage instead of reconnecting), and **dual pane** in landscape and on wide screens: two folders
  side by side, with copy and move from one to the other in one tap
- **Built-in picture viewer** for JPEG, PNG, WebP, GIF, HEIC, AVIF, TIFF, BMP and ICO (the phone's own
  sandboxed image loaders; no JPEG XL, because a damaged one keeps the phone's loader busy for ever), also on servers, in archives and in vaults: swipe through the folder, pinch or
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
  disappear from other apps' file choosers. "Forgot PIN?" (asked twice, then the
  phone's password) erases everything FilesCtrl keeps and turns the lock off last, also when it is cut off
  halfway; your files are never touched
- **English, Dutch, French and German**, following the phone's language
- **Ctrl Tonal look**, as in FilesCtrl for Android: every screen built from deep tones of one colour
  family (soft light ones in light mode), cards and settings lists as solid rounded blocks one tone
  above the background with icons in small tiles, the storage ring on Places, and the floating pill tab
  bar (see-through in the bar tone, unblurred as on Android; the selected tab on a soft accent pill with
  its name). Dark and light follow Phosh's dark-style setting or your choice (System, Light, Dark,
  Black). **Colour from wallpaper** (on by default) takes the tones from the phone's accent colour,
  otherwise from FilesCtrl's sky blue; **Reduce transparency** makes the tab bar solid. The system fonts
  only (the phone's monospace font for sizes, paths and labels)
- **Short vibrations** when you switch tabs, flip a switch or type your PIN; a firmer one when you hold
  a file or folder, and after a wrong PIN. They follow the phone's own feedback setting (feedbackd): on
  silent nothing vibrates. The app has no switch of its own for them.
- **A hidden easter egg**: a folder called "secret" gets a wiggling padlock

## Install

**With apk (recommended).** Add the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk) to the phone once (three commands, in its README), then:

```sh
sudo apk add filesctrl
```

It installs in `/usr` with everything it needs, and updates with the rest of the system (`sudo apk upgrade`, or GNOME Software's updates).

**Or by hand, from a release:**

On the phone (postmarketOS / Alpine edge with Phosh), the libraries FilesCtrl uses are mostly there
already; to be sure:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring gvfs gvfs-dav gvfs-mtp libnfs libssh libarchive poppler-glib glycin-loaders-all gst-plugins-base gst-plugins-good
```

Then download `FilesCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the releases page, and:

```sh
tar -xzf FilesCtrl-Linux-*-aarch64-alpine.tar.gz
cd FilesCtrl-Linux-*-aarch64-alpine
sh install.sh
```

It installs into `~/.local` (no root): the binary, the app-grid entry (plus the hidden *FilesCtrl Text
Editor* and *Save to FilesCtrl* entries for "Open with") and the icon.

## Built by GitHub

**Built by GitHub, not on a personal computer.** Releases are built by [GitHub Actions](.github/workflows/ci.yml)
from the code in this repository, natively on aarch64 in Alpine edge, after the tests pass; the job that
builds has no secrets and the job that publishes runs none of the app's code.

**Check a download.** Compare `sha256sum FilesCtrl-Linux-<version>-aarch64-alpine.tar.gz` with the SHA-256 in
the release notes, and check where it was built with the [GitHub CLI](https://cli.github.com/):
`gh attestation verify FilesCtrl-Linux-<version>-aarch64-alpine.tar.gz -R VoidedKN0X/FilesCtrl-Linux --signer-workflow VoidedKN0X/ctrl-apk/.github/workflows/app-release.yml`
(the release workflow is shared by all Ctrl apps and lives in the Ctrl apk repository).

## Privacy

FilesCtrl has no server of its own and no analytics. It only talks to:

- **the network locations you add** (NFS, SMB, SFTP, FTP/FTPS and WebDAV servers)

Nothing else is contacted. The links on the You page and the links you tap open in your browser.

## Security

Found a security problem? Please don't open a public issue: [report it privately](https://github.com/VoidedKN0X/FilesCtrl-Linux/security/advisories/new). [SECURITY.md](SECURITY.md) says what counts, which versions get fixes and how releases are built and protected.

## What can't exist on Phosh

**Android/data and Android/obb through Shizuku**, **All files access** and **Background activity
(battery optimisation)** are Android permissions; on Linux FilesCtrl reads what your user may read, and
running operations keep the app alive and the phone awake by themselves. **Hide in screenshots** and
**Hide in recent apps**: Wayland compositors give apps no way to keep their window out of screenshots or
the app switcher, so those switches are left out (a settings file from Android that has them on is still
restored). **Your servers in the system file picker** (Android's DocumentsProvider): Linux apps ask for
files through the desktop portal, whose backend belongs to the desktop, so FilesCtrl adds your servers
as GTK file chooser bookmarks instead, and SMB/FTP/WebDAV files open in other apps through gvfs. **The
share sheet** doesn't exist on Phosh: *Share* opens the "Open with" chooser for one file and puts
several on the clipboard as files, and *Save to FilesCtrl* is an "Open with" entry. **Home screen
shortcuts** become app-grid entries, and the long-press shortcuts on the app icon become desktop entry
actions. **SMB signing and encryption switches** aren't shown: gvfs's SMB client (Samba) negotiates
signing and encryption with the server itself and can't be told per server, so the server form says that
instead of showing switches that do nothing (a server's values from an Android backup are kept and go
back into the next backup). **NFS 4.2** connects as NFSv4 (libnfs has no minor version choice). **The
phone's screen lock for "Forgot PIN?"**: there is no API for apps to ask for it, so it asks for the
phone's password. **Android's Keystore** maps to the keyring (gnome-keyring). **Per-app language** is an
Android setting; FilesCtrl follows the phone's language. **Installing APKs** you tap isn't possible on
Linux: they open like any other zip-based file. **Colour from wallpaper**: Phosh offers apps no
wallpaper colours (Material You), so FilesCtrl works its tones out from the accent colour chosen in the
phone's settings (libadwaita's system accent) the same way Android does from its own colour. **The app
icon** is the Android one on its dark tile: a desktop icon can't switch between the light and dark tile
with the theme, and Phosh has no themed (monochrome) icons.

## Development

Building from source and testing: [DEVELOPMENT.md](DEVELOPMENT.md).

## Support the project

FilesCtrl is free and open source. If it's useful to you, you can support development on [GitHub Sponsors](https://github.com/sponsors/VoidedKN0X). Bugs and ideas are welcome in the [issue tracker](https://github.com/VoidedKN0X/FilesCtrl-Linux/issues). Starring the repo helps too.

## The Ctrl series

Native apps for self-hosted services and everyday tools, all with the same design. Most of them exist for Android and for Linux phones (postmarketOS / Phosh). The Android apps install from their Releases page or the [CtrlF-Droid](https://github.com/VoidedKN0X/CtrlF-Droid) F-Droid repo, the Linux apps with apk from the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk).

| App | What it's for | Android | Linux |
| --- | --- | --- | --- |
| AdCtrl | Control your AdGuard Home DNS server | [AdCtrl](https://github.com/VoidedKN0X/AdCtrl) | [AdCtrl-Linux](https://github.com/VoidedKN0X/AdCtrl-Linux) |
| ArrCtrl | Radarr, Sonarr, Prowlarr, Bazarr, qBittorrent, autobrr and Cleanuparr in one app | [ArrCtrl](https://github.com/VoidedKN0X/ArrCtrl) | [ArrCtrl-Linux](https://github.com/VoidedKN0X/ArrCtrl-Linux) |
| AskCtrl | Chat with Claude, OpenAI and your own AI servers, with your own keys | [AskCtrl](https://github.com/VoidedKN0X/AskCtrl) | [AskCtrl-Linux](https://github.com/VoidedKN0X/AskCtrl-Linux) |
| AuthCtrl | Offline two-factor authenticator with an encrypted vault | [AuthCtrl](https://github.com/VoidedKN0X/AuthCtrl) | [AuthCtrl-Linux](https://github.com/VoidedKN0X/AuthCtrl-Linux) |
| BeamCtrl | TV remote for phones with an IR blaster | [BeamCtrl](https://github.com/VoidedKN0X/BeamCtrl) | – |
| BinCtrl | Waste collection calendar for Belgium, with reminders | [BinCtrl](https://github.com/VoidedKN0X/BinCtrl) | [BinCtrl-Linux](https://github.com/VoidedKN0X/BinCtrl-Linux) |
| CallCtrl | Phone app: dialer, call history and in-call screen | [CallCtrl](https://github.com/VoidedKN0X/CallCtrl) | – |
| CameraCtrl | Private camera with RAW (DNG) on every lens | [CameraCtrl](https://github.com/VoidedKN0X/CameraCtrl) | [CameraCtrl-Linux](https://github.com/VoidedKN0X/CameraCtrl-Linux) |
| ChatCtrl | Matrix chat client for matrix.org and self-hosted Synapse | [ChatCtrl](https://github.com/VoidedKN0X/ChatCtrl) | [ChatCtrl-Linux](https://github.com/VoidedKN0X/ChatCtrl-Linux) |
| ClockCtrl | Alarms, timers, stopwatch and world clock | [ClockCtrl](https://github.com/VoidedKN0X/ClockCtrl) | [ClockCtrl-Linux](https://github.com/VoidedKN0X/ClockCtrl-Linux) |
| ContactCtrl | Contacts: browse, edit, import and export | [ContactCtrl](https://github.com/VoidedKN0X/ContactCtrl) | – |
| CordCtrl | Unofficial, native Discord client | [CordCtrl](https://github.com/VoidedKN0X/CordCtrl) | [CordCtrl-Linux](https://github.com/VoidedKN0X/CordCtrl-Linux) |
| CraftyCtrl | Manage Minecraft servers on Crafty Controller | [CraftyCtrl](https://github.com/VoidedKN0X/CraftyCtrl) | [CraftyCtrl-Linux](https://github.com/VoidedKN0X/CraftyCtrl-Linux) |
| DateCtrl | Calendar for the calendars on your phone and your accounts | [DateCtrl](https://github.com/VoidedKN0X/DateCtrl) | [DateCtrl-Linux](https://github.com/VoidedKN0X/DateCtrl-Linux) |
| DiagCtrl | Offline phone tests and reports | [DiagCtrl](https://github.com/VoidedKN0X/DiagCtrl) | – |
| DocCtrl | Private, offline viewer for PDFs, e-books and comics | [DocCtrl](https://github.com/VoidedKN0X/DocCtrl) | [DocCtrl-Linux](https://github.com/VoidedKN0X/DocCtrl-Linux) |
| **FilesCtrl** (this app) | File manager with NFS, SMB, SFTP, FTP and WebDAV | [FilesCtrl](https://github.com/VoidedKN0X/FilesCtrl) | [FilesCtrl-Linux](https://github.com/VoidedKN0X/FilesCtrl-Linux) |
| FluxCtrl | Native Fluxer chat client with voice and video calls | [FluxCtrl](https://github.com/VoidedKN0X/FluxCtrl) | [FluxCtrl-Linux](https://github.com/VoidedKN0X/FluxCtrl-Linux) |
| FrigateCtrl | Watch and review your Frigate NVR cameras | [FrigateCtrl](https://github.com/VoidedKN0X/FrigateCtrl) | [FrigateCtrl-Linux](https://github.com/VoidedKN0X/FrigateCtrl-Linux) |
| GalleryCtrl | Private, offline gallery with an encrypted vault | [GalleryCtrl](https://github.com/VoidedKN0X/GalleryCtrl) | [GalleryCtrl-Linux](https://github.com/VoidedKN0X/GalleryCtrl-Linux) |
| HomeCtrl | Native app for your Home Assistant | [HomeCtrl](https://github.com/VoidedKN0X/HomeCtrl) | [HomeCtrl-Linux](https://github.com/VoidedKN0X/HomeCtrl-Linux) |
| ImmichCtrl | Photos and backup for your Immich server | [ImmichCtrl](https://github.com/VoidedKN0X/ImmichCtrl) | [ImmichCtrl-Linux](https://github.com/VoidedKN0X/ImmichCtrl-Linux) |
| JellyCtrl | Movies, shows, music and Live TV from Jellyfin | [JellyCtrl](https://github.com/VoidedKN0X/JellyCtrl) | [JellyCtrl-Linux](https://github.com/VoidedKN0X/JellyCtrl-Linux) |
| LijnCtrl | Live De Lijn bus and tram departures | [LijnCtrl](https://github.com/VoidedKN0X/LijnCtrl) | [LijnCtrl-Linux](https://github.com/VoidedKN0X/LijnCtrl-Linux) |
| LinkCtrl | Connect your phone and computer (KDE Connect) | [LinkCtrl](https://github.com/VoidedKN0X/LinkCtrl) | [LinkCtrl-Linux](https://github.com/VoidedKN0X/LinkCtrl-Linux) |
| LumenCtrl | Private, offline photo and video editor | [LumenCtrl](https://github.com/VoidedKN0X/LumenCtrl) | [LumenCtrl-Linux](https://github.com/VoidedKN0X/LumenCtrl-Linux) |
| MailCtrl | Email for Gmail and Proton Mail | [MailCtrl](https://github.com/VoidedKN0X/MailCtrl) | [MailCtrl-Linux](https://github.com/VoidedKN0X/MailCtrl-Linux) |
| MapsCtrl | Private, offline maps and navigation | [MapsCtrl](https://github.com/VoidedKN0X/MapsCtrl) | [MapsCtrl-Linux](https://github.com/VoidedKN0X/MapsCtrl-Linux) |
| MemoCtrl | Notes on your Memos server | [MemoCtrl](https://github.com/VoidedKN0X/MemoCtrl) | [MemoCtrl-Linux](https://github.com/VoidedKN0X/MemoCtrl-Linux) |
| NaviCtrl | Music player for Navidrome servers | [NaviCtrl](https://github.com/VoidedKN0X/NaviCtrl) | [NaviCtrl-Linux](https://github.com/VoidedKN0X/NaviCtrl-Linux) |
| NtfyCtrl | Shared ntfy push service for the Ctrl apps, with topics and history | – | [NtfyCtrl-Linux](https://github.com/VoidedKN0X/NtfyCtrl-Linux) |
| PaperCtrl | Scan and browse documents on Paperless-ngx | [PaperCtrl](https://github.com/VoidedKN0X/PaperCtrl) | [PaperCtrl-Linux](https://github.com/VoidedKN0X/PaperCtrl-Linux) |
| PrintCtrl | Bambu Lab printers through Bambuddy, and Spoolman spools | [PrintCtrl](https://github.com/VoidedKN0X/PrintCtrl) | [PrintCtrl-Linux](https://github.com/VoidedKN0X/PrintCtrl-Linux) |
| ProxCtrl | Manage your Proxmox VE server | [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl) | [ProxCtrl-Linux](https://github.com/VoidedKN0X/ProxCtrl-Linux) |
| RecorderCtrl | Private, offline voice recorder | [RecorderCtrl](https://github.com/VoidedKN0X/RecorderCtrl) | [RecorderCtrl-Linux](https://github.com/VoidedKN0X/RecorderCtrl-Linux) |
| ReelCtrl | Video and music player for the files on your phone and network streams | [ReelCtrl](https://github.com/VoidedKN0X/ReelCtrl) | [ReelCtrl-Linux](https://github.com/VoidedKN0X/ReelCtrl-Linux) |
| RideCtrl | Offline maintenance, fuel and mod log for your vehicles | [RideCtrl](https://github.com/VoidedKN0X/RideCtrl) | [RideCtrl-Linux](https://github.com/VoidedKN0X/RideCtrl-Linux) |
| SeerrCtrl | Request movies and shows on Seerr / Jellyseerr | [SeerrCtrl](https://github.com/VoidedKN0X/SeerrCtrl) | [SeerrCtrl-Linux](https://github.com/VoidedKN0X/SeerrCtrl-Linux) |
| SendCtrl | Send files and text to nearby devices with LocalSend | [SendCtrl](https://github.com/VoidedKN0X/SendCtrl) | [SendCtrl-Linux](https://github.com/VoidedKN0X/SendCtrl-Linux) |
| ShutterCtrl | Remote control and photo transfer for Canon cameras | [ShutterCtrl](https://github.com/VoidedKN0X/ShutterCtrl) | – |
| SkyCtrl | Weather, air quality, pollen and warnings for your places | [SkyCtrl](https://github.com/VoidedKN0X/SkyCtrl) | [SkyCtrl-Linux](https://github.com/VoidedKN0X/SkyCtrl-Linux) |
| SoundCtrl | JBL headphones and speakers, without the account | [SoundCtrl](https://github.com/VoidedKN0X/SoundCtrl) | – |
| SumCtrl | Offline calculator, unit converter and work tools | [SumCtrl](https://github.com/VoidedKN0X/SumCtrl) | [SumCtrl-Linux](https://github.com/VoidedKN0X/SumCtrl-Linux) |
| SynapseCtrl | Administer your Matrix Synapse server | [SynapseCtrl](https://github.com/VoidedKN0X/SynapseCtrl) | [SynapseCtrl-Linux](https://github.com/VoidedKN0X/SynapseCtrl-Linux) |
| TalkCtrl | Cardo intercom settings, radio and updates | [TalkCtrl](https://github.com/VoidedKN0X/TalkCtrl) | – |
| TapoCtrl | Tapo plugs, bulbs and cameras on your home network | [TapoCtrl](https://github.com/VoidedKN0X/TapoCtrl) | [TapoCtrl-Linux](https://github.com/VoidedKN0X/TapoCtrl-Linux) |
| TextCtrl | Private SMS and MMS messaging | [TextCtrl](https://github.com/VoidedKN0X/TextCtrl) | – |
| TrueCtrl | Monitor and manage your TrueNAS server | [TrueCtrl](https://github.com/VoidedKN0X/TrueCtrl) | [TrueCtrl-Linux](https://github.com/VoidedKN0X/TrueCtrl-Linux) |
| TubeCtrl | YouTube without ads, with SponsorBlock, Return YouTube Dislike and DeArrow | [TubeCtrl](https://github.com/VoidedKN0X/TubeCtrl) | [TubeCtrl-Linux](https://github.com/VoidedKN0X/TubeCtrl-Linux) |
| VaultCtrl | Bitwarden and Vaultwarden password manager | [VaultCtrl](https://github.com/VoidedKN0X/VaultCtrl) | [VaultCtrl-Linux](https://github.com/VoidedKN0X/VaultCtrl-Linux) |
| WakeCtrl | Keep the screen awake, per app or while charging | [WakeCtrl](https://github.com/VoidedKN0X/WakeCtrl) | – |
| WrtCtrl | Manage your OpenWrt router | [WrtCtrl](https://github.com/VoidedKN0X/WrtCtrl) | [WrtCtrl-Linux](https://github.com/VoidedKN0X/WrtCtrl-Linux) |

## License

GPL-3.0, like FilesCtrl. Archive support uses libarchive (BSD-2-Clause) and sevenz-rust2 (Apache-2.0),
NFS libnfs (LGPL-2.1), SFTP libssh (LGPL-2.1), PDFs poppler (GPL-2.0-or-later).
