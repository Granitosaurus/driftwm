//! driftwm-summon: bring a window to where you are, and send it home again.
//!
//! Rust port of upstream's extras/scripts/driftwm-summon: same behaviour, but
//! one process and one IPC connection per toggle (no interpreter startup, no
//! `driftwm msg` process per call).
//!
//! Parked windows are pinned far off-screen rather than left on the canvas, so they
//! can't be seen or clicked and don't stretch the canvas overview. `--home` is accepted
//! for compatibility with upstream's script and ignored. Each output remembers its own
//! spot, and the window is summoned to the output the pointer is on.
//!
//! Usage: driftwm-summon [--home X Y] APP_ID [COMMAND...]
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{exit, Command};

/// Screen distance (px) past which a pinned window counts as parked.
const OFFSCREEN: f64 = 4000.0;

fn die(msg: &str) -> ! {
    eprintln!("driftwm-summon: {msg}");
    exit(1)
}

struct Ipc {
    reader: BufReader<UnixStream>,
}

impl Ipc {
    fn connect() -> Ipc {
        let path = match std::env::var_os("DRIFTWM_SOCKET").filter(|s| !s.is_empty()) {
            Some(p) => p.into(),
            None => {
                let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| die("XDG_RUNTIME_DIR is not set"));
                let disp = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| die("WAYLAND_DISPLAY is not set"));
                std::path::Path::new(&dir).join("driftwm").join(format!("ipc-{disp}.sock"))
            }
        };
        let sock = UnixStream::connect(&path).unwrap_or_else(|e| die(&format!("{}: {e}", path.display())));
        Ipc { reader: BufReader::new(sock) }
    }

    fn call(&mut self, req: Value) -> Value {
        let mut line = req.to_string();
        line.push('\n');
        self.reader.get_mut().write_all(line.as_bytes()).unwrap_or_else(|e| die(&e.to_string()));
        let mut reply = String::new();
        self.reader.read_line(&mut reply).unwrap_or_else(|e| die(&e.to_string()));
        let mut reply: Value = serde_json::from_str(&reply).unwrap_or_else(|_| die("no reply from driftwm"));
        if let Some(err) = reply.get("Err") {
            die(&err.as_str().map(String::from).unwrap_or_else(|| err.to_string()));
        }
        reply["Ok"].take()
    }

    /// `output` names where a pin lands; without it the compositor picks the first
    /// output whose view shows the window, which on overlapping views is the wrong one.
    /// (Compositors without `pin --output` ignore the field.)
    fn pin(&mut self, id: u64, on: bool, output: Option<&str>) {
        self.call(json!({"Pin": {"window": id, "value": on, "output": output}}));
    }
    fn mv(&mut self, id: u64, x: i64, y: i64) {
        self.call(json!({"Move": {"window": id, "to": [x, y]}}));
    }
    fn focus(&mut self, id: u64) {
        self.call(json!({"Focus": id}));
    }
}

struct Output {
    name: String,
    camera: [f64; 2],
    zoom: f64,
    size: [f64; 2],
    active: bool,
}

impl From<&Value> for Output {
    fn from(o: &Value) -> Output {
        Output {
            name: o["name"].as_str().unwrap_or_default().to_string(),
            camera: arr2(&o["camera"]),
            zoom: o["zoom"].as_f64().unwrap_or(1.0),
            size: arr2(&o["size"]),
            active: o["active"].as_bool() == Some(true),
        }
    }
}

