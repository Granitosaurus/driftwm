//! `xdg-session-management-v1`: windows of one app that all share an app id and
//! come back in any order each return to their own place, whether their stand-in
//! holds it (the compositor restarted) or only the session file does (the app
//! did).

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle};

use driftwm::config::Config;
use driftwm::session;
use driftwm::window_ext::WindowExt as _;
use smithay::utils::{Logical, Point};

use super::client::{ClientId, State};
use super::real::TempDir;
use super::relaunch::{client_close, inject_cache, present_token};
use super::{Fixture, PositionOfI32, map_window};
use crate::state::SuspendedId;

use generated::{
    xdg_session_manager_v1::{Reason, XdgSessionManagerV1},
    xdg_session_v1::{self, XdgSessionV1},
    xdg_toplevel_session_v1::{self, XdgToplevelSessionV1},
};

mod generated {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
    #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
    #![allow(missing_docs, clippy::all)]

    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::xdg::shell::client::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::xdg::shell::client::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "./resources/protocols/xdg-session-management-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("./resources/protocols/xdg-session-management-v1.xml");
}

const APP: &str = "browser";

/// What an object was sent, in order.
type Log = Arc<Mutex<Vec<String>>>;

struct FindManager(Arc<Mutex<Option<u32>>>);

impl Dispatch<WlRegistry, FindManager> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        found: &FindManager,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == XdgSessionManagerV1::interface().name
        {
            *found.0.lock().unwrap() = Some(name);
        }
    }
}

impl Dispatch<XdgSessionManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &XdgSessionManagerV1,
        _: generated::xdg_session_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgSessionV1, Log> for State {
    fn event(
        _: &mut Self,
        _: &XdgSessionV1,
        event: xdg_session_v1::Event,
        log: &Log,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        log.lock().unwrap().push(match event {
            xdg_session_v1::Event::Created { session_id } => session_id,
            xdg_session_v1::Event::Restored => "restored".into(),
            xdg_session_v1::Event::Replaced => "replaced".into(),
        });
    }
}

impl Dispatch<XdgToplevelSessionV1, Log> for State {
    fn event(
        _: &mut Self,
        _: &XdgToplevelSessionV1,
        event: xdg_toplevel_session_v1::Event,
        log: &Log,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let xdg_toplevel_session_v1::Event::Restored = event;
        log.lock().unwrap().push("restored".into());
    }
}

/// An app that keeps a session, as Firefox does.
struct App {
    client: ClientId,
    session: XdgSessionV1,
    log: Log,
}

impl App {
    /// Start the app; `id` is the session it saved in an earlier run.
    fn start(f: &mut Fixture, id: Option<&str>) -> Self {
        let client = f.add_client();
        Self::start_in(f, client, id)
    }

    fn start_in(f: &mut Fixture, client: ClientId, id: Option<&str>) -> Self {
        let found = Arc::new(Mutex::new(None));
        let c = f.client(client);
        let registry = c.display.get_registry(&c.qh, FindManager(found.clone()));
        f.roundtrip(client);
        let name = found.lock().unwrap().expect("the global is advertised");
        let c = f.client(client);
        let manager: XdgSessionManagerV1 = registry.bind(name, 1, &c.qh, ());
        let log = Log::default();
        let session = manager.get_session(Reason::Launch, id.map(String::from), &c.qh, log.clone());
        f.roundtrip(client);
        Self {
            client,
            session,
            log,
        }
    }

    /// The id a new session was created under.
    fn id(&self) -> String {
        let log = self.log.lock().unwrap();
        assert_eq!(log.len(), 1, "one answer: {log:?}");
        assert_ne!(log[0], "restored");
        log[0].clone()
    }

    fn was_restored(&self) -> bool {
        *self.log.lock().unwrap() == ["restored"]
    }

    /// Open a window and name it, in Firefox's order: named once it shows.
    fn open(&self, f: &mut Fixture, name: &str, size: (u16, u16)) -> WlSurface {
        let surface = map_window(f, self.client, APP, size);
        let c = f.client(self.client);
        let toplevel = c.window(&surface).xdg_toplevel.clone();
        self.session
            .add_toplevel(&toplevel, name.into(), &c.qh, Log::default());
        f.roundtrip(self.client);
        surface
    }

