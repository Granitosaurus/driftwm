//! `xdg-session-management-v1`: a client names its toplevels, and gets them back
//! where they were after either side restarts. This module holds the objects and
//! the protocol's rules; what is remembered per name, and what restoring does,
//! is the [`SessionManagementHandler`]'s.

use std::sync::Mutex;

use smithay::reexports::{
    wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel,
    wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        backend::GlobalId,
    },
};

use generated::{
    xdg_session_manager_v1::{self, XdgSessionManagerV1},
    xdg_session_v1::{self, XdgSessionV1},
    xdg_toplevel_session_v1::{self, XdgToplevelSessionV1},
};

/// The released `wayland-protocols` crate ships this XML without bindings.
pub mod generated {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
    #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
    #![allow(missing_docs, clippy::all)]

    use smithay::reexports::wayland_protocols::xdg::shell::server::*;
    use smithay::reexports::wayland_server;
    use smithay::reexports::wayland_server::protocol::*;

    pub mod __interfaces {
        use smithay::reexports::wayland_protocols::xdg::shell::server::__interfaces::*;
        use smithay::reexports::wayland_server::backend as wayland_backend;
        use smithay::reexports::wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "./resources/protocols/xdg-session-management-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("./resources/protocols/xdg-session-management-v1.xml");
}

/// A toplevel's identity across restarts: the session's id and its name in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ToplevelKey {
    pub session: String,
    pub name: String,
}

pub trait SessionManagementHandler {
    fn session_management_state(&mut self) -> &mut SessionManagementState;

    /// The id for a client's `get_session`: `wanted` if something is stored
    /// under it, else a new one. The flag says which.
    fn open_session(&mut self, wanted: Option<String>) -> (String, bool);

    /// Another client took the session over: its previous owner's windows are
    /// no longer in it.
    fn session_replaced(&mut self, session: &str);

    /// Forget everything stored under `session`.
    fn remove_session(&mut self, session: &str);

    /// Whether `toplevel` is past its first commit, too late to restore.
    fn toplevel_configured(&self, toplevel: &XdgToplevel) -> bool;

    /// `toplevel` is `key` from now on; `restore` asks for the state stored
    /// under it. Answer with [`SessionManagementState::send_restored`] before
    /// the first configure if there is any.
    fn add_toplevel(&mut self, toplevel: &XdgToplevel, key: ToplevelKey, restore: bool);

    /// Forget what is stored under `key`, which `toplevel` has if it is open.
    fn remove_toplevel(&mut self, toplevel: Option<&XdgToplevel>, key: &ToplevelKey);

    /// Move what is stored under `key` to `name`.
    fn rename_toplevel(&mut self, toplevel: &XdgToplevel, key: &ToplevelKey, name: String);
}

struct LiveToplevel {
    key: ToplevelKey,
    toplevel: XdgToplevel,
    /// Gone once the client destroyed it, which leaves the toplevel named.
    resource: XdgToplevelSessionV1,
}

pub struct SessionManagementState {
    #[allow(dead_code)]
    global: GlobalId,
    sessions: Vec<(String, XdgSessionV1)>,
    toplevels: Vec<LiveToplevel>,
}

