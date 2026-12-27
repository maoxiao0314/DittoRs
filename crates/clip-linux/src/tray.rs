//! StatusNotifierItem and its flat DBusMenu share a connection and a unique bus name.
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::Sender,
    },
    time::Duration,
};

use clip_platform::{Event, Foreground, engine::CaptureGate, i18n::tray};
use zbus::{Connection, ObjectPath, Variant, block_on, connection::Builder, fdo::DBusProxy};

use crate::{Linux, x11::Target};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "/StatusNotifierItem";
const MENU: &str = "/MenuBar";
const BUS_MENU: &str = "com.canonical.dbusmenu";

type Events = Sender<Event<Linux>>;

struct Item(Events, CaptureGate);

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        "dittors"
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "DittoRs"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        if self.1.paused() {
            "media-playback-pause"
        } else {
            "edit-paste"
        }
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU)
    }
    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.0.send(Event::TrayToggle {
            target: Target::snapshot(),
            shell_press: None,
        });
    }
}

struct Menu {
    events: Events,
    gate: CaptureGate,
    revision: Arc<AtomicU32>,
}

type Props = HashMap<String, Variant<'static>>;
type Node = (i32, Props, Vec<Variant<'static>>);

impl Menu {
    fn props(&self, id: i32) -> Props {
        if id == 0 {
            return Props::from([("children-display".into(), Variant::from("submenu"))]);
        }
        let labels = tray::menu_labels(self.gate.paused());
        let Some(&label) = usize::try_from(id).ok().and_then(|i| labels.get(i - 1)) else {
            return Props::new();
        };
        Props::from([("label".into(), Variant::from(label))])
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(out_args("revision", "layout"))]
    fn get_layout(&self, id: i32, depth: i32, _names: Vec<String>) -> (u32, Node) {
        let mut children = Vec::new();
        if id == 0 && depth != 0 {
            for n in 1..=7 {
                let node: Node = (n, self.props(n), Vec::new());
                children.push(Variant::new(node));
            }
        }
        (
            self.revision.load(Ordering::Acquire),
            (id, self.props(id), children),
        )
    }

    fn get_group_properties(&self, ids: Vec<i32>, _names: Vec<String>) -> Vec<(i32, Props)> {
        let ids = if ids.is_empty() {
            (0..=7).collect()
        } else {
            ids
        };
        ids.into_iter().map(|id| (id, self.props(id))).collect()
    }

    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<Variant<'static>> {
        self.props(id)
            .remove(name)
            .ok_or_else(|| zbus::fdo::Error::UnknownProperty(name.to_owned()))
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    fn event_group(&self, events: Vec<(i32, String, Variant<'_>, u32)>) -> Vec<i32> {
        let mut invalid = Vec::new();
        for (id, action, data, time) in events {
            if (0..=7).contains(&id) {
                self.event(id, &action, data, time);
            } else {
                invalid.push(id);
            }
        }
        invalid
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn event(&self, id: i32, action: &str, _data: Variant<'_>, _time: u32) {
        if action != "clicked" {
            return;
        }
        let event = match id {
            1 => Event::Wake(Target::snapshot()),
            2 => Event::PauseHotkey,
            3 => Event::Settings(Target::snapshot()),
            4 => Event::OpenLogs,
            5 => Event::ImportDitto,
            6 => Event::CheckUpdates,
            7 => Event::Stopped,
            _ => return,
        };
        let _ = self.events.send(event);
    }
}

fn session() -> Builder<'static> {
    Builder::session().method_timeout(Duration::from_secs(2))
}

async fn watched_bus(builder: Builder<'_>) -> Option<Connection> {
    let bus = builder.build().await.ok()?;
    let proxy = DBusProxy::new(&bus).await.ok()?;
    let name = WATCHER.try_into().ok()?;
    proxy.name_has_owner(name).await.ok()?.then_some(bus)
}

pub(crate) struct Tray {
    bus: Connection,
    revision: Arc<AtomicU32>,
}

impl Tray {
    pub(crate) fn available() -> bool {
        block_on(watched_bus(session())).is_some()
    }

    pub(crate) fn start(events: Events, gate: CaptureGate) -> Option<Self> {
        let revision = Arc::new(AtomicU32::new(1));
        let menu = Menu {
            events: events.clone(),
            gate: gate.clone(),
            revision: revision.clone(),
        };
        let builder = session()
            .serve_at(ITEM, Item(events.clone(), gate))
            .serve_at(MENU, menu);
        block_on(async {
            let bus = watched_bus(builder).await?;
            if let Err(e) = bus
                .call_method(
                    Some(WATCHER),
                    "/StatusNotifierWatcher",
                    Some(WATCHER),
                    "RegisterStatusNotifierItem",
                    &(ITEM,),
                )
                .await
            {
                let _ = events.send(Event::Warning(crate::native(format!(
                    "RegisterStatusNotifierItem: {e}"
                ))));
                return None;
            }
            Some(Self { bus, revision })
        })
    }

    pub(crate) fn refresh(&self) {
        block_on(async {
            let _ = self
                .bus
                .emit_signal(
                    None::<&str>,
                    ITEM,
                    "org.kde.StatusNotifierItem",
                    "NewIcon",
                    &(),
                )
                .await;
            let rev = self.revision.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            let _ = self
                .bus
                .emit_signal(None::<&str>, MENU, BUS_MENU, "LayoutUpdated", &(rev, 0_i32))
                .await;
        });
    }

    pub(crate) fn notify(&self, text: &str) {
        block_on(send_notification(&self.bus, text));
    }
}

async fn send_notification(bus: &Connection, text: &str) {
    const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
    let _ = bus
        .call_method(
            Some(NOTIFICATIONS),
            "/org/freedesktop/Notifications",
            Some(NOTIFICATIONS),
            "Notify",
            &(
                "DittoRs",
                0u32,
                "edit-paste",
                text,
                "",
                Vec::<String>::new(),
                Props::new(),
                2500i32,
            ),
        )
        .await;
}

pub(crate) fn notify(text: &str) {
    block_on(async {
        if let Ok(bus) = session().build().await {
            send_notification(&bus, text).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use zbus::{OwnedVariant, Proxy};

    #[test]
    fn menu_ignores_out_of_range_ids() {
        let menu = Menu {
            events: mpsc::channel().0,
            gate: CaptureGate::default(),
            revision: Arc::new(AtomicU32::new(1)),
        };
        for id in [i32::MIN, -1, 8, i32::MAX] {
            assert!(menu.props(id).is_empty());
        }
        assert!(menu.props(0).contains_key("children-display"));
        assert!(menu.props(7).contains_key("label"));
    }

    struct Watcher(Sender<String>);

    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        fn register_status_notifier_item(&self, path: &str) {
            let _ = self.0.send(path.to_owned());
        }
    }

    #[test]
    #[ignore = "requires an isolated DBUS session"]
    fn isolated_bus_watcher_menu_and_pause_refresh() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(std::env::var("DITTORS_TEST_DBUS").as_deref(), Ok("1"));
        let (tx, rx) = mpsc::channel();
        let gate = CaptureGate::default();
        assert!(!Tray::available());
        assert!(Tray::start(tx.clone(), gate.clone()).is_none());
        assert!(rx.try_recv().is_err());
        let broken = block_on(session().name(WATCHER).build())?;
        assert!(Tray::start(tx.clone(), gate.clone()).is_none());
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1))?,
            Event::Warning(_)
        ));
        block_on(broken.release_name(WATCHER))?;
        let (registered, path) = mpsc::channel();
        let watcher = block_on(
            session()
                .name(WATCHER)
                .serve_at("/StatusNotifierWatcher", Watcher(registered))
                .build(),
        )?;
        assert!(Tray::available());
        // The daemon hands the live connection to a different thread after startup.
        let capture = gate.clone();
        let tray = std::thread::spawn(move || Tray::start(tx, capture))
            .join()
            .map_err(|_| "tray startup panicked")?
            .ok_or("tray registration failed")?;
        assert_eq!(path.recv_timeout(Duration::from_secs(1))?, ITEM);
        let name = tray.bus.unique_name().ok_or("no bus name")?.as_str();
        let item = block_on(Proxy::new(
            &watcher,
            name,
            ITEM,
            "org.kde.StatusNotifierItem",
        ))?;
        assert_eq!(block_on(item.get_property::<String>("Status"))?, "Active");
        block_on(item.call::<_, _, ()>("Activate", &(0i32, 0i32)))?;
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1))?,
            Event::TrayToggle { .. }
        ));
        let menu = block_on(Proxy::new(&watcher, name, MENU, BUS_MENU))?;
        type Layout = (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));
        let layout = || -> zbus::Result<Layout> {
            block_on(menu.call("GetLayout", &(0i32, -1i32, Vec::<String>::new())))
        };
        let (rev, (_, _, items)) = layout()?;
        assert_eq!(items.len(), 7);
        for id in 1..=7 {
            block_on(menu.call::<_, _, ()>("Event", &(id, "clicked", Variant::from(0i32), 1u32)))?;
            let event = rx.recv_timeout(Duration::from_secs(1))?;
            assert!(matches!(
                (id, event),
                (1, Event::Wake(_))
                    | (2, Event::PauseHotkey)
                    | (3, Event::Settings(_))
                    | (4, Event::OpenLogs)
                    | (5, Event::ImportDitto)
                    | (6, Event::CheckUpdates)
                    | (7, Event::Stopped)
            ));
        }
        assert!(gate.toggle());
        tray.refresh();
        assert!(layout()?.0 > rev);
        let item = block_on(Proxy::new(
            &watcher,
            name,
            ITEM,
            "org.kde.StatusNotifierItem",
        ))?;
        assert_eq!(
            block_on(item.get_property::<String>("IconName"))?,
            "media-playback-pause"
        );
        let properties: Vec<(i32, HashMap<String, OwnedVariant>)> =
            block_on(menu.call("GetGroupProperties", &(vec![2i32], Vec::<String>::new())))?;
        assert_eq!(
            <&str>::try_from(&properties[0].1["label"])?,
            tray::resume_label()
        );
        Ok(())
    }
}