fn arr2(v: &Value) -> [f64; 2] {
    [v[0].as_f64().unwrap_or(0.0), v[1].as_f64().unwrap_or(0.0)]
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--home") {
        if args.len() < 3 {
            die("usage: driftwm-summon [--home X Y] APP_ID [COMMAND...]");
        }
        let _: [i64; 2] = [args[1].parse().unwrap_or_else(|_| die("bad --home X")), args[2].parse().unwrap_or_else(|_| die("bad --home Y"))];
        args.drain(..3);
    }
    if args.is_empty() {
        die("usage: driftwm-summon [--home X Y] APP_ID [COMMAND...]");
    }
    let app_id = args.remove(0);
    let command = args;

    // What to restore next time: the focused window, the view, the spot on screen.
    let memo_path = std::path::Path::new(&std::env::var_os("XDG_RUNTIME_DIR").unwrap_or("/tmp".into()))
        .join(format!("driftwm-summon-{app_id}.json"));
    let mut memo: Value = std::fs::read_to_string(&memo_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    let mut ipc = Ipc::connect();
    let state = ipc.call(json!("State"))["State"].take();
    let outputs: Vec<Output> = state["outputs"].as_array().into_iter().flatten().map(Output::from).collect();
    let by_name = |name: &str| outputs.iter().find(|o| o.name == name);
    // The output you are working on: the one the pointer is on.
    let active = outputs.iter().find(|o| o.active).or(outputs.first()).unwrap_or_else(|| die("driftwm reports no outputs"));
    let windows = state["windows"].as_array().cloned().unwrap_or_default();
    let pinned = state["pinned"].as_array().cloned().unwrap_or_default();
    let focused = windows.iter().find(|w| w["is_focused"].as_bool() == Some(true)).and_then(|w| w["id"].as_u64());
    let here = pinned.iter().find(|w| w["app_id"] == app_id.as_str());
    let away = windows.iter().find(|w| w["app_id"] == app_id.as_str());

    // Parked = pinned to the screen but thousands of pixels outside it: not drawn, not
    // clickable, and (pinned windows aren't canvas windows) left out of the overview's extent.
    let shown = here.filter(|w| {
        let p = arr2(&w["position"]);
        p[0].abs() < OFFSCREEN && p[1].abs() < OFFSCREEN
    });
    let parked = here.filter(|_| shown.is_none());

    let mut spawn = false;
    if let Some(shown) = shown {
        let wid = shown["id"].as_u64().unwrap();
        // The output it is on, which need not be the active one.
        let on = shown["output"].as_str().and_then(by_name).unwrap_or(active);
        // A pixel of rounding is not a move; only a real one changes the spot.
        let pos = arr2(&shown["position"]);
        let known = memo["spots"][&on.name].is_array().then(|| arr2(&memo["spots"][&on.name]));
        if known.is_none_or(|s| (s[0] - pos[0]).abs().max((s[1] - pos[1]).abs()) > 1.0) {
            memo["spots"][&on.name] = json!([pos[0], pos[1]]);
            memo["last"] = json!([pos[0], pos[1]]);
        }
        // Unpinned, the window is a canvas window again: move it far from that output's
        // view, then pin it there. Pinning keeps its screen position, which is now off the screen.
        ipc.pin(wid, false, None);
        ipc.mv(wid, on.camera[0].round() as i64, (on.camera[1] + 2.0 * OFFSCREEN / on.zoom).round() as i64);
        ipc.pin(wid, true, Some(&on.name));
        // Focusing a window out of view pans to it, so hand focus back only
        // while the view is where the window was brought.
        if let (Some(f), Some(c)) = (memo["focus"].as_u64(), memo.get("camera")) {
            if memo["output"] == on.name.as_str() && arr2(c) == on.camera {
                ipc.focus(f);
            }
        }
    } else if let Some(away) = parked.or(away) {
        let wid = away["id"].as_u64().unwrap();
        if parked.is_some() {
            ipc.pin(wid, false, None);
        }
        let [w, h] = arr2(&away["size"]);
        // Each output keeps the spot you left the window at. One never visited borrows the
        // last spot, clamped so the window fits on that screen.
        let spot = if memo["spots"][&active.name].is_array() {
            arr2(&memo["spots"][&active.name])
        } else if memo["last"].is_array() {
            let l = arr2(&memo["last"]);
            let (rx, ry) = (((active.size[0] - w) / 2.0).max(0.0), ((active.size[1] - h) / 2.0).max(0.0));
            [l[0].clamp(-rx, rx), l[1].clamp(-ry, ry)]
        } else {
            [0.0, 0.0]
        };
        // Pinning keeps the zoomed window's top-left on screen but draws it at 1:1,
        // so the center shifts by size*(1-zoom)/2; move to the canvas point that
        // cancels that out. (Upstream omits this: at zoom != 1 the window drifts.)
        let z = active.zoom;
        let x = (active.camera[0] + (spot[0] - w * (1.0 - z) / 2.0) / z).round() as i64;
        let y = (active.camera[1] + (spot[1] + h * (1.0 - z) / 2.0) / z).round() as i64;
        ipc.mv(wid, x, y);
        ipc.pin(wid, true, Some(&active.name));
        ipc.focus(wid);
        if let Some(f) = focused.filter(|&f| f != wid) {
            memo["focus"] = json!(f);
        }
        memo["camera"] = json!(active.camera);
        memo["output"] = json!(active.name);
    } else if !command.is_empty() {
        memo = json!({"focus": focused, "camera": active.camera, "output": active.name});
        spawn = true;
    } else {
        die(&format!("no window with app_id {app_id:?}, and no command to start"));
    }

    let _ = std::fs::write(&memo_path, memo.to_string());
    if spawn {
        let err = Command::new(&command[0]).args(&command[1..]).exec();
        die(&format!("{}: {err}", command[0]));
    }
}