    /// First half of a restored window's map, up to its initial configure.
    fn begin_restore(&self, f: &mut Fixture, name: &str) -> (WlSurface, Log) {
        let log = Log::default();
        let c = f.client(self.client);
        let window = c.create_window();
        let surface = window.surface.clone();
        let toplevel = window.xdg_toplevel.clone();
        window.set_app_id(APP);
        self.session
            .restore_toplevel(&toplevel, name.into(), &c.qh, log.clone());
        c.window(&surface).commit();
        f.roundtrip(self.client);
        (surface, log)
    }

    /// Restore a window, mapping at the size it is given (`fallback` if none).
    fn restore(&self, f: &mut Fixture, name: &str, fallback: (u16, u16)) -> Restored {
        let (surface, log) = self.begin_restore(f, name);
        let configured = configured_size(f, self.client, &surface);
        let (w, h) = match configured {
            (0, 0) => fallback,
            (w, h) => (w as u16, h as u16),
        };
        let window = f.client(self.client).window(&surface);
        window.set_size(w, h);
        window.attach_new_buffer();
        window.ack_last_and_commit();
        f.double_roundtrip(self.client);
        Restored {
            surface,
            configured,
            announced: !log.lock().unwrap().is_empty(),
        }
    }
}

struct Restored {
    surface: WlSurface,
    /// The size of the initial configure.
    configured: (i32, i32),
    announced: bool,
}

fn configured_size(f: &mut Fixture, client: ClientId, surface: &WlSurface) -> (i32, i32) {
    let window = f.client(client).window(surface);
    window.configures_received.last().unwrap().1.size
}

fn fixture() -> Fixture {
    let mut f = Fixture::with_config(Config::default());
    f.add_output(1, (1920, 1080));
    f
}

fn window_by_title(f: &mut Fixture, title: &str) -> smithay::desktop::Window {
    f.state()
        .stage
        .windows()
        .filter_map(|w| w.client())
        .find(|w| w.window_title().as_deref() == Some(title))
        .cloned()
        .unwrap()
}

/// The canvas position of the client window behind `surface`.
fn position(f: &mut Fixture, app: &App, surface: &WlSurface) -> Point<i32, Logical> {
    let title = format!("probe-{}", surface.id());
    let window = f.client(app.client).window(surface);
    window.set_title(&title);
    window.commit();
    f.roundtrip(app.client);
    let window = window_by_title(f, &title);
    f.state().stage.position_of_i32(&window).unwrap()
}

fn place(f: &mut Fixture, app: &App, surface: &WlSurface, at: (i32, i32)) {
    let title = format!("probe-{}", surface.id());
    let window = f.client(app.client).window(surface);
    window.set_title(&title);
    window.commit();
    f.roundtrip(app.client);
    let window = window_by_title(f, &title);
    f.state()
        .stage
        .set_position(&window, driftwm::canvas::CanvasLoc::from(at));
}

fn stand_ins(f: &mut Fixture) -> Vec<SuspendedId> {
    f.state()
        .stage
        .windows()
        .filter_map(|w| w.suspended().map(|s| s.id))
        .collect()
}

fn dismiss_all(f: &mut Fixture) {
    for id in stand_ins(f) {
        f.state().dismiss_suspended(id);
    }
}

fn stand_in_named(f: &mut Fixture, name: &str) -> SuspendedId {
    f.state()
        .stage
        .windows()
        .filter_map(|w| w.suspended())
        .find(|s| {
            s.toplevel_key
                .borrow()
                .as_ref()
                .is_some_and(|k| k.name == name)
        })
        .map(|s| s.id)
        .unwrap()
}

/// Two windows at places no auto placement would pick, then a restart of the
/// compositor: a second fixture reading the first one's session file.
fn after_compositor_restart(dir: &TempDir) -> (Fixture, String) {
    let path = dir.path().join("session.json");
    let mut f = fixture();
    inject_cache(&mut f, dir, &[APP]);
    f.state().session_store.path = Some(path.clone());
    let app = App::start(&mut f, None);
    let a = app.open(&mut f, "a", (500, 400));
    let b = app.open(&mut f, "b", (700, 300));
    place(&mut f, &app, &a, (-3000, 40));
    place(&mut f, &app, &b, (2500, -900));
    f.state().session_store_write_now();

    let mut g = fixture();
    inject_cache(&mut g, dir, &[APP]);
    g.state().session_store.path = Some(path);
    g.state().load_session();
    (g, app.id())
}