impl SessionManagementState {
    pub fn new<D>(dh: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<XdgSessionManagerV1, ()> + 'static,
    {
        Self {
            global: dh.create_global::<D, XdgSessionManagerV1, _>(1, ()),
            sessions: Vec::new(),
            toplevels: Vec::new(),
        }
    }

    /// Whether a client holds `session` open now.
    pub fn in_use(&self, session: &str) -> bool {
        self.sessions
            .iter()
            .any(|(id, resource)| id == session && resource.is_alive())
    }

    /// Tell the client the toplevel named `key` gets its stored state with the
    /// next configure.
    pub fn send_restored(&self, key: &ToplevelKey) {
        if let Some(live) = self
            .toplevels
            .iter()
            .find(|t| t.key == *key && t.toplevel.is_alive() && t.resource.is_alive())
        {
            live.resource.restored();
        }
    }

    fn live(&self, key: &ToplevelKey) -> Option<&XdgToplevel> {
        self.toplevels
            .iter()
            .find(|t| t.key == *key && t.toplevel.is_alive())
            .map(|t| &t.toplevel)
    }

    fn prune(&mut self) {
        self.sessions.retain(|(_, resource)| resource.is_alive());
        self.toplevels.retain(|t| t.toplevel.is_alive());
    }
}

/// A session object's id; `None` once it is inert.
#[derive(Default)]
pub struct SessionData(Mutex<Option<String>>);

impl SessionData {
    fn id(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
}

pub struct ToplevelSessionData {
    toplevel: XdgToplevel,
}

impl<D> GlobalDispatch<XdgSessionManagerV1, (), D> for SessionManagementState
where
    D: GlobalDispatch<XdgSessionManagerV1, ()> + Dispatch<XdgSessionManagerV1, ()> + 'static,
{
    fn bind(
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<XdgSessionManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }
}

impl<D> Dispatch<XdgSessionManagerV1, (), D> for SessionManagementState
where
    D: Dispatch<XdgSessionManagerV1, ()>
        + Dispatch<XdgSessionV1, SessionData>
        + SessionManagementHandler
        + 'static,
{
    fn request(
        state: &mut D,
        client: &Client,
        manager: &XdgSessionManagerV1,
        request: xdg_session_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            xdg_session_manager_v1::Request::GetSession {
                id,
                reason,
                session_id,
            } => {
                let session = data_init.init(id, SessionData::default());
                if matches!(reason, WEnum::Unknown(_)) {
                    manager.post_error(
                        xdg_session_manager_v1::Error::InvalidReason,
                        "unknown reason",
                    );
                    return;
                }
                state.session_management_state().prune();
                if let Some(wanted) = &session_id
                    && let Some(at) = state
                        .session_management_state()
                        .sessions
                        .iter()
                        .position(|(id, _)| id == wanted)
                {
                    let holder = state.session_management_state().sessions[at].1.clone();
                    if holder.client().as_ref() == Some(client) {
                        manager.post_error(
                            xdg_session_manager_v1::Error::InUse,
                            "the session is already in use",
                        );
                        return;
                    }
                    let sessions = state.session_management_state();
                    sessions.sessions.remove(at);
                    sessions.toplevels.retain(|t| t.key.session != *wanted);
                    *holder.data::<SessionData>().unwrap().0.lock().unwrap() = None;
                    holder.replaced();
                    state.session_replaced(wanted);
                }
                let (id, restored) = state.open_session(session_id);
                *session.data::<SessionData>().unwrap().0.lock().unwrap() = Some(id.clone());
                if restored {
                    session.restored();
                } else {
                    session.created(id.clone());
                }
                state
                    .session_management_state()
                    .sessions
                    .push((id, session));
            }
            xdg_session_manager_v1::Request::Destroy => {}
        }
    }
}

impl<D> Dispatch<XdgSessionV1, SessionData, D> for SessionManagementState
where
    D: Dispatch<XdgSessionV1, SessionData>
        + Dispatch<XdgToplevelSessionV1, ToplevelSessionData>
        + SessionManagementHandler
        + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        session: &XdgSessionV1,
        request: xdg_session_v1::Request,
        data: &SessionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        let (id, toplevel, name, restore) = match request {
            xdg_session_v1::Request::AddToplevel { id, toplevel, name } => {
                (id, toplevel, name, false)
            }
            xdg_session_v1::Request::RestoreToplevel { id, toplevel, name } => {
                (id, toplevel, name, true)
            }
            xdg_session_v1::Request::RemoveToplevel { name } => {
                if let Some(id) = data.id() {
                    let key = ToplevelKey { session: id, name };
                    let toplevel = state.session_management_state().live(&key).cloned();
                    state
                        .session_management_state()
                        .toplevels
                        .retain(|t| t.key != key);
                    state.remove_toplevel(toplevel.as_ref(), &key);
                }
                return;
            }
            xdg_session_v1::Request::Remove => {
                let id = data.0.lock().unwrap().take();
                if let Some(id) = id {
                    let sessions = state.session_management_state();
                    sessions.sessions.retain(|(held, _)| *held != id);
                    sessions.toplevels.retain(|t| t.key.session != id);
                    state.remove_session(&id);
                }
                return;
            }
            // Its toplevels keep their names: a client on its way out may drop
            // the session before the windows, whose last place still counts.
            xdg_session_v1::Request::Destroy => return,
        };

