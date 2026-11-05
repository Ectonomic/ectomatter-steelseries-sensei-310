//! SteelSeries' core (the Sensei 310), started as Ectomatter starts it
//! (`ectomatter-host`) on a fake mouse, and held to what it sends the mouse
//! (each report byte for byte), what it hears of the buttons and what it says
//! the mouse's lights play.
//!
//! This is the core's own test, in the core's repository: Ectomatter's tests
//! know no core. It runs the core's module as built (../core.wasm, by
//! tools/build-cores.sh inside Ectomatter's repository, which links this one).
//! Nothing here writes to a real mouse unless MOUSE_LIVE is set, which only
//! its owner does (`the_real_mouse_takes_a_change`).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ectomatter_host::{Core, DeviceInfo, Hid, Hidapi, Usb};
use serde_json::Value;

/// This core's folder: the checks' own, one up.
fn core_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    assert!(dir.join("core.wasm").exists(), "the SteelSeries module isn't built: run tools/build-cores.sh");
    dir
}

/// Meet the core as the protocol starts (`ectomatter_host::initialize`), in a
/// fixed locale so the words it gives are the same on every computer.
fn initialize(core: &Core, more: Value) -> Result<Value, String> {
    ectomatter_host::initialize(core, more, "en-US")
}

/// A computer with one fake Sensei 310 and a device of another maker (made
/// up) that the core must leave alone: the one opened is `hid`.
struct One(Option<Box<dyn Hid>>);

impl Usb for One {
    fn devices(&mut self) -> Vec<DeviceInfo> {
        vec![
            DeviceInfo { vendor: 0x1038, product: 0x1722, interface: 0, usage_page: 0xFFC0, usage: 1, path: "mouse".into() },
            DeviceInfo { vendor: 0x1234, product: 0x5678, interface: 0, usage_page: 0xFFC0, usage: 1, path: "other".into() },
        ]
    }
    fn open(&mut self, _: &DeviceInfo) -> Result<Box<dyn Hid>, String> {
        self.0.take().ok_or_else(|| "opened twice".to_string())
    }
}

/// A fake Sensei 310: it keeps every report sent to it, with when, and
/// answers the firmware and settings questions as a real one did
/// (firmware 24 01, presets 800 and 1600 with the first in use, both
/// lights #FF1000).
struct FakeMouse {
    sent: Arc<Mutex<Vec<(Instant, bool, Vec<u8>)>>>,
    waiting: VecDeque<Vec<u8>>,
}

const MOUSE_SETTINGS: [u8; 12] = [0x01, 0x01, 0x07, 0x00, 0x0f, 0x00, 0xff, 0x10, 0x00, 0xff, 0x10, 0x00];

impl Hid for FakeMouse {
    fn send_feature(&mut self, report: &[u8]) -> Result<(), String> {
        self.sent.lock().unwrap().push((Instant::now(), true, report.to_vec()));
        Ok(())
    }
    fn get_feature(&mut self, _: u8, _: usize) -> Result<Vec<u8>, String> {
        Err("the mouse is asked by output reports".into())
    }
    fn write(&mut self, report: &[u8]) -> Result<usize, String> {
        self.sent.lock().unwrap().push((Instant::now(), false, report.to_vec()));
        let mut answer = vec![0u8; 64];
        match report.get(1) {
            Some(0x90) => answer[..2].copy_from_slice(&[0x24, 0x01]),
            Some(0x92) => answer[..12].copy_from_slice(&MOUSE_SETTINGS),
            _ => return Ok(report.len()),
        }
        self.waiting.push_back(answer);
        Ok(report.len())
    }
    fn read(&mut self, _: u32) -> Result<Vec<u8>, String> {
        Ok(self.waiting.pop_front().unwrap_or_default())
    }
}

