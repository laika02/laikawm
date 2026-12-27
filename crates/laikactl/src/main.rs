//! Command-line client. Results go to stdout as JSON, errors to stderr.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const USAGE: &str = "\
Usage: laikactl [--socket PATH] COMMAND

  version                      compositor and protocol version
  get [state|windows|workspaces|outputs]
  focus left|right|up|down     focus the neighbouring tile
  focus-window ID
  swap DIRECTION               exchange places with the neighbour
  move DIRECTION               reinsert beyond the neighbour
  move-to-workspace N
  resize DIRECTION PIXELS      move the divider in that direction
  split horizontal|vertical|toggle|none   how new windows split this tile
  workspace N|next|previous
  float [on|off]               toggle between floating and tiled, or set it
  sticky                       toggle: float on every workspace
  scratchpad [hide]            show or cycle; 'hide' sends the focused window
  focus-layer                  switch between floating and tiled windows
  maximize | fullscreen        toggle
  place ID edge OTHER SIDE     tile ID against one side of tile OTHER
  place ID swap OTHER          exchange places with OTHER
  place ID workspace SIDE      tile ID along a whole side of the workspace
  close [ID]                   ask a window to close
  subscribe                    print state, then events, one per line
  reload                       reload the configuration
  config validate [FILE]       check a file without a running laikawm
  config default               print the built-in configuration
  back-and-forth               go to the previously active workspace
  tabs join DIR                share a tile with the neighbour
  tabs detach|ungroup          leave the group; dissolve it
  tabs next|previous           switch tabs
  focus-output DIR             left, right, up or down
  move-to-output DIR           send the focused window there
  workspace-to-output DIR      send the active workspace there
  swap-outputs DIR             exchange the two visible workspaces
  nested-outputs [N...]        connect exactly these simulated outputs
  outputs on|off               switch all displays on or off
  night-light on|off|auto|toggle   'auto' follows the configured schedule
  screen-shader on|off|toggle
  profiler on|off|toggle           shows or hides its panel
  profile                      frame times, if the configuration says 'profiler on'
  profile history              every frame kept and what happened in between,
                               one per line, oldest first
  profile late                 how many of those frames were late, and why
  profile follow [SECONDS]     the same from now on
  batch 'COMMAND' 'COMMAND'... change windows and layout in one step: either
                               all succeed, or nothing happens
  quit                         stop the compositor
  raw METHOD [PARAMS_JSON]

The socket defaults to $LAIKAWM_SOCKET.
Exit status: 0 success, 1 request failed, 2 bad usage.";

fn number(text: &str) -> Result<i64> {
    text.parse().with_context(|| format!("'{text}' is not a number"))
}

