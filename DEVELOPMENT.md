# FilesCtrl for Linux phones: development

Building, testing and the test hooks. What the app does and how to install it: [README.md](README.md).

Test hooks (every `*_TEST*` variable, screen hooks, test-only options, frame measurements,
`CTRL_BLUR*`) exist only in builds with the `testhooks` cargo feature, which is off by default and
never used by `scripts/build-phone.sh --release` or `scripts/make-release.sh`:
`scripts/build-phone.sh --profile phonetest --features testhooks`, `cargo test --features testhooks`.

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
(the tab bar isn't blurred, as on Android).

### Long runs and large text (test builds)

`FILESCTRL_TEST_SOAK=5` goes back to the first screen and opens the next tab or screen every 5 s, round and
round (`FILESCTRL_TEST_SOAK_ONLY=a,b` only those steps; `blank` is a plain page to compare with), to watch
memory, threads and file descriptors over 10 minutes. `FILESCTRL_TEST_FONT=1.25` or `CTRL_FONT_SCALE=1.25`
scales text like the system's text size and prints `TEST overflow` lines for anything wider than the
window. `CTRL_TEST_RELEASE=1` reports whether closed screens are freed (release.rs; `=0` keeps their
handlers).

## Releases

Releases are built by GitHub Actions, not on the PC (`.github/workflows/ci.yml`): bump `version` in
`Cargo.toml`, write the release note as the commit message's body, push to main. The tests run first;
then `scripts/make-release.sh` builds the tarball natively on aarch64 in Alpine edge, and the release is
published with the tarball, its SHA-256 and a build attestation.