#[test]
fn windows_return_to_their_own_places_when_the_app_restarts() {
    let mut f = fixture();
    let app = App::start(&mut f, None);
    let id = app.id();
    let a = app.open(&mut f, "a", (500, 400));
    let b = app.open(&mut f, "b", (700, 300));
    place(&mut f, &app, &a, (-3000, 40));
    place(&mut f, &app, &b, (2500, -900));
    client_close(&mut f, app.client, &a);
    client_close(&mut f, app.client, &b);
    f.kill_client(app.client);

    let app = App::start(&mut f, Some(&id));
    assert!(app.was_restored());
    let b = app.restore(&mut f, "b", (100, 100));
    let a = app.restore(&mut f, "a", (100, 100));
    assert!(a.announced && b.announced);
    assert_eq!(
        a.configured,
        (500, 400),
        "sized from the initial configure on"
    );
    assert_eq!(b.configured, (700, 300));
    assert_eq!(position(&mut f, &app, &a.surface), (-3000, 40).into());
    assert_eq!(position(&mut f, &app, &b.surface), (2500, -900).into());
}

#[test]
fn only_the_first_restored_window_takes_the_focus() {
    let mut f = fixture();
    let app = App::start(&mut f, None);
    let id = app.id();
    for name in ["a", "b"] {
        app.open(&mut f, name, (400, 300));
    }
    f.kill_client(app.client);
    f.dispatch();

    let app = App::start(&mut f, Some(&id));
    app.restore(&mut f, "a", (100, 100));
    let first = super::keyboard_focus(&mut f);
    assert!(first.is_some());
    app.restore(&mut f, "b", (100, 100));
    assert_eq!(super::keyboard_focus(&mut f), first);
}

#[test]
fn each_window_takes_its_own_stand_in_after_a_compositor_restart() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    assert_eq!(stand_ins(&mut f).len(), 2);

    let app = App::start(&mut f, Some(&id));
    assert!(app.was_restored());
    let b = app.restore(&mut f, "b", (100, 100));
    let a = app.restore(&mut f, "a", (100, 100));
    assert_eq!(b.configured, (700, 300));
    assert_eq!(position(&mut f, &app, &a.surface), (-3000, 40).into());
    assert_eq!(position(&mut f, &app, &b.surface), (2500, -900).into());
    assert!(stand_ins(&mut f).is_empty());
}

#[test]
fn a_stand_in_that_moved_brings_its_window_along() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    let sid = stand_in_named(&mut f, "a");
    let standin = crate::state::StageWindow::Suspended(f.state().find_suspended(sid).unwrap());
    let from = f.state().stage.position_of(&standin).unwrap();
    f.state()
        .stage
        .set_position(&standin, from + Point::from((70, 0)));

    let app = App::start(&mut f, Some(&id));
    let a = app.restore(&mut f, "a", (100, 100));
    assert_eq!(position(&mut f, &app, &a.surface), (-2930, 40).into());
    dismiss_all(&mut f);
}

#[test]
fn a_relaunch_starts_the_app_once_and_a_token_on_the_wrong_window_moves_nothing() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    let (a_slot, b_slot) = (stand_in_named(&mut f, "a"), stand_in_named(&mut f, "b"));
    assert!(f.state().relaunch_suspended(a_slot));
    assert!(f.state().relaunch_suspended(b_slot));
    assert_eq!(f.state().take_relaunch_spawns_for_test().len(), 1);
    let token = f.state().pending_relaunch_token_for_test(a_slot).unwrap();

    let app = App::start(&mut f, Some(&id));
    let b = app.restore(&mut f, "b", (100, 100));
    present_token(&mut f, app.client, &b.surface, token);
    assert_eq!(position(&mut f, &app, &b.surface), (2500, -900).into());
    assert_eq!(stand_ins(&mut f), [a_slot]);
    let a = app.restore(&mut f, "a", (100, 100));
    assert_eq!(position(&mut f, &app, &a.surface), (-3000, 40).into());
}