/// Translates arguments to a method, params and an optional result field.
fn request(args: &[&str]) -> Result<(String, Value, Option<String>)> {
    let (method, params) = match args {
        ["version"] => ("system.version", json!({})),
        ["get"] | ["get", "state"] => ("state.get", json!({})),
        ["get", field @ ("windows" | "workspaces" | "outputs")] => {
            return Ok(("state.get".into(), json!({}), Some(field.to_string())));
        }
        ["focus", d] => ("window.focus_direction", json!({ "direction": d })),
        ["focus-window", id] => ("window.focus", json!({ "window_id": number(id)? })),
        ["swap", d] => ("window.swap", json!({ "direction": d })),
        ["move", d] => ("window.move", json!({ "direction": d })),
        ["move-to-workspace", n] => {
            ("window.move_to_workspace", json!({ "workspace": number(n)? }))
        }
        ["resize", d, px] => ("layout.resize", json!({ "direction": d, "amount": number(px)? })),
        ["split", "none"] => ("layout.split_next", json!({ "axis": null })),
        ["split", "toggle"] => ("layout.toggle_split_next", json!({})),
        ["split", axis] => ("layout.split_next", json!({ "axis": axis })),
        ["back-and-forth"] => ("workspace.back_and_forth", json!({})),
        ["focus-output", d] => ("output.focus_direction", json!({ "direction": d })),
        ["move-to-output", d] => ("window.move_to_output", json!({ "direction": d })),
        ["workspace-to-output", d] => ("workspace.move_to_output", json!({ "direction": d })),
        ["swap-outputs", d] => ("workspace.swap_with_output", json!({ "direction": d })),
        ["nested-outputs", numbers @ ..] => {
            let numbers = numbers.iter().map(|n| number(n)).collect::<Result<Vec<_>>>()?;
            ("nested.set_outputs", json!({ "numbers": numbers }))
        }
        ["workspace", "next"] => ("workspace.next", json!({})),
        ["workspace", "previous"] => ("workspace.previous", json!({})),
        ["workspace", n] => ("workspace.select", json!({ "workspace": number(n)? })),
        ["float"] => ("window.toggle_floating", json!({})),
        ["float", "on"] => ("window.set_floating", json!({ "floating": true })),
        ["float", "off"] => ("window.set_floating", json!({ "floating": false })),
        ["sticky"] => ("window.toggle_sticky", json!({})),
        ["scratchpad"] => ("scratchpad.toggle", json!({})),
        ["scratchpad", "hide"] => ("window.move_to_scratchpad", json!({})),
        ["focus-layer"] => ("window.focus_other_layer", json!({})),
        ["tabs", "join", d] => ("tabs.join", json!({ "direction": d })),
        ["tabs", "detach"] => ("tabs.detach", json!({})),
        ["tabs", "ungroup"] => ("tabs.ungroup", json!({})),
        ["tabs", "next"] => ("tabs.next", json!({})),
        ["tabs", "previous"] => ("tabs.previous", json!({})),
        ["maximize"] => ("window.toggle_maximized", json!({})),
        ["fullscreen"] => ("window.toggle_fullscreen", json!({})),
        ["place", id, target @ ..] => {
            let target = match target {
                ["edge", other, side] => {
                    json!({ "kind": "edge", "window_id": number(other)?, "side": side })
                }
                ["swap", other] => json!({ "kind": "swap", "window_id": number(other)? }),
                ["workspace", side] => json!({ "kind": "workspace", "side": side }),
                _ => bail!("place: expected edge OTHER SIDE, swap OTHER or workspace SIDE"),
            };
            ("window.place", json!({ "window_id": number(id)?, "target": target }))
        }
        ["close"] => ("window.close", json!({})),
        ["close", id] => ("window.close", json!({ "window_id": number(id)? })),
        ["reload"] => ("config.reload", json!({})),
        ["profile"] => ("profiler.get", json!({})),
        ["night-light", mode] => ("night_light.set", json!({ "mode": mode })),
        ["profiler", mode] => ("profiler.show", json!({ "mode": mode })),
        ["screen-shader", mode] => ("screen_shader.set", json!({ "mode": mode })),
        ["batch", commands @ ..] if !commands.is_empty() => {
            let commands = commands.iter().map(|text| {
                let words: Vec<_> = text.split_whitespace().collect();
                let (method, params, _) =
                    request(&words).with_context(|| format!("in '{text}'"))?;
                Ok(json!({ "method": method, "params": params }))
            });
            ("layout.batch", json!({ "commands": commands.collect::<Result<Vec<_>>>()? }))
        }
        ["outputs", "on"] => ("outputs.power", json!({ "on": true })),
        ["outputs", "off"] => ("outputs.power", json!({ "on": false })),
        ["quit"] => ("system.quit", json!({})),
        ["raw", method] => (*method, json!({})),
        ["raw", method, params] => {
            (*method, serde_json::from_str(params).context("PARAMS_JSON is not valid JSON")?)
        }
        ["subscribe"] => ("events.subscribe", json!({})),
        _ => bail!("unrecognised command"),
    };
    Ok((method.to_string(), params, None))
}

fn call(socket: &str, method: &str, params: Value) -> Result<Value> {
    let mut stream =
        UnixStream::connect(socket).with_context(|| format!("cannot connect to {socket}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    writeln!(stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).context("no reply from laikawm")?;
    let mut reply: Value = serde_json::from_str(&line).context("malformed reply from laikawm")?;
    if let Some(error) = reply.get("error") {
        bail!("{}", error["message"].as_str().unwrap_or("unknown error"));
    }
    Ok(reply["result"].take())
}

/// Prints the subscription reply and every event until the stream ends.
fn subscribe(socket: &str) -> Result<()> {
    let mut stream =
        UnixStream::connect(socket).with_context(|| format!("cannot connect to {socket}"))?;
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "events.subscribe" });
    writeln!(stream, "{request}")?;
    for line in BufReader::new(stream).lines() {
        let message: Value = serde_json::from_str(&line?).context("malformed message")?;
        let body = message.get("result").or(message.get("params"));
        let body = body.with_context(|| format!("unexpected message: {message}"))?;
        if writeln!(std::io::stdout(), "{body}").is_err() {
            return Ok(());
        }
    }
    bail!("laikawm closed the connection")
}