/// SteelSeries' core, started on a fake Sensei 310 with a folder of its own.
fn mouse_core(name: &str) -> (Core, Arc<Mutex<Vec<(Instant, bool, Vec<u8>)>>>, PathBuf) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let fake = FakeMouse { sent: sent.clone(), waiting: VecDeque::new() };
    let data = std::env::temp_dir().join(format!("ectomatter-mouse-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let core = Core::start(&core_dir(), data.clone(), Box::new(One(Some(Box::new(fake))))).unwrap();
    initialize(&core, Value::Null).unwrap();
    (core, sent, data)
}

/// The fake mouse's key reports: what it sends as a keyboard, each read once.
struct FakeKeys(Arc<Mutex<VecDeque<Vec<u8>>>>);

impl Hid for FakeKeys {
    fn send_feature(&mut self, _: &[u8]) -> Result<(), String> {
        Err("nothing is sent to the mouse's key reports".into())
    }
    fn get_feature(&mut self, _: u8, _: usize) -> Result<Vec<u8>, String> {
        Err("nothing is asked of the mouse's key reports".into())
    }
    fn write(&mut self, _: &[u8]) -> Result<usize, String> {
        Err("nothing is sent to the mouse's key reports".into())
    }
    fn read(&mut self, _: u32) -> Result<Vec<u8>, String> {
        Ok(self.0.lock().unwrap().pop_front().unwrap_or_default())
    }
}

/// A computer with the fake mouse's command channel and its key reports.
struct MouseAndKeys(Option<Box<dyn Hid>>, Option<Box<dyn Hid>>);

impl Usb for MouseAndKeys {
    fn devices(&mut self) -> Vec<DeviceInfo> {
        vec![
            DeviceInfo { vendor: 0x1038, product: 0x1722, interface: 0, usage_page: 0xFFC0, usage: 1, path: "mouse".into() },
            DeviceInfo { vendor: 0x1038, product: 0x1722, interface: 2, usage_page: 0x0001, usage: 0x0006, path: "mouse-keys".into() },
        ]
    }
    fn open(&mut self, d: &DeviceInfo) -> Result<Box<dyn Hid>, String> {
        let which = if d.path == "mouse" { &mut self.0 } else { &mut self.1 };
        which.take().ok_or_else(|| "opened twice".to_string())
    }
}

/// A button given one of Ectomatter's host slots sends that slot's reserved
/// code, and the core hears it in the mouse's key reports: pressed, then
/// let go, each told at once (waking whoever waits for it), by the
/// button's id.
#[test]
fn a_host_slot_button_is_heard_pressed_and_let_go() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let reports = Arc::new(Mutex::new(VecDeque::new()));
    let usb = MouseAndKeys(Some(Box::new(FakeMouse { sent: sent.clone(), waiting: VecDeque::new() })), Some(Box::new(FakeKeys(reports.clone()))));
    let data = std::env::temp_dir().join(format!("ectomatter-mouse-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let core = Core::start(&core_dir(), data.clone(), Box::new(usb)).unwrap();
    initialize(&core, Value::Null).unwrap();
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w = woken.clone();
    core.on_told(move || {
        w.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    core.call("keys/set", &serde_json::json!({ "device": "sensei310", "layer": "base", "control": "right-side-front", "action": { "host": 6 } })).unwrap();
    let buttons = sent.lock().unwrap().iter().rev().find(|(_, _, b)| b[..2] == [0x00, 0x31]).map(|(_, _, b)| b.clone()).expect("the buttons sent");
    assert_eq!(buttons[3 + 6 * 5..3 + 6 * 5 + 2], [0x51, 0xAB], "button 7 sends the slot's reserved code");
    let _ = core.told();
    let heard = |want: &str| {
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(10));
            let _ = core.call("settings/get", &serde_json::json!({ "device": "sensei310" }));
            if let Some((_, p)) = core.told().into_iter().find(|(m, _)| m == want) {
                return p;
            }
        }
        panic!("never heard {want}");
    };
    reports.lock().unwrap().push_back(vec![1, 0, 0, 0xAB, 0, 0, 0, 0, 0]);
    let down = heard("input/down");
    assert_eq!((down["control"].as_str(), down["host"].as_u64()), (Some("right-side-front"), Some(6)));
    reports.lock().unwrap().push_back(vec![1, 0, 0, 0, 0, 0, 0, 0, 0]);
    let up = heard("input/up");
    assert_eq!(up["control"], "right-side-front");
    assert!(woken.load(std::sync::atomic::Ordering::Relaxed) >= 2, "each told woke the page");
    // a key the button sends for the computer is no slot's
    reports.lock().unwrap().push_back(vec![1, 0, 0, 0x04, 0, 0, 0, 0, 0]);
    std::thread::sleep(Duration::from_millis(60));
    let _ = core.call("settings/get", &serde_json::json!({ "device": "sensei310" }));
    assert!(core.told().iter().all(|(m, _)| !m.starts_with("input/")));
    let _ = std::fs::remove_dir_all(&data);
}

/// A computer with the whole fake mouse as hidapi lists it: its command
/// channel, its pointer's button reports and its key reports, the last
/// two each giving the reports pushed to it, opened as often as asked.
struct MouseWhole(Option<Box<dyn Hid>>, Arc<Mutex<VecDeque<Vec<u8>>>>, Arc<Mutex<VecDeque<Vec<u8>>>>);

impl Usb for MouseWhole {
    fn devices(&mut self) -> Vec<DeviceInfo> {
        vec![
            DeviceInfo { vendor: 0x1038, product: 0x1722, interface: 0, usage_page: 0xFFC0, usage: 1, path: "mouse".into() },
            DeviceInfo { vendor: 0x1038, product: 0x1722, interface: 1, usage_page: 0x0001, usage: 0x0002, path: "mouse-pointer".into() },
            DeviceInfo { vendor: 0x1038, product: 0x1722, interface: 2, usage_page: 0x0001, usage: 0x0006, path: "mouse-keys".into() },
        ]
    }
    fn open(&mut self, d: &DeviceInfo) -> Result<Box<dyn Hid>, String> {
        match d.interface {
            0 => self.0.take().ok_or_else(|| "opened twice".to_string()),
            1 => Ok(Box::new(FakeKeys(self.1.clone()))),
            _ => Ok(Box::new(FakeKeys(self.2.clone()))),
        }
    }
}

/// Asked to watch every press, the mouse's core hears every button: a
/// click in the pointer's reports, by the button whose job sends it, and
/// a key a side button sends, in the key reports, each pressed and let go,
/// told by the button's id and what it sent. Moving tells nothing, nor
/// does a click once it's no longer watched, and nothing is sent to the
/// mouse for any of it.
#[test]
fn the_mouse_core_hears_every_button_while_watched() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (pointer, keys) = (Arc::new(Mutex::new(VecDeque::new())), Arc::new(Mutex::new(VecDeque::new())));
    let usb = MouseWhole(Some(Box::new(FakeMouse { sent: sent.clone(), waiting: VecDeque::new() })), pointer.clone(), keys.clone());
    let data = std::env::temp_dir().join(format!("ectomatter-mouse-watch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let core = Core::start(&core_dir(), data.clone(), Box::new(usb)).unwrap();
    initialize(&core, Value::Null).unwrap();
    let before = sent.lock().unwrap().len();
    let heard = |n: usize| {
        let mut got: Vec<(String, Value)> = Vec::new();
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(10));
            got.extend(core.told().into_iter().filter(|(m, _)| m.starts_with("input/")));
            if got.len() >= n {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(60));
        got.extend(core.told().into_iter().filter(|(m, _)| m.starts_with("input/")));
        got.into_iter().map(|(m, p)| (m, p["control"].as_str().unwrap_or_default().to_string(), p["sends"].clone())).collect::<Vec<_>>()
    };
    let ev = |m: &str, c: &str, v: Value| (m.to_string(), c.to_string(), v);
    let push = |q: &Arc<Mutex<VecDeque<Vec<u8>>>>, r: Vec<u8>| q.lock().unwrap().push_back(r);
    assert_eq!(core.call("input/watch", &serde_json::json!({ "device": "sensei310", "all": true })).unwrap()["listening"], true);
    // the left button, then the left side's back one with it held (the
    // mouse's buttons 1 and 4, from the factory), then both let go
    push(&pointer, vec![0x01, 0, 0, 0, 0, 0, 0, 0, 0]);
    push(&pointer, vec![0x09, 0, 0, 0, 0, 0, 0, 0, 0]);
    push(&pointer, vec![0x00, 0, 0, 0, 0, 0, 0, 0, 0]);
    let mouse = |n: u8| serde_json::json!({ "mouse": n });
    assert_eq!(heard(4), [ev("input/down", "left", mouse(1)), ev("input/down", "left-side-back", mouse(4)), ev("input/up", "left", mouse(1)), ev("input/up", "left-side-back", mouse(4))]);
    // the right side's back button, which sends Page Down from the factory
    push(&keys, vec![1, 0, 0, 0x4E, 0, 0, 0, 0, 0]);
    push(&keys, vec![1, 0, 0, 0, 0, 0, 0, 0, 0]);
    let page_down = serde_json::json!({ "key": "PageDown" });
    assert_eq!(heard(2), [ev("input/down", "right-side-back", page_down.clone()), ev("input/up", "right-side-back", page_down)]);
    // the pointer moved, no button: nothing
    push(&pointer, vec![0x00, 7, 0, 3, 0, 0, 0, 0, 0]);
    assert!(heard(1).is_empty());
    // no longer watched: a click is the computer's alone
    core.call("input/watch", &serde_json::json!({ "device": "sensei310", "all": false })).unwrap();
    push(&pointer, vec![0x02, 0, 0, 0, 0, 0, 0, 0, 0]);
    push(&keys, vec![1, 0, 0, 0x4E, 0, 0, 0, 0, 0]);
    assert!(heard(1).is_empty());
    assert_eq!(sent.lock().unwrap().len(), before, "nothing sent to the mouse to listen to it");
    let _ = std::fs::remove_dir_all(&data);
}

/// A light report as the mouse is sent it, read back: the light, the
/// cycle's length, whether one color is held, and its stops (where each
/// is through the cycle, 0 to 255, and its color).
fn light_sent(r: &[u8]) -> (u8, u16, bool, Vec<(u32, String)>) {
    let n = r[3 + 25] as usize;
    assert_eq!(r.len(), 3 + 26 + 3 + 4 * n, "a header, the first color, then each stop: {r:02x?}");
    let mut at = 0u32;
    let stops = (0..n)
        .map(|k| {
            let s = &r[32 + 4 * k..32 + 4 * k + 4];
            at += s[3] as u32;
            (at, format!("#{:02X}{:02X}{:02X}", s[0], s[1], s[2]))
        })
        .collect::<Vec<_>>();
    assert_eq!(r[29..32], r[32..35], "the first color, then the first stop's");
    (r[3], u16::from_le_bytes([r[4], r[5]]), r[3 + 17] == 1, stops)
}

/// The buttons a light report's cycle is started by (header byte 21).
fn triggers_sent(r: &[u8]) -> u8 {
    r[3 + 21]
}

/// Every effect the mouse's core offers goes to the mouse as a cycle it
/// holds, with its settings as described by default and at each end of
/// their ranges: at most 14 stops, as long as the cycles this core has
/// always sent (half a second to 30), and ending on its first color
/// (or one color held); and what the core says the light plays is what
/// it sent. The effects are the ones its description lists, so a new
/// one is checked as it's added.
#[test]
fn every_effect_the_mouse_offers_goes_as_a_cycle_it_holds() {
    let (core, sent, data) = mouse_core("effects");
    let desc = core.call("device/describe", &serde_json::json!({ "device": "sensei310" })).unwrap();
    let effects = desc["capabilities"]["lighting"]["effects"].as_array().unwrap().clone();
    let mut checked = Vec::new();
    let mut pressed = Vec::new();
    for e in &effects {
        for end in ["default", "min", "max"] {
            let mut params = serde_json::json!({});
            for (id, d) in e["params"].as_object().unwrap() {
                params[id] = match (d["type"].as_str(), end) {
                    (Some("duration" | "int"), "min" | "max") => d[end].clone(),
                    (Some("colors"), "min") => serde_json::json!(["#123456"]),
                    (Some("colors"), "max") => (0..d["max"].as_u64().unwrap()).map(|i| format!("#{:02X}80{:02X}", i * 30, 255 - i * 30)).collect(),
                    // (a choice at its first option and its last: Plays, all the time and once per press)
                    (Some("choice"), "min") => d["options"][0]["value"].clone(),
                    (Some("choice"), "max") => d["options"].as_array().unwrap().last().unwrap()["value"].clone(),
                    _ => d["default"].clone(),
                };
            }
            let at = sent.lock().unwrap().len();
            let set = core.call("lighting/set", &serde_json::json!({ "device": "sensei310", "light": "logo", "effect": e["id"], "params": params })).unwrap();
            let report = sent.lock().unwrap()[at..].iter().find(|(_, f, b)| *f && b[1] == 0x5b).map(|(_, _, b)| b.clone()).expect("the light sent");
            let (led, ms, held, stops) = light_sent(&report);
            let what = format!("{} at {end}: {stops:?}", e["id"]);
            assert_eq!(led, 0, "{what}");
            assert!((1..=14).contains(&stops.len()), "at most 14 stops, {what}");
            assert!((500..=30000).contains(&ms), "{ms} ms, {what}");
            assert!(stops.windows(2).all(|w| w[0].0 < w[1].0), "each stop past the last, {what}");
            if !held {
                assert_eq!(stops.last().unwrap(), &(255, stops[0].1.clone()), "round to its first color at the end, {what}");
            }
            let listed = |v: &Value| -> Vec<(u32, String)> { v.as_array().unwrap().iter().map(|s| (s["at"].as_u64().unwrap() as u32, s["color"].as_str().unwrap().to_string())).collect() };
            let plays = &set["plays"];
            if triggers_sent(&report) != 0 && !pressed.contains(&e["id"]) {
                pressed.push(e["id"].clone());
            }
            if triggers_sent(&report) == 0 {
                assert_eq!((plays["ms"].as_u64(), plays["held"].as_bool()), (Some(ms as u64), Some(held)), "{what}");
                assert_eq!(listed(&plays["stops"]), stops, "what it says the light plays is what it sent, {what}");
            } else {
                // (a cycle a press starts: played once from each press, its last color held between)
                assert!(held, "a cycle a press starts is sent to play once, {what}");
                if stops.len() > 2 {
                    assert_eq!(stops.last().unwrap(), &(255, stops[0].1.clone()), "a moving effect played once ends where it starts, {what}");
                }
                assert_eq!(plays["press"]["ms"].as_u64(), Some(ms as u64), "{what}");
                assert_eq!(listed(&plays["press"]["stops"]), stops, "what it says a press plays is what it sent, {what}");
                assert_eq!(listed(&plays["stops"]), vec![(0, stops.last().unwrap().1.clone())], "its last color held between presses, {what}");
            }
        }
        checked.push(e["id"].as_str().unwrap().to_string());
    }
    let _ = std::fs::remove_dir_all(&data);
    for id in ["off", "static", "breathing", "colorbreathing", "colorshift", "heartbeat", "strobe", "flicker", "reactive"] {
        assert!(checked.iter().any(|c| c == id), "{id} offered: {checked:?}");
    }
    assert_eq!(pressed.len(), 7, "every moving effect can play once per press, and Reactive does: {pressed:?}");
}

/// The mouse's core started on the whole fake mouse, with its pointer's
/// reports and its key reports to push presses to.
fn whole_mouse_core(name: &str) -> (Core, Arc<Mutex<Vec<(Instant, bool, Vec<u8>)>>>, Arc<Mutex<VecDeque<Vec<u8>>>>, PathBuf) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (pointer, keys) = (Arc::new(Mutex::new(VecDeque::new())), Arc::new(Mutex::new(VecDeque::new())));
    let usb = MouseWhole(Some(Box::new(FakeMouse { sent: sent.clone(), waiting: VecDeque::new() })), pointer.clone(), keys);
    let data = std::env::temp_dir().join(format!("ectomatter-mouse-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let core = Core::start(&core_dir(), data.clone(), Box::new(usb)).unwrap();
    initialize(&core, Value::Null).unwrap();
    (core, sent, pointer, data)
}

/// Reactive is the mouse's own: one report, its cycle from the flash to
/// the background played once by the mouse at each press of any of its
/// buttons (every bit of the buttons' byte set), resting on the
/// background between; kept in the mouse's memory as any effect is, so it
/// plays with Ectomatter closed; and a press sends the mouse nothing.
#[test]
fn reactive_is_played_by_the_mouse_itself() {
    let (core, sent, pointer, data) = whole_mouse_core("reactive");
    // (every press heard, as Ectomatter watches them)
    assert_eq!(core.call("input/watch", &serde_json::json!({ "device": "sensei310", "all": true })).unwrap()["listening"], true);
    let at = sent.lock().unwrap().len();
    let set = core.call("lighting/set", &serde_json::json!({ "device": "sensei310", "light": "logo", "effect": "reactive", "params": { "color": "#FF0000", "background": "#0000FF", "fade": 600 } })).unwrap();
    assert_eq!(set["plays"]["stops"], serde_json::json!([{ "at": 0, "color": "#0000FF" }]), "the background held between presses");
    assert_eq!(set["plays"]["press"], serde_json::json!({ "ms": 600, "stops": [{ "at": 0, "color": "#FF0000" }, { "at": 255, "color": "#0000FF" }] }), "and the flash, from each press");
    std::thread::sleep(Duration::from_millis(1700));
    let _ = core.call("lighting/get", &serde_json::json!({ "device": "sensei310" }));
    let before_press = sent.lock().unwrap().len();
    pointer.lock().unwrap().push_back(vec![0x01, 0, 0, 0, 0, 0, 0, 0, 0]);
    pointer.lock().unwrap().push_back(vec![0x00, 0, 0, 0, 0, 0, 0, 0, 0]);
    std::thread::sleep(Duration::from_millis(300));
    let _ = core.call("lighting/get", &serde_json::json!({ "device": "sensei310" }));
    let all: Vec<Vec<u8>> = sent.lock().unwrap()[at..].iter().map(|(_, _, b)| b.clone()).collect();
    let after_press = sent.lock().unwrap().len();
    let heard = core.told().into_iter().filter(|(m, _)| m == "input/down").count();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(heard, 1, "the press heard");
    assert_eq!(all.len(), 2, "the light, then kept: {all:02x?}");
    assert_eq!(light_sent(&all[0]), (0, 600, true, vec![(0, "#FF0000".to_string()), (255, "#0000FF".to_string())]), "the logo, played once from the flash to the background");
    assert_eq!(triggers_sent(&all[0]), 0xFF, "started by every button");
    assert_eq!(all[1], [0x00, 0x59, 0x00], "kept in the mouse's memory");
    assert_eq!(after_press, before_press, "a press sends the mouse nothing");
}

/// A key with modifiers held goes on a button as libratbag puts it there
/// (its steelseries driver: 0x51, the modifiers' usages in order, then
/// the key), so desktop bindings set through ratbagctl
/// are the bytes Ectomatter sends for them too.
#[test]
fn a_shortcut_goes_on_a_button_as_libratbag_writes_it() {
    let (core, sent, data) = mouse_core("chord");
    let d = "sensei310";
    for (control, action) in [
        ("left-side-back", serde_json::json!({ "shortcut": ["LeftCtrl", "LeftShift", "Tab"] })),
        ("left-side-front", serde_json::json!({ "shortcut": ["LeftCtrl", "T"] })),
        ("right-side-back", serde_json::json!({ "key": "F5" })),
        ("right-side-front", serde_json::json!({ "shortcut": ["LeftCtrl", "W"] })),
        ("cpi", serde_json::json!({ "shortcut": ["LeftMeta", "W"] })),
    ] {
        core.call("keys/set", &serde_json::json!({ "device": d, "layer": "base", "control": control, "action": action })).unwrap();
    }
    let buttons = sent.lock().unwrap().iter().rev().find(|(_, _, b)| b[..2] == [0x00, 0x31]).map(|(_, _, b)| b.clone()).expect("the buttons sent");
    let want: [[u8; 5]; 8] = [
        [1, 0, 0, 0, 0],
        [2, 0, 0, 0, 0],
        [3, 0, 0, 0, 0],
        [0x51, 0xE0, 0xE1, 0x2B, 0],
        [0x51, 0xE0, 0x17, 0, 0],
        [0x51, 0x3E, 0, 0, 0],
        [0x51, 0xE0, 0x1A, 0, 0],
        [0x51, 0xE3, 0x1A, 0, 0],
    ];
    assert_eq!(buttons[3..3 + 40], want.concat(), "each button as libratbag writes it");
    // more than three modifiers, or two keys, the mouse can't hold
    assert!(core.call("keys/set", &serde_json::json!({ "device": d, "layer": "base", "control": "cpi", "action": { "shortcut": ["LeftCtrl", "LeftShift", "LeftAlt", "LeftMeta", "A"] } })).is_err());
    assert!(core.call("keys/set", &serde_json::json!({ "device": d, "layer": "base", "control": "cpi", "action": { "shortcut": ["A", "B"] } })).is_err());
    let _ = std::fs::remove_dir_all(&data);
}

/// The mouse as its page's thread hears it, from the core on the fake
/// mouse, saved where MOUSE_STATE_OUT says (for snapshots of the page).
#[test]
fn the_mouse_as_its_page_hears_it() {
    let Ok(out) = std::env::var("MOUSE_STATE_OUT") else { return };
    let (core, _, data) = mouse_core("state");
    let device = core.told().into_iter().find(|(m, _)| m == "device/added").map(|(_, p)| p).unwrap();
    let d = serde_json::json!({ "device": "sensei310" });
    let state = serde_json::json!({
        "present": true,
        "device": device,
        "keys": core.call("keys/get", &d).unwrap(),
        "lighting": core.call("lighting/get", &d).unwrap(),
        "settings": core.call("settings/get", &d).unwrap(),
    });
    std::fs::write(out, serde_json::to_string_pretty(&state).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&data);
}

/// On the real mouse, when MOUSE_LIVE is set: the first preset set to 900
/// CPI, read back by the settings read, then set back to what it was, which
/// the mouse then keeps. (Leaves the mouse as it found it.)
#[test]
fn the_real_mouse_takes_a_change() {
    if std::env::var("MOUSE_LIVE").is_err() {
        return;
    }
    let data = std::env::temp_dir().join(format!("ectomatter-mouse-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let core = Core::start(&core_dir(), data.clone(), Box::new(Hidapi::new())).unwrap();
    initialize(&core, Value::Null).unwrap();
    let d = serde_json::json!({ "device": "sensei310" });
    let was = core.call("settings/get", &d).unwrap()["values"]["cpi1"].as_u64().unwrap();
    eprintln!("the first preset was {was} CPI");
    let read = || -> u64 {
        // the mouse's own answer, through a core met anew (its record kept apart)
        let d2 = std::env::temp_dir().join(format!("ectomatter-mouse-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d2);
        let c = Core::start(&core_dir(), d2.clone(), Box::new(Hidapi::new())).unwrap();
        initialize(&c, Value::Null).unwrap();
        let v = c.call("settings/get", &serde_json::json!({ "device": "sensei310" })).unwrap()["values"]["cpi1"].as_u64().unwrap();
        let _ = std::fs::remove_dir_all(&d2);
        v
    };
    core.call("settings/set", &serde_json::json!({ "device": "sensei310", "id": "cpi1", "value": 900 })).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let now = read();
    eprintln!("the mouse says {now} CPI after the change");
    core.call("settings/set", &serde_json::json!({ "device": "sensei310", "id": "cpi1", "value": was })).unwrap();
    std::thread::sleep(Duration::from_millis(1800));
    let _ = core.call("settings/get", &d);
    let back = read();
    eprintln!("and {back} CPI once set back");
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(now, 900);
    assert_eq!(back, was);
}

/// Meeting the mouse asks it two questions and writes nothing: the core
/// knows its presets and lights' colors from its answer, and announces it.
#[test]
fn meeting_the_mouse_writes_nothing() {
    let (core, sent, data) = mouse_core("meet");
    let told = core.told();
    let added = told.iter().find(|(m, _)| m == "device/added").map(|(_, p)| p.clone()).expect("device/added");
    assert_eq!(added["firmware"]["version"], "36.1");
    assert_eq!(added["controls"].as_array().unwrap().len(), 8);
    // (what the frontend draws the mouse's settings from)
    assert_eq!(added["kind"], "mouse");
    assert_eq!(added["layout"]["device"][0]["show"], serde_json::json!(["cpi1", "cpi2"]));
    let shift = added["capabilities"]["lighting"]["effects"].as_array().unwrap().iter().find(|e| e["id"] == "colorshift").unwrap();
    assert_eq!(shift["start"]["colors"], serde_json::json!(["#FF0000", "#00FF00", "#0000FF"]));
    if let Ok(out) = std::env::var("ECTOMATTER_DESCRIPTION_OUT") {
        std::fs::write(out, serde_json::to_vec_pretty(&added).unwrap()).unwrap();
    }
    let s = core.call("settings/get", &serde_json::json!({ "device": "sensei310" })).unwrap();
    assert_eq!((s["values"]["cpi1"].as_u64(), s["values"]["cpi2"].as_u64()), (Some(800), Some(1600)));
    assert_eq!((s["known"]["cpi1"].as_bool(), s["known"]["polling"].as_bool()), (Some(true), Some(false)));
    let l = core.call("lighting/get", &serde_json::json!({ "device": "sensei310" })).unwrap();
    assert_eq!(l["logo"]["params"]["color"], "#FF1000");
    core.call("shutdown", &Value::Null).unwrap();
    let sent: Vec<Vec<u8>> = sent.lock().unwrap().iter().map(|(_, _, b)| b.clone()).collect();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(sent.len(), 2, "only the two questions: {sent:02x?}");
    assert_eq!(sent[0], [0x00, 0x90, 0x00], "the firmware's version");
    assert_eq!(sent[1][..2], [0x00, 0x92], "the settings read");
}

/// The mouse says its lights' colors and nothing more of them: a light's
/// effect is known once Ectomatter sets it, each light by itself. Met again
/// showing another color than Ectomatter set (something else changed it),
/// it is the color the mouse says, and only that is known again.
#[test]
fn a_light_is_known_once_ectomatter_sets_it() {
    let (core, _sent, data) = mouse_core("known");
    let d = serde_json::json!({ "device": "sensei310" });
    assert_eq!(core.call("lighting/get", &d).unwrap()["known"], serde_json::json!({ "logo": "colors", "wheel": "colors" }));
    core.call("lighting/set", &serde_json::json!({ "device": "sensei310", "light": "logo", "effect": "static", "params": { "color": "#00FF00" } })).unwrap();
    assert_eq!(core.call("lighting/get", &d).unwrap()["known"], serde_json::json!({ "logo": true, "wheel": "colors" }));
    core.call("shutdown", &Value::Null).unwrap();
    drop(core);
    // met again, the mouse saying #FF1000, not the green Ectomatter set
    let fake = FakeMouse { sent: Arc::new(Mutex::new(Vec::new())), waiting: VecDeque::new() };
    let core = Core::start(&core_dir(), data.clone(), Box::new(One(Some(Box::new(fake))))).unwrap();
    initialize(&core, Value::Null).unwrap();
    let l = core.call("lighting/get", &d).unwrap();
    core.call("shutdown", &Value::Null).unwrap();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!((l["logo"]["params"]["color"].as_str(), l["known"]["logo"].as_str()), (Some("#FF1000"), Some("colors")));
    assert_eq!(l["known"]["wheel"], "colors");
}

/// A change goes to the mouse at once, as rivalcfg sends it, 50 ms after
/// the command before at the soonest; once changes stop, it is kept in
/// the mouse's memory, once.
#[test]
fn a_change_is_sent_then_kept_once() {
    let (core, sent, data) = mouse_core("change");
    let at = sent.lock().unwrap().len();
    let d = serde_json::json!({ "device": "sensei310" });
    core.call("settings/set", &serde_json::json!({ "device": "sensei310", "id": "cpi1", "value": 1200 })).unwrap();
    core.call("settings/set", &serde_json::json!({ "device": "sensei310", "id": "polling", "value": 500 })).unwrap();
    core.call("lighting/set", &serde_json::json!({ "device": "sensei310", "light": "logo", "effect": "static", "params": { "color": "#FF0000" } })).unwrap();
    core.call("keys/set", &serde_json::json!({ "device": "sensei310", "layer": "base", "control": "right-side-front", "action": { "key": "F13" } })).unwrap();
    let soon = sent.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1800));
    // (a call, so the core's thread has run its timer)
    let _ = core.call("settings/get", &d);
    let all = sent.lock().unwrap()[at..].to_vec();
    let _ = std::fs::remove_dir_all(&data);
    let b: Vec<&Vec<u8>> = all.iter().map(|(_, _, b)| b).collect();
    assert_eq!(soon - at, 4, "each change sent at once, nothing kept yet: {b:02x?}");
    assert_eq!(*b[0], [0x00, 0x53, 0x00, 0x01, 0x0b, 0x00, 0x42], "preset 1 at 1200 CPI");
    assert_eq!(*b[1], [0x00, 0x54, 0x00, 0x02], "500 Hz");
    // the logo held red: a 26-byte header (light 0, a second's cycle, held, one stop), the color, the stop
    let mut light = vec![0x00, 0x5b, 0x00, 0x00, 0xe8, 0x03];
    light.extend([0u8; 14]);
    light.push(0x01);
    light.extend([0u8; 7]);
    light.push(0x01);
    light.extend([0xff, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00]);
    assert_eq!(*b[2], light, "the logo held red");
    assert!(all[2].1, "a light's effect is a feature report");
    assert_eq!(b[3][..3], [0x00, 0x31, 0x00], "the buttons");
    assert_eq!(b[3].len(), 3 + 8 * 5);
    assert_eq!(b[3][3 + 6 * 5..3 + 6 * 5 + 2], [0x51, 0x68], "button 7 sends F13");
    assert_eq!(b[3][3 + 5 * 5..3 + 5 * 5 + 2], [0x51, 0x4e], "button 6 still Page Down");
    assert_eq!(b[3][3 + 7 * 5], 0x30, "button 8 still switches sensitivity");
    assert_eq!(b.iter().filter(|r| r[..2] == [0x00, 0x59]).count(), 1, "kept once");
    assert_eq!(*b[4], [0x00, 0x59, 0x00], "kept after the changes");
    for w in all.windows(2) {
        assert!(w[1].0 - w[0].0 >= Duration::from_millis(49), "commands 50 ms apart");
    }
}

/// A whole profile goes to the mouse in order (its buttons in one report,
/// each light, both sensitivities, the polling rate) and is kept in its
/// memory once; GG's own Color shift plays red, green and blue a second
/// around, evenly, back to red; and what the mouse ships as is GG's.
#[test]
fn a_profile_goes_to_the_mouse_whole_and_is_kept_once() {
    let (core, sent, data) = mouse_core("apply");
    let at = sent.lock().unwrap().len();
    let d = serde_json::json!({ "device": "sensei310" });
    let mut p = core.call("profiles/factory", &d).unwrap();
    assert_eq!(p["settings"], serde_json::json!({ "cpi1": 800, "cpi2": 1600, "polling": 1000 }));
    assert_eq!(p["keys"]["base"]["right-side-back"], serde_json::json!({ "key": "PageDown" }));
    assert_eq!(p["lighting"]["logo"]["params"]["colors"], serde_json::json!(["#FF0000", "#00FF00", "#0000FF"]));
    p["device"] = serde_json::json!("sensei310");
    p["settings"]["cpi1"] = serde_json::json!(1200);
    let answer = core.call("profiles/apply", &p).unwrap();
    let plays = &answer["plays"]["logo"];
    assert_eq!(plays["ms"], 1000);
    let stops: Vec<(u64, String)> = plays["stops"].as_array().unwrap().iter().map(|s| (s["at"].as_u64().unwrap(), s["color"].as_str().unwrap().to_string())).collect();
    assert_eq!(stops, [(0, "#FF0000".into()), (85, "#00FF00".into()), (170, "#0000FF".into()), (255, "#FF0000".into())]);
    let soon = sent.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1800));
    let _ = core.call("settings/get", &d);
    let all: Vec<Vec<u8>> = sent.lock().unwrap()[at..].iter().map(|(_, _, b)| b.clone()).collect();
    let s = core.call("settings/get", &d).unwrap();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(soon - at, 6, "buttons, two lights, two presets, polling: {all:02x?}");
    assert_eq!(all[0][..2], [0x00, 0x31], "the buttons first, in one report");
    assert_eq!(all[1][..4], [0x00, 0x5b, 0x00, 0x00], "then the logo");
    assert_eq!(all[2][..4], [0x00, 0x5b, 0x00, 0x01], "then the wheel");
    assert_eq!(all[3], [0x00, 0x53, 0x00, 0x01, 0x0b, 0x00, 0x42], "the first preset at 1200 CPI");
    assert_eq!(all[4][..4], [0x00, 0x53, 0x00, 0x02], "the second preset");
    assert_eq!(all[5], [0x00, 0x54, 0x00, 0x01], "1000 Hz");
    assert_eq!(all.iter().filter(|r| r[..2] == [0x00, 0x59]).count(), 1, "kept once");
    assert_eq!(s["values"]["cpi1"], 1200);
}

/// Colors streamed to the mouse's lights are shown and never kept in its
/// memory: a change made meanwhile is kept only once the lights are
/// handed back, which puts them as the mouse keeps them first.
#[test]
fn streamed_colors_are_never_kept() {
    let (core, sent, data) = mouse_core("direct");
    let d = serde_json::json!({ "device": "sensei310" });
    let at = sent.lock().unwrap().len();
    core.call("lighting/direct", &serde_json::json!({ "device": "sensei310", "colors": { "logo": "#00FF00", "wheel": "#0000FF" } })).unwrap();
    core.call("settings/set", &serde_json::json!({ "device": "sensei310", "id": "cpi1", "value": 1200 })).unwrap();
    std::thread::sleep(Duration::from_millis(1800));
    let _ = core.call("settings/get", &d);
    let during: Vec<Vec<u8>> = sent.lock().unwrap()[at..].iter().map(|(_, _, b)| b.clone()).collect();
    assert_eq!(during.iter().filter(|r| r[..2] == [0x00, 0x5b]).count(), 2, "both lights streamed: {during:02x?}");
    assert!(during.iter().all(|r| r[..2] != [0x00, 0x59]), "nothing kept while streaming");
    let back = core.call("lighting/hand-back", &d).unwrap();
    assert!(back["plays"]["logo"].is_object(), "what the lights play again");
    std::thread::sleep(Duration::from_millis(1800));
    let _ = core.call("settings/get", &d);
    let after: Vec<Vec<u8>> = sent.lock().unwrap()[at + during.len()..].iter().map(|(_, _, b)| b.clone()).collect();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(after.iter().filter(|r| r[..2] == [0x00, 0x5b]).count(), 2, "the lights as the mouse keeps them: {after:02x?}");
    assert_eq!(after.iter().filter(|r| r[..2] == [0x00, 0x59]).count(), 1, "and the change kept, once");
}

/// A breath goes from dark up to its color and back down to dark, and a
/// color shift comes back round to red, as each cycle ends on its first
/// color: the mouse jumps from the last stop to the first.
#[test]
fn a_cycle_ends_where_it_starts() {
    let (core, sent, data) = mouse_core("cycle");
    let at = sent.lock().unwrap().len();
    let set = core.call("lighting/set", &serde_json::json!({ "device": "sensei310", "light": "logo", "effect": "breathing", "params": { "color": "#FF0000" } })).unwrap();
    core.call("lighting/set", &serde_json::json!({ "device": "sensei310", "light": "wheel", "effect": "colorshift", "params": {} })).unwrap();
    // what the light plays, as sent: told back for the page to play it on the drawing
    let told = serde_json::json!({ "ms": 3000, "held": false, "stops": [{ "at": 0, "color": "#000000" }, { "at": 127, "color": "#FF0000" }, { "at": 255, "color": "#000000" }] });
    assert_eq!(set["plays"], told, "lighting/set says what the light plays");
    let got = core.call("lighting/get", &serde_json::json!({ "device": "sensei310" })).unwrap();
    assert_eq!(got["logo"]["plays"], told, "and lighting/get");
    assert_eq!(got["wheel"]["plays"]["stops"].as_array().map(|a| a.len()), Some(7));
    let all = sent.lock().unwrap()[at..].to_vec();
    let _ = std::fs::remove_dir_all(&data);
    // (after the 3 bytes and the 26-byte header, the first color, then each stop's color and step)
    let stops = |r: &Vec<u8>| r[32..].chunks_exact(4).map(|c| ([c[0], c[1], c[2]], c[3])).collect::<Vec<_>>();
    let breath = &all[0].2;
    assert_eq!(breath[3 + 25], 3, "three stops");
    assert_eq!(stops(breath), [([0, 0, 0], 0), ([0xff, 0, 0], 127), ([0, 0, 0], 128)], "dark, red, dark again");
    let shift = &all[1].2;
    assert_eq!(stops(shift).len(), 7, "the wheel's six colors and red again");
    assert_eq!(stops(shift).last(), Some(&([0xff, 0, 0], 42)), "red again at the end");
}

