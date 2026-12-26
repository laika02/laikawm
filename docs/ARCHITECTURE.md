# Architecture

```text
 keys, pointer        IPC request
      |                    |
 input.rs             ipc.rs            both build a wm_core::Command
      \____________________/
                |
        State::apply (state.rs)
                |
        Model::apply (wm-core)          validates, then commits or errors
                |
        State::sync                     configures, focus, visibility, redraw
```

| Crate | Role |
|---|---|
| `wm-core` | Pure model: split tree, geometry, workspaces, commands |
| `wm-config` | KDL parsing and validation, key names, window rules |
| `wm-ipc` | JSON-RPC parsing and errors, shared constants |
| `laikawm` | The process: protocols, rendering, input, IPC server |
| `laikactl` | CLI client |

## State ownership

`Model` is authoritative for which windows exist, where they are and which is
focused. `State::windows` maps each `WindowId` to its live surface. Window ids
are never reused within a run. `revision` rises with every committed change,
and a failed command changes nothing.

The tree owns its nodes by value, so cycles and dangling nodes cannot be
expressed. The property test in `crates/wm-core/tests/scenarios.rs` checks the
rest: each window in exactly one place, no overlaps, tiles inside the output,
focus on a visible window, drop previews equal to drop results.

## Toplevel lifecycle

`State::toplevel_committed` implements it:

1. `new_toplevel`: kept in `unmapped`; the model does not know it.
2. First commit, no buffer: the tile is predicted on a clone of the model and
   sent as the initial configure. A client that never draws reserves nothing.
3. First buffer: added to the model.
4. Null buffer: back to step 1. Destroyed: removed.

A client may lag behind its tile or refuse the size. Drawing is clipped to
the tile; `client_size` in IPC shows what the client has really drawn.

## Outputs and workspaces

Workspaces are global. Each is on one output, and each output shows one of
its own. `Model::settle` restores this after every change. Coordinates are
global and logical throughout; only `render.rs` converts to an output's own.

When an output is unplugged, its workspaces move to another and remember its
name (`home`), and `lost` remembers which one was visible. When an output of
that name appears, they return, unless the user has moved them in between.
The active workspace stays active in both directions. If no output is left,
the last one stays in the model as a stand-in, so nothing has to be laid out
again.

`outputs.rs` keeps model and protocol outputs in step and knows no backend.
`State::output_elements` lists what one output shows. The nested backend puts
all outputs in one window; `nested.rs` holds everything specific to it.

## Tabs

A group of tabs is a leaf of the split tree, so swapping, moving and dragging
keep it whole. Sending away, floating or hiding affects only the active tab.
The active tab is always the group's most recently focused window. Inactive
tabs have no placement and count as hidden.

## Floating, zoom and stacking

`Model::placements` lists visible windows bottom to top; drawing and
hit-testing both follow that order. Maximized and fullscreen are a *zoom* over
the workspace, so the window's tile or floating place is never lost.

A floating client has the last word on its size. When it has acknowledged our
latest configure and drawn something else, `adopt_client_size` takes that
size into the model.

## Layers

`layers.rs` handles wlr-layer-shell on top of Smithay's `LayerMap`. Bars
reduce the model's *usable* area; fullscreen uses the whole output and hides
all layers but the overlay. `keyboard_target` decides who gets the keyboard:
an exclusive layer, then a layer the user clicked, then the focused window.

## Scratchpad and sticky windows

A window hidden in the scratchpad belongs to no workspace. One shown from it
is an ordinary floating window that the model remembers as such; tiling it
ends that. Sticky windows move along when the active workspace changes.

## Drags

`drag.rs` owns Mod+drag and client-requested move/resize. Clients get no
pointer events meanwhile. Moving a tile only computes a `DropTarget`;
`Model::preview` runs the drop on a copy of the model, so the highlight cannot
differ from the result. The layout changes once, on release.

## Configuration

`wm_config::Config` is complete and valid or does not exist.
`State::reload_config` swaps it in as a whole. An inotify watch on the
directories of all files read triggers it, 100 ms after the first change.

## Events

`State::publish_events` runs after each event-loop iteration and sends
subscribers the difference to the last snapshot. Code that changes something
visible in `state.get` without going through `sync` must set `events_dirty`.

## Frames

A frame is drawn only after `queue_redraw`. If damage tracking finds nothing
to present, frame callbacks are answered by a one-refresh timer, since no
buffer swap paces the client. Hidden windows get no callbacks.

## Event loop

One calloop loop on one thread. Do not call `State::apply` from inside a
keyboard or pointer callback: focus changes take the same lock. `on_key`
shows the pattern: return an action, run it afterwards.

An IPC client whose replies no longer fit its socket buffer is dropped.