/// Prints entries of the profiler's history as they come: those there are
/// after `since`, and with `follow` the later ones too.
/// Goes on for as long as `each` wants more.
fn history(
    socket: &str,
    mut since: u64,
    follow: Option<Duration>,
    mut each: impl FnMut(&Value) -> bool,
) -> Result<()> {
    let start = Instant::now();
    loop {
        let is_last = follow.is_none_or(|time| start.elapsed() >= time);
        let page = call(socket, "profiler.history", json!({ "since": since }))?;
        if let Some(lost @ 1..) = page["lost"].as_u64() {
            eprintln!("laikactl: {lost} earlier entries are no longer kept");
        }
        for entry in page["entries"].as_array().into_iter().flatten() {
            if !each(entry) {
                return Ok(());
            }
        }
        since = page["next"].as_u64().context("malformed reply from laikawm")?;
        if page["more"] == true {
            continue;
        }
        if is_last {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn print_line(entry: &Value) -> bool {
    writeln!(std::io::stdout(), "{entry}").is_ok()
}

/// The median of what the frames say about each of these.
fn medians(frames: &[&Value]) -> Value {
    let keys = [
        "cpu_ms",
        "gpu_ms",
        "gpu_mhz",
        "since_vblank_ms",
        "deadline_ms",
        "gpu_began_ms",
        "gpu_done_ms",
        "waited_ms",
        "shown_ms",
    ];
    let median = |key: &str| {
        let mut all: Vec<f64> = frames.iter().filter_map(|f| f[key].as_f64()).collect();
        all.sort_by(f64::total_cmp);
        all.get(all.len() / 2).copied()
    };
    keys.iter()
        .map(|key| (key.to_string(), json!(median(key))))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Late frames against the others, for each output.
fn sum_up(entries: &[Value]) -> Value {
    let mut outputs = std::collections::BTreeMap::<&str, Vec<(&Value, &str)>>::new();
    let (mut power, mut source) = (&Value::Null, "unknown");
    for entry in entries {
        if entry["event"] == "power" {
            power = entry;
            source = match entry["battery"].as_bool() {
                Some(true) => "battery",
                Some(false) => "mains",
                None => "unknown",
            };
        } else if entry["event"] == "frame" && !entry["late"].is_null() {
            outputs
                .entry(entry["output"].as_str().unwrap_or(""))
                .or_default()
                .push((entry, source));
        }
    }
    let sums = outputs.into_iter().map(|(name, frames)| {
        let is_late = |f: &Value| f["late"] == true;
        let (mut causes, mut updates, mut by_power) = (json!({}), json!({}), json!({}));
        let count = |all: &mut Value, name: &str, late: bool| {
            let one = &mut all[name];
            one["frames"] = json!(one["frames"].as_u64().unwrap_or(0) + 1);
            one["late"] = json!(one["late"].as_u64().unwrap_or(0) + u64::from(late));
        };
        for (frame, source) in &frames {
            count(&mut by_power, source, is_late(frame));
            for program in frame["updates"].as_object().into_iter().flat_map(|u| u.keys()) {
                count(&mut updates, program, is_late(frame));
            }
            if let Some(cause) = frame["cause"].as_str() {
                causes[cause] = json!(causes[cause].as_u64().unwrap_or(0) + 1);
            }
        }
        let (late, on_time): (Vec<&Value>, Vec<&Value>) =
            frames.iter().map(|(f, _)| *f).partition(|f| is_late(f));
        let sum = json!({
            "frames": frames.len(),
            "late": late.len(),
            "causes": causes,
            "updates": updates,
            "power": by_power,
            "median_late": medians(&late),
            "median_on_time": medians(&on_time),
        });
        (name.to_string(), sum)
    });
    let sums: serde_json::Map<_, _> = sums.collect();
    let at = |entry: Option<&Value>| entry.and_then(|e| e["at_ms"].as_f64()).unwrap_or(0.0);
    let seconds = ((at(entries.last()) - at(entries.first())) / 1e3).round();
    json!({ "seconds": seconds, "power_now": power, "outputs": sums })
}

/// `profile history`, `profile late` and `profile follow`.
fn profile(socket: &str, args: &[&str]) -> Option<Result<()>> {
    let time = match args {
        ["profile", "history"] => return Some(history(socket, 0, None, print_line)),
        ["profile", "late"] => {
            let mut all = Vec::new();
            let result = history(socket, 0, None, |entry| {
                all.push(entry.clone());
                true
            });
            return Some(result.and_then(|()| {
                println!("{}", serde_json::to_string_pretty(&sum_up(&all))?);
                Ok(())
            }));
        }
        ["profile", "follow"] => Duration::MAX,
        ["profile", "follow", seconds] => match seconds.parse().map(Duration::from_secs) {
            Ok(time) => time,
            Err(_) => return None,
        },
        _ => return None,
    };
    // Beyond the newest entry, the answer is which one that is.
    let newest = call(socket, "profiler.history", json!({ "since": u64::MAX }));
    Some(newest.and_then(|page| {
        let newest = page["next"].as_u64().context("malformed reply from laikawm")?;
        history(socket, newest, Some(time), print_line)
    }))
}

/// Commands that need no compositor.
fn local(args: &[&str]) -> Option<Result<()>> {
    let path = match args {
        ["config", "default"] => {
            print!("{}", wm_config::DEFAULT);
            return Some(Ok(()));
        }
        ["config", "validate"] => wm_config::default_path(),
        ["config", "validate", path] => Some(path.into()),
        _ => return None,
    };
    let check = |path: std::path::PathBuf| -> Result<()> {
        wm_config::Config::load(&path)?;
        println!("{}: valid", path.display());
        Ok(())
    };
    Some(path.context("no configuration path: HOME is not set").and_then(check))
}

fn finish(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("laikactl: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    if matches!(args[..], ["-h" | "--help" | "help"]) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut socket = std::env::var(wm_ipc::SOCKET_ENV).ok();
    if let ["--socket", path, ..] = args[..] {
        socket = Some(path.to_string());
        args.drain(..2);
    }
    if let Some(result) = local(&args) {
        return finish(result);
    }
    if let (Some(socket), ["subscribe"]) = (&socket, &args[..]) {
        return finish(subscribe(socket));
    }
    if let Some(result) = socket.as_ref().and_then(|socket| profile(socket, &args)) {
        return finish(result);
    }
    let (method, params, field) = match request(&args) {
        Ok(request) => request,
        Err(e) => {
            eprintln!("laikactl: {e:#}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let Some(socket) = socket else {
        eprintln!("laikactl: no socket: set {} or pass --socket", wm_ipc::SOCKET_ENV);
        return ExitCode::from(2);
    };
    finish(call(&socket, &method, params).map(|result| {
        let shown = field.map_or(&result, |f| &result[f]);
        // A closed pipe (`laikactl get | head`) is not worth a panic.
        let _ = writeln!(std::io::stdout(), "{shown:#}");
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_frames_are_summed_up() {
        let frame = |at: u32, late: Value, cause: Value, gpu: f64, program: &str| {
            json!({ "event": "frame", "at_ms": at, "output": "A", "late": late, "cause": cause,
                    "gpu_ms": gpu, "updates": { program: 2 } })
        };
        let sum = sum_up(&[
            frame(0, json!(false), Value::Null, 2.0, "one"),
            json!({ "event": "power", "at_ms": 10, "battery": true }),
            frame(1000, json!(true), json!("gpu-clock"), 9.0, "one"),
            frame(2000, json!(true), json!("gpu-clock"), 8.0, "two"),
            frame(3000, Value::Null, Value::Null, 1.0, "nested"),
        ]);
        assert_eq!((&sum["seconds"], &sum["power_now"]["battery"]), (&json!(3.0), &json!(true)));
        let a = &sum["outputs"]["A"];
        assert_eq!((&a["frames"], &a["late"]), (&json!(3), &json!(2)));
        assert_eq!(a["causes"], json!({ "gpu-clock": 2 }));
        assert_eq!(a["updates"]["one"], json!({ "frames": 2, "late": 1 }));
        assert_eq!(a["power"]["battery"], json!({ "frames": 2, "late": 2 }));
        assert_eq!(a["power"]["unknown"], json!({ "frames": 1, "late": 0 }));
        assert_eq!(
            (&a["median_late"]["gpu_ms"], &a["median_on_time"]["gpu_ms"]),
            (&json!(9.0), &json!(2.0))
        );
        assert_eq!(a["median_late"]["gpu_mhz"], Value::Null);
        assert_eq!(sum_up(&[])["outputs"], json!({}));
    }
}
