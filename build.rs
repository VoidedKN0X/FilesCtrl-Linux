// SPDX-License-Identifier: GPL-3.0-only
//! Bundles the CSS and icons into the binary, and links the C libraries the phone already has:
//! libnfs (NFS), libssh (SFTP), libarchive (archives) and poppler-glib (PDFs).

fn main() {
    glib_build_tools::compile_resources(&["data"], "data/resources.gresource.xml", "filesctrl.gresource");
    for lib in ["nfs", "ssh", "archive", "poppler-glib"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
}
