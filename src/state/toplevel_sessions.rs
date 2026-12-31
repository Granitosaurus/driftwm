//! What `xdg-session-management-v1` names are worth: each named toplevel's place
//! is kept in the session file, and a client that asks for a name back gets the
//! window's stand-in if it left one, else the place it was last at. Unlike the
//! match by app id in `relaunch.rs`, this one tells an app's windows apart.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;

use smithay::desktop::Window;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Size};
use smithay::wayland::seat::WaylandFocus;

use driftwm::canvas::{CanvasRect, Chrome, content_to_rule, rule_to_content};
use driftwm::protocols::session_management::{
    SessionManagementHandler, SessionManagementState, ToplevelKey,
};
use driftwm::session::{SavedToplevel, ToplevelSession};

use super::relaunch::RelaunchMatch;
use super::session_store::{now_unix, valid_geometry};
use super::{AdoptOrigin, DriftWm, SuspendedId};

/// How long the place of a window no client asked for is kept. Clients rarely
/// say a window is gone for good (Firefox never does).
const KEEP_UNSEEN_SECS: u64 = 90 * 24 * 60 * 60;
/// Most sessions, and most windows of one, kept in the file. The longest unseen
/// go first.
const MAX_SESSIONS: usize = 128;
const MAX_TOPLEVELS: usize = 256;

/// The places of every named toplevel, by session id.
#[derive(Default)]
pub struct ToplevelSessions {
    pub(super) saved: BTreeMap<String, ToplevelSession>,
    /// Open sessions a restored window has already landed from.
    landed: HashSet<String>,
}

/// A window's name, and whether it came back under it.
#[derive(Debug, Clone)]
struct Membership {
    key: ToplevelKey,
    restore: Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Restore {
    /// Named by a running client: a new window.
    No,
    /// Asked for its place, not placed yet.
    Pending,
    Done,
}

#[derive(Default)]
struct WindowMembership(RefCell<Option<Membership>>);

fn membership(window: &Window) -> Option<Membership> {
    window
        .user_data()
        .get::<WindowMembership>()?
        .0
        .borrow()
        .clone()
}

fn set_membership(window: &Window, membership: Option<Membership>) {
    *window
        .user_data()
        .get_or_insert(WindowMembership::default)
        .0
        .borrow_mut() = membership;
}

/// The name `window` has in its client's session.
pub fn toplevel_key(window: &Window) -> Option<ToplevelKey> {
    membership(window).map(|m| m.key)
}

/// Where a window that asked for its place goes.
#[derive(Debug, Clone, Copy)]
pub(super) enum SessionSlot {
    StandIn(SuspendedId),
    /// The content rect it last had.
    Rect(CanvasRect),
}

impl DriftWm {
    /// The place `window` asked for and is still to get.
    pub(super) fn session_slot(&self, window: &Window) -> Option<SessionSlot> {
        let member = membership(window).filter(|m| m.restore == Restore::Pending)?;
        if let Some(sid) = self.standin_named(&member.key) {
            return Some(SessionSlot::StandIn(sid));
        }
        let saved = self
            .toplevel_sessions
            .saved
            .get(&member.key.session)?
            .toplevels
            .get(&member.key.name)?;
        if !valid_geometry(saved.size, saved.position) {
            return None;
        }
        let size = Size::from((saved.size[0], saved.size[1]));
        let [x, y] = saved.position;
        Some(SessionSlot::Rect(CanvasRect::new(
            rule_to_content(x, y, size, Chrome::NONE),
            size,
        )))
    }

    fn standin_named(&self, key: &ToplevelKey) -> Option<SuspendedId> {
        self.stage
            .windows()
            .filter_map(|w| w.suspended())
            .find(|s| s.toplevel_key.borrow().as_ref() == Some(key))
            .map(|s| s.id)
    }

    /// Announce `slot` with the initial configure, so the client maps at its
    /// old size.
    pub(super) fn offer_session_slot(&mut self, window: &Window, slot: SessionSlot) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        if toplevel.is_initial_configure_sent() {
            return;
        }
        let size: Size<i32, Logical> = match slot {
            SessionSlot::StandIn(sid) => match self.find_suspended(sid) {
                Some(s) => self.adopt_rect(&s).1,
                None => return,
            },
            SessionSlot::Rect(rect) => rect.size,
        };
        toplevel.with_pending_state(|state| state.size = Some(size));
        if let Some(key) = toplevel_key(window) {
            self.session_management_state.send_restored(&key);
        }
    }

    /// The stand-in named for `window`, unless a grab holds it: then the adopt
    /// is stashed for the release, as a relaunch's is.
    pub(super) fn claim_named_standin(
        &mut self,
        window: &Window,
        root: &WlSurface,
        sid: SuspendedId,
    ) -> Option<RelaunchMatch> {
        if self.adopt_fights_a_grab(window, sid) {
            self.pend_named_return(sid);
            self.defer_adoption(root, sid, AdoptOrigin::FirstCommit);
            return None;
        }
        Some(RelaunchMatch::Adopt(sid))
    }

