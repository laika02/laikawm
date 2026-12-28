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
| `profiler.history` | `since` (optional) | `profile history`, `profile late`, `profile follow [SECONDS]` |
| `night_light.set` | `mode`: `on`, `off`, `auto`, `toggle`; `temperature` (optional) | `night-light MODE` |
| `screen_shader.set` | `mode`: `on`, `off`, `toggle` | `screen-shader MODE` |
| `screen_shader.try` | `path`, null to end it; optional `seconds` (20), `fps`, `plane`, `values`: a shader for a while, whatever is configured | |
| `hdr.try` | optional `seconds` (15, 0 to end it), `white` (200, cd/m² of the desktop's white), `picture` (true): a trial of HDR on the only display | |
| `hdr.get` | none: whether it is on, and what came of the last trial | |
| `profiler.show` | `mode`: `on`, `off`, `toggle` | `profiler MODE` |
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

`profiler.history` has every frame by itself and what happened in between, about
the last five minutes of steady drawing (20,000 entries). It returns
up to 200 `entries` after the id `since` (0 without it), `next`, to be the
following `since`, `more` if there are others already, and `lost`, how many were
no longer kept. `laikactl profile history` prints them all, one JSON object per
line; `laikactl profile follow [SECONDS]` prints those from now on.

```sh
laikactl profile follow 20 > run.jsonl
jq -c 'select(.late)' run.jsonl
laikactl profile late
```

`laikactl profile late` sums up what is kept: for each output how many frames were
late, their causes, which programs had changed something in them (and in how many
frames altogether), the source of power, and medians of the late frames against
those of the others. While there are late frames, the log also gets a line about
them each minute.

Each has `id`, `event` and `at_ms`, when it began, on the system's monotonic
clock (as Python's `time.monotonic()`). Times are in milliseconds.

| `event` | Also has |
|---|---|
| `frame` | `output`; `cpu_ms`, of it `prepare_ms` before drawing; `gpu_ms`, of it `blur_gpu_ms`; `gpu_began_ms` and `gpu_done_ms`, when the GPU did so, from the beginning of the frame; `gpu_mhz`, its clock just after it got the frame; `since_vblank_ms`, how long after a refresh the frame was begun, and `deadline_ms`, how long it had until the next; `waited_ms`, from the first request for it to its beginning; `fence_ms`, how much of `cpu_ms` was spent waiting for the GPU because the display could not; `shown_ms`, from its beginning until it was on the screen, by the display's own clock if it has one; `late`, more than 1.5 refreshes after its beginning, and its `cause`, see below; `told_ms`, from then until laikawm heard of it, which is long when something held it up; `vblank`, the display's count of refreshes, so that gaps show; `refresh_ms`; `direct_scanout`; `hardware_cursor`; `ahead`, whether it was begun while another was on its way to the screen (`draw-ahead`): then `deadline_ms` is until the refresh after that one, and `late` counts from there; `animating`; `updates`, how often each program (`app_id`, or the namespace of a bar and the like) has changed something visible since the frame before |
| `unchanged`, `failed` | `output`, `took_ms`: something asked for a frame, but nothing was shown |
| `commands` | `commands` as in `layout.batch`, `took_ms` without the drawing |
| `window-opened`, `window-closed` | `window_id`, `app_id`, `took_ms` |
| `config-loaded` | `took_ms`: how long everything else waited, so without reading the file if that happened in the background, as it does when the file has changed |
| `power` | at the start and when any of it changes, checked every two seconds while something is drawn: `battery`, whether it is running down; `profile` of the firmware; `gpu_fastest_mhz`; `gpu_limit_mhz`, what it is allowed; `gpu_throttled`, the reasons for less, such as `pl1` (power) or `thermal` |
| `wallpaper-uploaded`, `screen-captured` | `took_ms`; only if longer than half a millisecond |

The `cause` of a late frame is a judgement from these numbers:

| `cause` | The frame missed its refresh because |
|---|---|
| `cpu` | laikawm itself took too long |
| `gpu-queue` | the GPU began late: it was busy, mostly with drawing for a program |
| `gpu-clock` | the GPU took too long, but would have made it at its highest clock |
| `gpu` | the GPU took too long, and not only for its clock |
| `display` | nothing: it was ready in time, and shown later all the same |
| `unknown` | some of the numbers are missing, as after a pause |

Time that the GPU spends on programs in the middle of our frame counts as ours.
With a variable refresh rate, deadlines and causes mean little.

What is unknown is null: `gpu_ms` without `GL_EXT_disjoint_timer_query`, clock and
limits of the GPU with other drivers than Intel's `i915`, and in a
nested session `cause`, `since_vblank_ms`, `deadline_ms`, `fence_ms`, `shown_ms`, `late`, `told_ms`, `vblank` and the planes. An entry appears once its
frame is complete, or after a second. Ids start again when the profiler does.
With several outputs, `updates` go to whichever is drawn first.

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
| `screen_shader_changed` | `screen_shader`: `on`, and `error` if it is not as wanted |
| `materials_changed` | `materials`: those in use by name, each `null` or why it does not work |
| `config_changed` | `config`: `path` and `error` |
| `swipe` | `phase`, `fingers`, `direction`, `progress`, `meant` and `speed` at the end |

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
  it does right after. `speed` is how fast `progress` rose at that moment, per
  second, for an animation to go on from; negative on the way back.
- `cancel` when it came to nothing, such as when the session locks. `meant` is
  false.

`speed_limit` is the one in the configuration, or null. laikawm does not apply it
to `progress`; whoever shows that may.

Every `begin` is followed by one `end` or `cancel`. If `direction` is still null
then, the swipe went a way that is not followed, and `meant` says nothing about
what that way is bound to.

Not implemented: event filters.