        let resource = data_init.init(
            id,
            ToplevelSessionData {
                toplevel: toplevel.clone(),
            },
        );
        let Some(session_id) = data.id() else {
            return;
        };
        let key = ToplevelKey {
            session: session_id,
            name,
        };
        state.session_management_state().prune();
        if state
            .session_management_state()
            .toplevels
            .iter()
            .any(|t| t.toplevel == toplevel)
        {
            session.post_error(
                xdg_session_v1::Error::AlreadyAdded,
                "the toplevel is already in a session",
            );
            return;
        }
        // Only a name an open toplevel holds is refused. The spec also has
        // `add_toplevel` fail on one that is merely stored, but clients that
        // reuse names (Firefox before 162) would be killed for it; KWin takes
        // the name over too.
        if state.session_management_state().live(&key).is_some() {
            session.post_error(
                xdg_session_v1::Error::NameInUse,
                "the name belongs to another toplevel",
            );
            return;
        }
        if restore && state.toplevel_configured(&toplevel) {
            session.post_error(
                xdg_session_v1::Error::AlreadyMapped,
                "restore_toplevel after the first commit",
            );
            return;
        }
        state
            .session_management_state()
            .toplevels
            .push(LiveToplevel {
                key: key.clone(),
                toplevel: toplevel.clone(),
                resource,
            });
        state.add_toplevel(&toplevel, key, restore);
    }
}

impl<D> Dispatch<XdgToplevelSessionV1, ToplevelSessionData, D> for SessionManagementState
where
    D: Dispatch<XdgToplevelSessionV1, ToplevelSessionData> + SessionManagementHandler + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &XdgToplevelSessionV1,
        request: xdg_toplevel_session_v1::Request,
        data: &ToplevelSessionData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            xdg_toplevel_session_v1::Request::Rename { name } => {
                let sessions = state.session_management_state();
                let Some(at) = sessions
                    .toplevels
                    .iter()
                    .position(|t| t.resource == *resource)
                else {
                    return;
                };
                let old = sessions.toplevels[at].key.clone();
                let new = ToplevelKey {
                    session: old.session.clone(),
                    name,
                };
                if new == old {
                    return;
                }
                if sessions.live(&new).is_some() {
                    resource.post_error(
                        xdg_session_v1::Error::NameInUse as u32,
                        "the name belongs to another toplevel",
                    );
                    return;
                }
                sessions.toplevels[at].key = new.clone();
                state.rename_toplevel(&data.toplevel, &old, new.name);
            }
            xdg_toplevel_session_v1::Request::Destroy => {}
        }
    }
}

#[macro_export]
macro_rules! delegate_session_management {
    ($ty: ty) => {
        smithay::reexports::wayland_server::delegate_global_dispatch!($ty: [
            $crate::protocols::session_management::generated::xdg_session_manager_v1::XdgSessionManagerV1: ()
        ] => $crate::protocols::session_management::SessionManagementState);
        smithay::reexports::wayland_server::delegate_dispatch!($ty: [
            $crate::protocols::session_management::generated::xdg_session_manager_v1::XdgSessionManagerV1: ()
        ] => $crate::protocols::session_management::SessionManagementState);
        smithay::reexports::wayland_server::delegate_dispatch!($ty: [
            $crate::protocols::session_management::generated::xdg_session_v1::XdgSessionV1: $crate::protocols::session_management::SessionData
        ] => $crate::protocols::session_management::SessionManagementState);
        smithay::reexports::wayland_server::delegate_dispatch!($ty: [
            $crate::protocols::session_management::generated::xdg_toplevel_session_v1::XdgToplevelSessionV1: $crate::protocols::session_management::ToplevelSessionData
        ] => $crate::protocols::session_management::SessionManagementState);
    };
}
