# IPC

JSON-RPC 2.0 over a Unix stream socket, one JSON object per line. Protocol
version 1, unstable until M3.

The socket is `$XDG_RUNTIME_DIR/laikawm/<wayland socket>/ipc.sock` in a
directory with mode 0700; `LAIKAWM_SOCKET` holds the path for child processes.
Any process of the same user can connect: this is not a sandbox boundary.

```json
{"jsonrpc":"2.0","id":1,"method":"layout.resize","params":{"direction":"right","amount":20}}
{"id":1,"jsonrpc":"2.0","result":{"outcome":"changed","revision":12}}
```

A connection may carry any number of requests. Requests without an `id` get
no reply. Batches are refused. A request over 64 KiB closes the connection.

| Method | Params | `laikactl` |
|---|---|---|
| `system.version` | | `version` |
| `system.quit` | | `quit` |
| `config.reload` | | `reload` |
| `events.subscribe` | | `subscribe` |
| `state.get` | | `get [windows\|workspaces\|outputs]` |
| `window.focus` | `window_id` | `focus-window ID` |
| `window.focus_direction` | `direction` | `focus DIR` |
| `window.swap` | `direction` | `swap DIR` |
| `window.move` | `direction` | `move DIR` |
| `window.move_to_workspace` | `workspace` | `move-to-workspace N` |
| `window.place` | `window_id`, `target` | `place ID ...` |
| `window.focus_other_layer` | | `focus-layer` |
| `window.toggle_floating` | | `float` |
| `window.toggle_sticky` | | `sticky` |
| `window.move_to_scratchpad` | | `scratchpad hide` |
| `scratchpad.toggle` | | `scratchpad` |
| `window.move_floating` | `window_id`, `x`, `y` | |
| `window.toggle_maximized` | | `maximize` |
| `window.toggle_fullscreen` | | `fullscreen` |
| `layout.move_edge` | `window_id`, `edge`, `delta` | |
| `window.close` | `window_id` (optional) | `close [ID]` |
| `layout.resize` | `direction`, `amount` | `resize DIR PX` |
| `tabs.join` | `direction` | `tabs join DIR` |
| `tabs.detach`, `tabs.ungroup` | | `tabs detach`, `tabs ungroup` |
| `tabs.next`, `tabs.previous` | | `tabs next`, `tabs previous` |
| `layout.split_next` | `axis`: `horizontal`, `vertical` or null | `split AXIS` |
| `workspace.select` | `workspace` | `workspace N` |
| `workspace.back_and_forth` | | `back-and-forth` |
| `workspace.next`, `workspace.previous` | | `workspace next`, `workspace previous` |
| `window.set_floating` | `floating` | `float on`, `float off` |
| `layout.toggle_split_next` | | `split toggle` |
| `layout.batch` | `commands`, `expected_revision` (optional) | `batch 'COMMAND' ...` |
| `profiler.get` | | `profile` |
| `night_light.set` | `mode`: `on`, `off`, `auto`, `toggle`; `temperature` (optional) | `night-light MODE` |
| `outputs.power` | `on` | `outputs on`, `outputs off` |
| `workspace.move_to_output` | `direction` | `workspace-to-output DIR` |
| `workspace.swap_with_output` | `direction` | `swap-outputs DIR` |
| `window.move_to_output` | `direction` | `move-to-output DIR` |
| `output.focus` | `output_id` | |
| `output.focus_direction` | `direction` | `focus-output DIR` |
| `nested.set_outputs` | `numbers`, e.g. `[1,2]` | `nested-outputs [N...]` |
| `nested.swipe` | `fingers`, `dx`, `dy`, `end`, `cancel` | |

`direction` is `left`, `right`, `up` or `down`. Commands without a
`window_id` act on the focused window. `target` is one of
`{"kind":"edge","window_id":2,"side":"up"}`,
`{"kind":"swap","window_id":2}` and `{"kind":"workspace","side":"left"}`, the last with an optional
`workspace` number of a visible workspace. Geometry is in global logical pixels.

A window's `tabs` lists the windows sharing its tile, or is null. To show a
particular tab, focus it.

