//! `com.canonical.dbusmenu` D-Bus interface split out of `sni_tray.rs` to stay <= 400 lines.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};

use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Structure, Value};

use crate::sni_icon::{build_tray_menu_entries, tray_action_for_menu_id, TrayAction};

pub(crate) type DbusMenuItem = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// Shared atomic tray state read by both SNI and DBusMenu D-Bus handlers.
pub(crate) struct SharedTrayState {
    pub storing_enabled: AtomicBool,
    pub recording_active: AtomicBool,
    pub menu_revision: AtomicU32,
    pub tx: mpsc::Sender<TrayAction>,
}

pub(crate) struct DbusMenuInterface {
    pub shared: Arc<SharedTrayState>,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenuInterface {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, DbusMenuItem) {
        let rev = self.shared.menu_revision.load(Ordering::Relaxed);
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        let rec = self.shared.recording_active.load(Ordering::Relaxed);
        (rev, build_dbusmenu_root(parent_id, active, rec))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        let rec = self.shared.recording_active.load(Ordering::Relaxed);
        build_tray_menu_entries(active, rec)
            .into_iter()
            .filter(|e| ids.is_empty() || ids.contains(&e.id))
            .map(|e| (e.id, entry_props(&e.label, e.is_separator)))
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> OwnedValue {
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        let rec = self.shared.recording_active.load(Ordering::Relaxed);
        let entry = build_tray_menu_entries(active, rec)
            .into_iter()
            .find(|e| e.id == id);
        let Some(entry) = entry else {
            return OwnedValue::from(zbus::zvariant::Str::from(""));
        };
        entry_props(&entry.label, entry.is_separator)
            .remove(&name)
            .unwrap_or_else(|| OwnedValue::from(zbus::zvariant::Str::from("")))
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id == "clicked" {
            if let Some(action) = tray_action_for_menu_id(id) {
                let _ = self.shared.tx.send(action);
            }
        }
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(signal)]
    pub(crate) async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

fn entry_props(label: &str, is_separator: bool) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    if is_separator {
        props.insert(
            String::from("type"),
            OwnedValue::from(zbus::zvariant::Str::from("separator")),
        );
    } else {
        props.insert(
            String::from("label"),
            OwnedValue::from(zbus::zvariant::Str::from(label.to_string())),
        );
        props.insert(String::from("enabled"), OwnedValue::from(true));
        props.insert(String::from("visible"), OwnedValue::from(true));
    }
    props
}

fn build_dbusmenu_root(
    parent_id: i32,
    storing_enabled: bool,
    recording_active: bool,
) -> DbusMenuItem {
    if parent_id != 0 {
        return (parent_id, HashMap::new(), Vec::new());
    }
    let mut root_props = HashMap::new();
    root_props.insert(
        String::from("children-display"),
        OwnedValue::from(zbus::zvariant::Str::from("submenu")),
    );
    let children = build_tray_menu_entries(storing_enabled, recording_active)
        .into_iter()
        .map(|entry| {
            let props = entry_props(&entry.label, entry.is_separator);
            let empty_children: Vec<Value<'_>> = Vec::new();
            let tup = Structure::from((entry.id, props, empty_children));
            Value::from(tup)
                .try_to_owned()
                .expect("dbusmenu child struct")
        })
        .collect();
    (0, root_props, children)
}
