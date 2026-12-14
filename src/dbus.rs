// SPDX-License-Identifier: GPL-3.0-only
//! org.freedesktop.FileManager1 on the session bus: other apps ask the file manager to show a
//! folder, point at files in their folder, or show their properties ("Show in folder", "Open
//! containing folder"). Test runs (FILESCTRL_TEST=1) answer under a name of their own,
//! com.vknxworks.FilesCtrl.Test.FileManager1, and never take the real one.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::ui::window::Pending;

const XML: &str = r#"<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItems"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItemProperties"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  </interface>
</node>"#;

pub fn bus_name() -> &'static str {
    if crate::test_mode() { "com.vknxworks.FilesCtrl.Test.FileManager1" } else { "org.freedesktop.FileManager1" }
}

pub fn register(app: &adw::Application) {
    let Some(conn) = app.dbus_connection() else { return };
    let Ok(node) = gio::DBusNodeInfo::for_xml(XML) else { return };
    let Some(iface) = node.lookup_interface("org.freedesktop.FileManager1") else { return };
    let reg = conn
        .register_object("/org/freedesktop/FileManager1", &iface)
        .method_call(|_conn, _sender, _path, _iface, method, params, inv| {
            let uris: Vec<String> = params.child_value(0).get::<Vec<String>>().unwrap_or_default();
            let pending = match method {
                "ShowFolders" => Pending::Open(uris),
                "ShowItems" => Pending::ShowItems(uris),
                "ShowItemProperties" => Pending::Properties(uris),
                _ => {
                    inv.return_error(gio::DBusError::UnknownMethod, "unknown method");
                    return;
                }
            };
            if let Some(app) = crate::app::get() {
                crate::activate(&app, vec![pending]);
            }
            inv.return_value(None);
        })
        .build();
    if reg.is_err() {
        return;
    }
    // Ask for the name; whoever has it keeps it, unless FilesCtrl is the default file manager.
    let flags = if crate::data::defaults::is_default() { gio::BusNameOwnerFlags::ALLOW_REPLACEMENT | gio::BusNameOwnerFlags::REPLACE } else { gio::BusNameOwnerFlags::ALLOW_REPLACEMENT };
    let id = gio::bus_own_name_on_connection(&conn, bus_name(), flags, |_, _| {}, |_, _| {});
    // Kept for the app's lifetime.
    std::mem::forget(id);
    let _ = glib::MainContext::default();
}
