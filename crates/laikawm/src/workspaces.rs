//! ext-workspace: tells bars about workspaces, and lets them switch.

use std::collections::HashMap;

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::ext::workspace::v1::server::{
            ext_workspace_group_handle_v1::{self as group, ExtWorkspaceGroupHandleV1 as Group},
            ext_workspace_handle_v1::{self as handle, ExtWorkspaceHandleV1 as Handle},
            ext_workspace_manager_v1::{self as manager, ExtWorkspaceManagerV1 as Manager},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_output::WlOutput,
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};
use wm_core::{Command, OutputId, WorkspaceId};

use crate::state::{ClientState, State};

#[derive(Clone, Copy, PartialEq)]
struct Info {
    output: OutputId,
    active: bool,
    urgent: bool,
}

/// One client's copy of the workspace list.
pub struct Watcher {
    manager: Manager,
    groups: HashMap<OutputId, Group>,
    handles: HashMap<WorkspaceId, (Handle, Info)>,
    /// Requested since the last commit.
    wish: Option<WorkspaceId>,
}

/// Marks the global and its managers and groups.
pub struct Marker;

pub fn announce(display: &DisplayHandle) {
    display.create_global::<State, Manager, _>(1, Marker);
}

impl GlobalDispatch2<Manager, State> for Marker {
    fn bind(
        &self,
        state: &mut State,
        _: &DisplayHandle,
        _: &Client,
        resource: New<Manager>,
        init: &mut DataInit<'_, State>,
    ) {
        let manager = init.init(resource, Marker);
        let watcher =
            Watcher { manager, groups: HashMap::new(), handles: HashMap::new(), wish: None };
        state.workspace_watchers.push(watcher);
        state.update_workspace_watchers();
    }

    fn can_view(&self, client: &Client) -> bool {
        ClientState::is_trusted(client)
    }
}

impl Dispatch2<Manager, State> for Marker {
    fn request(
        &self,
        state: &mut State,
        _: &Client,
        resource: &Manager,
        request: manager::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
    ) {
        let watchers = &mut state.workspace_watchers;
        match request {
            manager::Request::Commit => {
                let own = watchers.iter_mut().find(|w| w.manager == *resource);
                if let Some(workspace) = own.and_then(|w| w.wish.take())
                    && !state.lock.is_active()
                    && let Err(e) = state.apply(&Command::SelectWorkspace { workspace })
                {
                    tracing::warn!("workspace request: {e}");
                }
            }
            manager::Request::Stop => {
                watchers.retain(|w| w.manager != *resource);
                resource.finished();
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _: ClientId, resource: &Manager) {
        state.workspace_watchers.retain(|w| w.manager != *resource);
    }
}

impl Dispatch2<Group, State> for Marker {
    fn request(
        &self,
        _: &mut State,
        _: &Client,
        _: &Group,
        _: group::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
    ) {
        // Creating workspaces is not offered: selecting one creates it.
    }
}

impl Dispatch2<Handle, State> for WorkspaceId {
    fn request(
        &self,
        state: &mut State,
        _: &Client,
        resource: &Handle,
        request: handle::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
    ) {
        if let handle::Request::Activate = request {
            let mut watchers = state.workspace_watchers.iter_mut();
            let own = watchers.find(|w| w.handles.values().any(|(h, _)| h == resource));
            if let Some(watcher) = own {
                watcher.wish = Some(*self);
            }
        }
    }
}

impl Watcher {
    /// Brings the client up to date. Fails if it is gone.
    fn update(
        &mut self,
        display: &DisplayHandle,
        outputs: &[(OutputId, Output)],
        now: &[(WorkspaceId, Info)],
    ) -> Option<()> {
        let client = self.manager.client()?;
        let mut changed = false;

        let gone = |id: &WorkspaceId| !now.iter().any(|(n, _)| n == id);
        let removed: Vec<_> = self.handles.keys().copied().filter(gone).collect();
        for id in removed {
            if let Some((handle, info)) = self.handles.remove(&id) {
                if let Some(group) = self.groups.get(&info.output) {
                    group.workspace_leave(&handle);
                }
                handle.removed();
                changed = true;
            }
        }
        for (id, output) in outputs {
            if self.groups.contains_key(id) {
                continue;
            }
            let new = client.create_resource::<Group, _, State>(display, 1, Marker).ok()?;
            self.manager.workspace_group(&new);
            new.capabilities(group::GroupCapabilities::empty());
            for wl_output in output.client_outputs(&client) {
                new.output_enter(&wl_output);
            }
            self.groups.insert(*id, new);
            changed = true;
        }
        for (id, info) in now {
            let known = self.handles.get(id).map(|(_, info)| *info);
            if known == Some(*info) {
                continue;
            }
            changed = true;
            if known.is_none() {
                let new = client.create_resource::<Handle, _, State>(display, 1, *id).ok()?;
                self.manager.workspace(&new);
                new.id(id.0.to_string());
                new.name(id.0.to_string());
                new.coordinates(id.0.to_ne_bytes().to_vec());
                new.capabilities(handle::WorkspaceCapabilities::Activate);
                self.handles.insert(*id, (new, *info));
            }
            let Some((handle, stored)) = self.handles.get_mut(id) else { continue };
            *stored = *info;
            let mut state = handle::State::empty();
            state.set(handle::State::Active, info.active);
            state.set(handle::State::Urgent, info.urgent);
            handle.state(state);
            if known.map(|k| k.output) != Some(info.output) {
                if let Some(old) = known.and_then(|k| self.groups.get(&k.output)) {
                    old.workspace_leave(handle);
                }
                if let Some(new) = self.groups.get(&info.output) {
                    new.workspace_enter(handle);
                }
            }
        }
        self.groups.retain(|id, group| {
            let stays = outputs.iter().any(|(o, _)| o == id);
            if !stays {
                group.removed();
                changed = true;
            }
            stays
        });
        if changed {
            self.manager.done();
        }
        Some(())
    }
}

impl State {
    /// Sends every bar what changed since the last call.
    pub fn update_workspace_watchers(&mut self) {
        if self.workspace_watchers.is_empty() {
            return;
        }
        let outputs: Vec<_> = self.screens.iter().map(|s| (s.id, s.output.clone())).collect();
        let visible: Vec<_> = self.model.outputs().map(|o| o.workspace).collect();
        let urgent = |id| self.urgent.iter().any(|w| self.model.workspace_of(*w) == Some(id));
        let now: Vec<_> = self
            .model
            .workspaces()
            .map(|(id, output, ..)| {
                (id, Info { output, active: visible.contains(&id), urgent: urgent(id) })
            })
            .collect();
        let display = &self.display_handle;
        self.workspace_watchers.retain_mut(|w| w.update(display, &outputs, &now).is_some());
    }

    /// A client learned of an output: name it in the group it already has.
    pub fn workspace_output_bound(&mut self, output: &Output, bound: &WlOutput) {
        let id = self.screens.iter().find(|s| s.output == *output).map(|s| s.id);
        for watcher in &self.workspace_watchers {
            if watcher.manager.id().same_client_as(&bound.id())
                && let Some(group) = id.and_then(|id| watcher.groups.get(&id))
            {
                group.output_enter(bound);
                watcher.manager.done();
            }
        }
    }
}