Output ids are not reused: a screen that is plugged in again has a new id but
the same `name`. `nested.set_outputs` and `nested.swipe` exist for
testing in the nested backend.

`outcome` is `changed`; `unchanged` when valid but without effect, such as
focusing past the last tile; or `requested` for close, which the client may
refuse.

## Profiler

With `profiler on` or `profiler counters`, `profiler.get` reports frame timings
and counters by output, plus shared-memory and DMA-BUF capture counts. Timing
summaries may be null until samples are available. Counters accumulate while
profiling is enabled. Native plane counters describe submitted frames. Nested
sessions cannot measure KMS presentation or plane assignment.

On native outputs, `late_frames` keeps the last 32 late frames. It reports
draw-to-submit time, any blocking fence wait inside that interval, time from
submission to the DRM flip, and time from the flip to event-loop dispatch.
Intervals using the flip timestamp are null when DRM provides no monotonic
timestamp. Submission-to-flip is also null if the flip occurred before
the submission call returned. The background timing measures from the most
recent background root commit handled for that output since the previous draw
attempt. It does not identify the client buffer that was ultimately visible.
GPU time may appear after a subsequent frame makes the query available.

## Several changes at once

`layout.batch` takes up to 256 commands of the kinds `window.*`, `layout.*`,
`tabs.*`, `scratchpad.*`, `workspace.*` and `output.*`, except `window.close`.
They take effect as one change with one new revision, or not at all; the error
names the first command that failed, counting from 1.

```json
{"jsonrpc":"2.0","id":1,"method":"layout.batch","params":{"expected_revision":12,
 "commands":[{"method":"window.focus","params":{"window_id":3}},{"method":"window.toggle_floating"}]}}
```

(On one line in reality.) With `expected_revision`, the batch is refused if
the layout has changed since that `state.get`. In a shell:
`laikactl batch 'focus-window 3' 'resize right 100' 'swap left'`.

While the session is locked, only `system.version` and `outputs.power` are
answered, and events wait until it is unlocked.

| Error code | Meaning |
|---|---|
| -32700, -32600 | Not JSON; not a valid request |
| -32601, -32602 | Unknown method; bad params |
| -32000 | Understood but impossible, e.g. no such window |

## Events

`events.subscribe` answers with `{"seq":N,"state":...}`, the same state as
`state.get`. After that the connection also carries notifications:

```json
{"jsonrpc":"2.0","method":"event","params":{"event":"mode_changed","mode":"resize","revision":12,"seq":4}}
```

| `event` | Payload |
|---|---|
| `window_opened`, `window_changed` | `window`, complete |
| `window_closed` | `window_id` |
| `workspaces_changed`, `outputs_changed` | `workspaces`, `outputs`, complete |
| `mode_changed` | `mode`, null for the normal one |
| `night_light_changed` | `night_light`: `on`, `mode`, `temperature` |
| `config_changed` | `config`: `path` and `error` |
| `swipe` | `phase`, `fingers`, `direction`, `progress`, and `meant` at the end |

`seq` rises by one per event; the first follows the `seq` of the reply. Events
describe settled states, so several quick changes may arrive as one. A change
of only `client_size` sends nothing. A subscriber that stops reading is
disconnected once its socket buffer is full; subscribe again to resume from a
new snapshot.

`swipe` is sent only for swipes with as many fingers as a binding with
`follow=#true`. Its `phase` is

- `begin` as soon as the touchpad reports a swipe. Which way it goes is not
  known yet: `direction` is null.
- `update` when `progress`, from 0 to 1, has changed; at most once per frame.
  Going back lowers it. `direction` is `up` or `down`, and may change where
  `progress` is 0.
- `end` when the fingers let go. `meant` tells whether the action runs, which
  it does right after.
- `cancel` when it came to nothing, such as when the session locks. `meant` is
  false.

Every `begin` is followed by one `end` or `cancel`. If `direction` is still null
then, the swipe went a way that is not followed, and `meant` says nothing about
what that way is bound to.

Not implemented: event filters.