    /// Whether a sibling restored from `window`'s session landed before it. The
    /// first one opens like any new window; the rest leave focus and camera be.
    pub(super) fn session_landed(&self, window: &Window) -> bool {
        toplevel_key(window).is_some_and(|key| self.session_restored(&key.session))
    }

    fn session_restored(&self, session: &str) -> bool {
        self.session_management_state.in_use(session)
            && self.toplevel_sessions.landed.contains(session)
    }

    /// `window` got its place, or was placed without one.
    pub(super) fn finish_session_restore(&mut self, window: &Window) {
        let Some(member) = membership(window).filter(|m| m.restore == Restore::Pending) else {
            return;
        };
        // An app asks by name for its real windows, never for a splash.
        self.touch_young_window(window);
        self.toplevel_sessions
            .landed
            .insert(member.key.session.clone());
        set_membership(
            window,
            Some(Membership {
                restore: Restore::Done,
                ..member
            }),
        );
    }

    /// Whether stand-in `sid` is another window's than `window`, which came back
    /// under its own name. An app restoring several windows shows one launch
    /// token on whichever it likes, and all of them have its app id.
    pub(crate) fn named_for_another(&self, window: &Window, sid: SuspendedId) -> bool {
        let Some(member) = membership(window).filter(|m| m.restore != Restore::No) else {
            return false;
        };
        self.find_suspended(sid).is_some_and(|s| {
            s.toplevel_key
                .borrow()
                .as_ref()
                .is_some_and(|key| *key != member.key)
        })
    }

    /// Whether launching stand-in `sid` would start its app a second time: one
    /// of the same session is starting, and brings this window back with it.
    pub(super) fn session_is_starting(&self, sid: SuspendedId) -> bool {
        let Some(session) = self.standin_session(sid) else {
            return false;
        };
        !self.session_restored(&session)
            && self.pending_relaunches.keys().any(|&other| {
                other != sid && self.standin_session(other).as_ref() == Some(&session)
            })
    }

    /// Whether the client behind stand-in `sid` is running, and so brings back
    /// by itself what it still remembers.
    pub(super) fn session_is_running(&self, sid: SuspendedId) -> bool {
        self.standin_session(sid)
            .is_some_and(|session| self.session_management_state.in_use(&session))
    }

    fn standin_session(&self, sid: SuspendedId) -> Option<String> {
        let standin = self.find_suspended(sid)?;
        let key = standin.toplevel_key.borrow();
        key.as_ref().map(|key| key.session.clone())
    }

    /// Record where a named window is as it goes away. Ahead of the teardown,
    /// which drops what the rect is read from.
    pub(crate) fn save_closing_toplevel(
        &mut self,
        window: &Window,
        surface: &WlSurface,
        fullscreen_restore_rect: Option<CanvasRect>,
    ) {
        if toplevel_key(window).is_none() || self.queues_geometry_request(surface) {
            return;
        }
        let rect = fullscreen_restore_rect
            .or_else(|| self.unmap_snapshots.get(&surface.id()).map(|s| s.rect))
            .unwrap_or_else(|| self.markless_suspend_rect(window, surface));
        self.save_toplevel(window, rect);
        self.session_store_mark_dirty();
    }

    /// Record where every open named window is, for the session file.
    pub(super) fn save_open_toplevels(&mut self) {
        let named: Vec<(Window, CanvasRect)> = self
            .stage
            .windows()
            .filter_map(|w| w.client())
            .filter(|w| toplevel_key(w).is_some())
            .filter(|w| {
                w.wl_surface()
                    .is_some_and(|surface| !self.queues_geometry_request(&surface))
            })
            .map(|w| {
                let (loc, size) = self.live_window_rect(w);
                (w.clone(), CanvasRect::new(loc, size))
            })
            .collect();
        for (window, rect) in named {
            self.save_toplevel(&window, rect);
        }
        self.expire_toplevels(now_unix());
    }

    fn save_toplevel(&mut self, window: &Window, rect: CanvasRect) {
        let Some(key) = toplevel_key(window) else {
            return;
        };
        let (x, y) = content_to_rule(rect.loc, rect.size, Chrome::NONE);
        let saved = SavedToplevel {
            position: [x, y],
            size: [rect.size.w, rect.size.h],
            seen: now_unix(),
        };
        if !valid_geometry(saved.size, saved.position) {
            return;
        }
        let session = self.toplevel_sessions.saved.entry(key.session).or_default();
        session.seen = saved.seen;
        session.toplevels.insert(key.name, saved);
    }

    fn expire_toplevels(&mut self, now: u64) {
        let sessions = &self.session_management_state;
        let saved = &mut self.toplevel_sessions.saved;
        let expired = |seen: u64| now.saturating_sub(seen) > KEEP_UNSEEN_SECS;
        for session in saved.values_mut() {
            session.toplevels.retain(|_, t| !expired(t.seen));
            drop_longest_unseen(&mut session.toplevels, MAX_TOPLEVELS, |t| t.seen);
        }
        saved.retain(|id, session| sessions.in_use(id) || !expired(session.seen));
        drop_longest_unseen(saved, MAX_SESSIONS, |s| s.seen);
    }

