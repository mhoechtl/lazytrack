//! Input idle from the compositor (`ext_idle_notifier_v1`, version 2). Needs a running
//! compositor, so it has no unit test; the run loop's handling of its messages does.

use std::sync::mpsc::Sender;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1,
};

use super::{Msg, now_ms};

/// No input for this long counts as away.
pub const IDLE_MS: i64 = 5 * 60 * 1000;

struct State {
    tx: Sender<Msg>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ext_idle_notifier_v1::ExtIdleNotifierV1);

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let msg = match event {
            ext_idle_notification_v1::Event::Idled => Msg::Idled(now_ms()),
            ext_idle_notification_v1::Event::Resumed => Msg::Resumed(now_ms()),
            _ => return,
        };
        let _ = state.tx.send(msg);
    }
}

/// A connected idle notification, ready to be dispatched on its own thread.
pub struct Idle {
    queue: EventQueue<State>,
    state: State,
}

/// Connect to the compositor and subscribe to input idle. `None` when there is no
/// Wayland display, no seat, or no notifier of version 2.
#[must_use]
pub fn connect(tx: Sender<Msg>) -> Option<Idle> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, queue) = registry_queue_init::<State>(&conn).ok()?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).ok()?;
    let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 = globals.bind(&qh, 2..=2, ()).ok()?;
    let timeout = u32::try_from(IDLE_MS).ok()?;
    notifier.get_input_idle_notification(timeout, &seat, &qh, ());
    Some(Idle {
        queue,
        state: State { tx },
    })
}

impl Idle {
    /// Dispatch until the connection breaks, then report [`Msg::WaylandLost`].
    pub fn run(mut self) {
        while self.queue.blocking_dispatch(&mut self.state).is_ok() {}
        let _ = self.state.tx.send(Msg::WaylandLost(now_ms()));
    }
}