#[test]
fn the_start_up_queue_launches_a_session_once() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    f.state().session_store.startup_relaunches = stand_ins(&mut f);
    f.state().start_restored_relaunches();
    let app = App::start(&mut f, Some(&id));
    app.restore(&mut f, "a", (100, 100));
    app.restore(&mut f, "b", (100, 100));
    assert_eq!(f.state().take_relaunch_spawns_for_test().len(), 1);
    assert!(stand_ins(&mut f).is_empty());
}

#[test]
fn a_new_window_still_answers_the_relaunch_of_a_named_stand_in() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    let app = App::start(&mut f, Some(&id));
    app.restore(&mut f, "b", (100, 100));
    let a_slot = stand_in_named(&mut f, "a");
    assert!(f.state().relaunch_suspended(a_slot));
    let new = app.open(&mut f, "c", (500, 400));
    assert_eq!(position(&mut f, &app, &new), (-3000, 40).into());
    assert!(stand_ins(&mut f).is_empty());
}

#[test]
fn an_unknown_session_or_name_opens_as_new() {
    let mut f = fixture();
    let app = App::start(&mut f, Some("no such session"));
    assert_ne!(app.id(), "no such session");
    let w = app.restore(&mut f, "a", (640, 480));
    assert!(!w.announced);
    assert_eq!(w.configured, (0, 0));
}

#[test]
fn a_removed_window_is_forgotten() {
    let mut f = fixture();
    let app = App::start(&mut f, None);
    let id = app.id();
    let a = app.open(&mut f, "a", (500, 400));
    app.session.remove_toplevel("a".into());
    client_close(&mut f, app.client, &a);
    f.kill_client(app.client);

    let app = App::start(&mut f, Some(&id));
    assert!(app.was_restored());
    assert!(!app.restore(&mut f, "a", (100, 100)).announced);
}

#[test]
fn another_client_takes_the_session_over() {
    let mut f = fixture();
    let first = App::start(&mut f, None);
    let id = first.id();
    first.open(&mut f, "a", (500, 400));
    f.state().session_store_write_now();
    let second = App::start(&mut f, Some(&id));
    f.roundtrip(first.client);
    assert_eq!(first.log.lock().unwrap().last().unwrap(), "replaced");
    assert!(second.was_restored());
    second.restore(&mut f, "a", (100, 100));
}

#[test]
fn a_name_held_by_an_open_window_is_a_protocol_error() {
    let mut f = fixture();
    let app = App::start(&mut f, None);
    app.open(&mut f, "a", (500, 400));
    let other = map_window(&mut f, app.client, APP, (300, 300));
    let c = f.client(app.client);
    let toplevel = c.window(&other).xdg_toplevel.clone();
    app.session
        .add_toplevel(&toplevel, "a".into(), &c.qh, Log::default());
    let _ = c.connection.flush();
    f.pump(5);
    let error = f.client(app.client).protocol_error().unwrap();
    assert_eq!(error.object_interface, "xdg_session_v1");
    assert_eq!(error.code, xdg_session_v1::Error::NameInUse as u32);
    f.skip_baseline_check();
}

#[test]
fn the_places_survive_the_session_file_and_expire() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    let path = dir.path().join("session.json");
    f.state().session_store_write_now();
    let saved = session::read(&path).toplevel_sessions;
    assert_eq!(saved[&id].toplevels.len(), 2);
    assert_eq!(saved[&id].toplevels["a"].size, [500, 400]);

    let long_after = saved[&id].seen + 91 * 24 * 60 * 60;
    f.state().expire_toplevels_for_test(long_after);
    f.state().session_store_write_now();
    assert!(session::read(&path).toplevel_sessions.is_empty());
    dismiss_all(&mut f);
}

/// Untouched and gone within the splash grace, but its name says it is no
/// splash: the slot is not held for a next window.
#[test]
fn quitting_right_after_a_restore_leaves_no_stand_in() {
    let dir = TempDir::new();
    let (mut f, id) = after_compositor_restart(&dir);
    let a_slot = stand_in_named(&mut f, "a");
    assert!(f.state().relaunch_suspended(a_slot));
    let app = App::start(&mut f, Some(&id));
    let a = app.restore(&mut f, "a", (100, 100));
    let b = app.restore(&mut f, "b", (100, 100));
    client_close(&mut f, app.client, &a.surface);
    client_close(&mut f, app.client, &b.surface);
    let left = stand_ins(&mut f);
    dismiss_all(&mut f);
    assert!(left.is_empty(), "{} left", left.len());
}