    #[cfg(test)]
    pub fn expire_toplevels_for_test(&mut self, now: u64) {
        self.expire_toplevels(now);
    }

    fn window_of_toplevel(&self, toplevel: &XdgToplevel) -> Option<Window> {
        let surface = self.xdg_shell_state.get_toplevel(toplevel)?;
        self.window_for_surface(surface.wl_surface())
    }

    /// Unname the open windows in `session`, and its stand-ins if `standins`.
    fn unname_session(&mut self, session: &str, standins: bool) {
        self.toplevel_sessions.landed.remove(session);
        for window in self.stage.windows() {
            if let Some(client) = window.client() {
                if toplevel_key(client).is_some_and(|key| key.session == session) {
                    set_membership(client, None);
                }
            } else if standins && let Some(s) = window.suspended() {
                s.toplevel_key
                    .borrow_mut()
                    .take_if(|key| key.session == session);
            }
        }
    }
}

/// Cut `map` down to `max` entries, the ones with the lowest `seen` first.
fn drop_longest_unseen<T>(map: &mut BTreeMap<String, T>, max: usize, seen: impl Fn(&T) -> u64) {
    if map.len() <= max {
        return;
    }
    let mut by_age: Vec<(u64, String)> = map.iter().map(|(k, v)| (seen(v), k.clone())).collect();
    by_age.sort_unstable();
    for (_, key) in &by_age[..by_age.len() - max] {
        map.remove(key);
    }
}

/// An id no other client can guess: knowing one is what lets a client take the
/// session over.
fn new_session_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl SessionManagementHandler for DriftWm {
    fn session_management_state(&mut self) -> &mut SessionManagementState {
        &mut self.session_management_state
    }

    fn open_session(&mut self, wanted: Option<String>) -> (String, bool) {
        let known = wanted.filter(|id| {
            self.toplevel_sessions.saved.contains_key(id)
                || self.stage.windows().any(|w| {
                    w.suspended().is_some_and(|s| {
                        s.toplevel_key
                            .borrow()
                            .as_ref()
                            .is_some_and(|key| key.session == *id)
                    })
                })
        });
        let restored = known.is_some();
        let id = known.unwrap_or_else(|| {
            new_session_id().unwrap_or_else(|err| {
                tracing::warn!("no random session id: {err}");
                format!("{}-{}", std::process::id(), now_unix())
            })
        });
        self.toplevel_sessions.landed.remove(&id);
        self.toplevel_sessions
            .saved
            .entry(id.clone())
            .or_default()
            .seen = now_unix();
        self.session_store_mark_dirty();
        (id, restored)
    }

    fn session_replaced(&mut self, session: &str) {
        self.unname_session(session, false);
    }

    fn remove_session(&mut self, session: &str) {
        self.unname_session(session, true);
        self.toplevel_sessions.saved.remove(session);
        self.session_store_mark_dirty();
    }

    fn toplevel_configured(&self, toplevel: &XdgToplevel) -> bool {
        self.xdg_shell_state
            .get_toplevel(toplevel)
            .is_none_or(|t| t.is_initial_configure_sent())
    }

    fn add_toplevel(&mut self, toplevel: &XdgToplevel, key: ToplevelKey, restore: bool) {
        let Some(window) = self.window_of_toplevel(toplevel) else {
            return;
        };
        if !restore && let Some(session) = self.toplevel_sessions.saved.get_mut(&key.session) {
            session.toplevels.remove(&key.name);
        }
        let restore = if restore {
            Restore::Pending
        } else {
            Restore::No
        };
        set_membership(&window, Some(Membership { key, restore }));
        self.session_store_mark_dirty();
    }

    fn remove_toplevel(&mut self, toplevel: Option<&XdgToplevel>, key: &ToplevelKey) {
        if let Some(window) = toplevel.and_then(|t| self.window_of_toplevel(t)) {
            set_membership(&window, None);
        }
        if let Some(s) = self
            .standin_named(key)
            .and_then(|sid| self.find_suspended(sid))
        {
            s.toplevel_key.borrow_mut().take();
        }
        if let Some(session) = self.toplevel_sessions.saved.get_mut(&key.session) {
            session.toplevels.remove(&key.name);
        }
        self.session_store_mark_dirty();
    }

    fn rename_toplevel(&mut self, toplevel: &XdgToplevel, key: &ToplevelKey, name: String) {
        if let Some(session) = self.toplevel_sessions.saved.get_mut(&key.session)
            && let Some(saved) = session.toplevels.remove(&key.name)
        {
            session.toplevels.insert(name.clone(), saved);
        }
        if let Some(window) = self.window_of_toplevel(toplevel)
            && let Some(mut member) = membership(&window)
        {
            member.key.name = name;
            set_membership(&window, Some(member));
        }
        self.session_store_mark_dirty();
    }
}

driftwm::delegate_session_management!(DriftWm);
