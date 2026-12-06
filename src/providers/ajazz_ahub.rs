//! AJAZZ mice of the vendor's AHUB web driver (ajazz.x.isparkchip.com), VID 363C: the AJ200, AJ139 V4, AJ139P,
//! AJ159 and T520 lines and the BOW MB163P, on their 2.4 GHz receivers and on the cable. They are configured on the
//! vendor collection FFA0:0002 with 64-byte numbered reports:
//!
//! ```text
//! request  0B 13 00 ..                      13 = identity and battery, 14 = sleep state
//! reply    0A 13 LEN 00 ..                  [3] 00 = ok
//!          [4] mode: 2, 3, 6, 7 on the cable; 0, 1, 4, 5 over the radio
//!          [17] 1 = charging   [18] level in percent   [20] 1 = the receiver reaches the mouse
//! reply    0A 14 LEN 00 SS ..               SS 0 = asleep
//! event    0A 12 LEN EE ..                  sent by the mouse: EE C4 battery, C6 sleep, C7 link
//! ```
//!
//! The web driver itself shows no charging while the receiver reaches the mouse. The AJ200P NL AI MC charges on its
//! magnetic dock, which is also its receiver, and there [17] is 1 while the mouse is on the dock and 0 off it, so the
//! byte is taken as it comes. The level is asked only on the IDs of the web driver's own table: other products share
//! the vendor ID (the K203 keyboard among them).
//!
//! The battery reply, the sleep query and the events were read on an AJ200P NL AI MC's receiver (363C:ED00) by the
//! author of issue 77, who wrote the first version of this module; the request, the fields, the events and the IDs
//! and names are those of the AHUB web driver. OpenMouse (docs/ajazz-aj200p.md) has the same layout from AJAZZ's
//! desktop configurator, with a reply read on an AJ200 AI MC's cable.

use super::{group_by, hex_trimmed as hex, no_link_reason, one_per_id, remaining_ms, secs, ClearOnDrop, Provider};
use crate::hid::{self, HidDevice, HidInfo};
use crate::loc::{t, tf};
use crate::log;
use crate::monitor::{no_push, Pusher};
use crate::reading::{DeviceKind, DeviceReading};
use crate::sys;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const VID: u16 = 0x363C;
const VENDOR_PAGE: u16 = 0xFFA0;
const VENDOR_USAGE: u16 = 0x0002;
const OUTPUT_REPORT_ID: u8 = 0x0B;
const INPUT_REPORT_ID: u8 = 0x0A;
const CMD_EVENT: u8 = 0x12;
const CMD_INFO: u8 = 0x13;
const CMD_SLEEP: u8 = 0x14;
const EVENT_BATTERY: u8 = 0xC4;
const EVENT_SLEEP: u8 = 0xC6;
const EVENT_LINK: u8 = 0xC7;
const REPORT_LENGTH: usize = 64;
const TIMEOUT_MS: u64 = 700;

/// A mouse: its cable's product ID and its receivers' (the 8K receivers have a nano version, FCxx).
struct Model {
    name: &'static str,
    cable: u16,
    receivers: &'static [u16],
}

/// The web driver's table, with its model names. Two of its names are corrected after AJAZZ's desktop configurator
/// (OpenMouse's catalogue): the web driver calls the PAW3950 AJ200P "ULTRA-3955" too.
static MODELS: &[Model] = &[
    Model { name: "AJAZZ AJ200 NL AI MC", cable: 0xED03, receivers: &[0xED05] },
    Model { name: "AJAZZ AJ200P NL AI MC", cable: 0xED06, receivers: &[0xED00] },
    Model { name: "AJAZZ AJ200 NL AI Pro+", cable: 0xED07, receivers: &[0xED08, 0xFC08] },
    Model { name: "AJAZZ AJ200P NL AI Ultra", cable: 0xED09, receivers: &[0xED0A, 0xFC0A] },
    Model { name: "AJAZZ AJ200P NL AI Ultra+", cable: 0xED0B, receivers: &[0xED0C, 0xFC0C] },
    Model { name: "AJAZZ AJ200P NL AI Ultra-3955", cable: 0xED1D, receivers: &[0xED1E, 0xFC1E] },
    Model { name: "AJAZZ AJ200P AI Master", cable: 0xED1B, receivers: &[0xED1C, 0xFC1C] },
    Model { name: "AJAZZ AJ200P NL AI S Ultra", cable: 0xED25, receivers: &[0xED26, 0xFC26] },
    Model { name: "AJAZZ AJ139 V4 AI MC", cable: 0xED52, receivers: &[0xED53] },
    Model { name: "AJAZZ AJ139 V4 AI MC", cable: 0xED54, receivers: &[0xED55] },
    Model { name: "AJAZZ AJ139 V4 AI Pro", cable: 0xED56, receivers: &[0xED57] },
    Model { name: "AJAZZ AJ139 V4 AI Ultra", cable: 0xED58, receivers: &[0xED59] },
    Model { name: "AJAZZ AJ139 V4 AI S Ultra", cable: 0xED5C, receivers: &[0xED5D] },
    Model { name: "AJAZZ AJ139 V4 AI Master", cable: 0xED5A, receivers: &[0xED5B] },
    Model { name: "AJAZZ AJ139 V4 AI Master", cable: 0xED5E, receivers: &[0xED5F] },
    Model { name: "AJAZZ AJ139P V3 Pro", cable: 0xED0E, receivers: &[0xED0F] },
    Model { name: "AJAZZ AJ139P V3 Ultra", cable: 0xED10, receivers: &[0xED11] },
    Model { name: "AJAZZ AJ139P NL AI V3 Pro", cable: 0xED27, receivers: &[0xED28] },
    Model { name: "AJAZZ AJ139P NL AI V3 Ultra", cable: 0xED29, receivers: &[0xED2A] },
    Model { name: "AJAZZ AJ159 V2 Ultra", cable: 0xED2B, receivers: &[0xED2C] },
    Model { name: "AJAZZ AJ159 V3 NL AI Neo", cable: 0xED21, receivers: &[0xED22] },
    Model { name: "AJAZZ AJ159 V3 NL AI Ultra", cable: 0xED15, receivers: &[0xED16] },
    Model { name: "AJAZZ AJ159S V3 Pro", cable: 0xED12, receivers: &[0xED13] },
    Model { name: "AJAZZ AJ159S V3 Ultra Plus", cable: 0xED17, receivers: &[0xED18] },
    Model { name: "AJAZZ T520", cable: 0xED01, receivers: &[0xED02] },
    Model { name: "AJAZZ T520 AI Ultra", cable: 0xED50, receivers: &[0xED51] },
    Model { name: "BOW MB163P", cable: 0xEF01, receivers: &[0xEF02] },
];

/// The mouse these product IDs belong to, and whether they are its cable's.
fn model(pid: u16) -> Option<(&'static Model, bool)> {
    MODELS.iter().find_map(|m| match pid {
        p if p == m.cable => Some((m, true)),
        p if m.receivers.contains(&p) => Some((m, false)),
        _ => None,
    })
}

/// One Id for a mouse on its cable and on any of its receivers.
fn id(model: &Model) -> String {
    format!("ajazz:{:04x}", model.cable)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub level: i32,
    pub charging: bool,
}

pub struct AjazzAhubProvider {
    push: Pusher,
    /// A listener for the mouse's own events, by the path of the collection it listens on.
    listeners: HashMap<String, EventListener>,
    logged: HashSet<String>,
}

impl Default for AjazzAhubProvider {
    fn default() -> Self {
        Self { push: no_push(), listeners: HashMap::new(), logged: HashSet::new() }
    }
}

impl Provider for AjazzAhubProvider {
    fn name(&self) -> &'static str {
        "AJAZZ AHUB"
    }

    fn set_pusher(&mut self, push: Pusher) {
        self.push = push;
    }

    fn poll(&mut self) -> Vec<DeviceReading> {
        let mut result = Vec::new();
        let mut listening = HashSet::new();
        let found = hid::enumerate(|v, p| v == VID && model(p).is_some());
        for ((vid, pid), collections) in group_by(found, |i| (i.vendor_id, i.product_id)) {
            let Some((model, cable)) = model(pid) else { continue };
            let vendor = collections.iter().find(|i| {
                i.usage_page == VENDOR_PAGE
                    && i.usage == VENDOR_USAGE
                    && i.output_length >= REPORT_LENGTH
                    && i.input_length >= REPORT_LENGTH
            });
            if let Some(v) = vendor {
                listening.insert(v.path.clone());
                if !self.listeners.get(&v.path).is_some_and(EventListener::running) {
                    self.listeners.insert(v.path.clone(), EventListener::start(v.clone(), self.push.clone()));
                }
            }
            let mut trace = Vec::new();
            let mut battery = None;
            let mut error = None;
            match vendor {
                None => error = Some(t(no_link_reason(&collections))),
                Some(v) => match query(v, cable, &mut trace) {
                    Ok(b) => battery = b,
                    Err(e) => {
                        trace.push(format!("error: {e}"));
                        error = Some(tf("d.error", &[&e]));
                    }
                },
            }
            self.log_once((vid, pid), &collections, vendor, &trace, battery.is_some());
            result.push(DeviceReading {
                online: battery.is_some(),
                level: battery.map(|b| b.level),
                charging: battery.is_some_and(|b| b.charging),
                full_on_charger: battery.is_some_and(|b| b.charging && b.level >= 100),
                detail: if battery.is_none() { Some(error.unwrap_or_else(|| t("d.asleep"))) } else { None },
                ..DeviceReading::new(
                    id(model),
                    model.name,
                    DeviceKind::Mouse,
                    t(if cable { "via.cable" } else { "via.24" }),
                )
            });
        }
        self.listeners.retain(|path, _| listening.contains(path));
        // A mouse charging on its cable while its receiver stays plugged in is listed twice under one Id, and the
        // receiver finds it off: keep the reading that reached the mouse
        one_per_id(result, |r| r.online)
    }

    fn delay(&self, last: &[DeviceReading]) -> Duration {
        // The mouse's own events ask for a poll at once when its battery, sleep or link changes
        if last.iter().any(|r| r.online) {
            secs(60)
        } else {
            secs(30)
        }
    }
}

impl AjazzAhubProvider {
    fn log_once(
        &mut self,
        ids: (u16, u16),
        collections: &[HidInfo],
        vendor: Option<&HidInfo>,
        trace: &[String],
        online: bool,
    ) {
        let key = format!("{:04x}:{:04x}", ids.0, ids.1);
        if !self.logged.insert(format!("{key}{online}")) {
            return;
        }
        let product =
            vendor.and_then(|v| v.product.as_deref()).or_else(|| collections.iter().find_map(|i| i.product.as_deref()));
        log::write(&format!(
            "AJAZZ AHUB {key}: found {}, {} HID collections, product \"{}\"",
            if online { "on" } else { "off" },
            collections.len(),
            product.unwrap_or_default()
        ));
        for info in collections {
            let role = if vendor.is_some_and(|v| v.path == info.path) { "asked" } else { "not used" };
            log::write(&format!("  mi={} {info}: {role}", info.interface_number()));
        }
        log::write(&format!("  {}", if trace.is_empty() { "nothing sent".into() } else { trace.join("  ") }));
    }
}

/// Asks for the battery; None when nothing answered, the receiver doesn't reach the mouse or the mouse sleeps.
fn query(vendor: &HidInfo, cable: bool, trace: &mut Vec<String>) -> sys::Result<Option<Battery>> {
    let dev = HidDevice::open(vendor)?;
    let Some(reply) = ask(&dev, &request(CMD_INFO), |r| is_reply(r, CMD_INFO), trace)? else {
        return Ok(None);
    };
    let Some(battery) = parse_info(&reply, cable) else { return Ok(None) };
    if !cable
        && ask(&dev, &request(CMD_SLEEP), |r| is_reply(r, CMD_SLEEP), trace)?
            .is_some_and(|r| parse_sleep(&r) == Some(true))
    {
        return Ok(None);
    }
    Ok(Some(battery))
}

fn ask(
    dev: &HidDevice,
    request: &[u8],
    accepts_reply: impl Fn(&[u8]) -> bool,
    trace: &mut Vec<String>,
) -> sys::Result<Option<Vec<u8>>> {
    dev.flush();
    trace.push(format!("> {}", hex(request)));
    if !dev.write(request, TIMEOUT_MS as u32)? {
        trace.push("(not sent)".into());
        return Ok(None);
    }
    let deadline = Instant::now() + Duration::from_millis(TIMEOUT_MS);
    while Instant::now() < deadline {
        let Some(r) = dev.read(remaining_ms(deadline))? else {
            trace.push("< nothing".into());
            return Ok(None);
        };
        trace.push(format!("< {}", hex(&r)));
        if accepts_reply(&r) {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

pub fn request(cmd: u8) -> Vec<u8> {
    let mut r = vec![0u8; REPORT_LENGTH];
    r[0] = OUTPUT_REPORT_ID;
    r[1] = cmd;
    r
}

fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.get(0..2) == Some(&[INPUT_REPORT_ID, cmd]) && r.get(3) == Some(&0)
}

/// The battery in a 13 reply. On a receiver, only when it reaches the mouse. A level of 0 off the charger is a mouse
/// that hasn't said yet.
pub fn parse_info(r: &[u8], cable: bool) -> Option<Battery> {
    if !is_reply(r, CMD_INFO) || r.len() < 21 || (!cable && r[20] != 1) {
        return None;
    }
    let (level, charging) = (i32::from(r[18]), r[17] == 1);
    (level <= 100 && (level > 0 || charging)).then_some(Battery { level, charging })
}

/// Whether a 14 reply says the mouse sleeps.
pub fn parse_sleep(r: &[u8]) -> Option<bool> {
    (is_reply(r, CMD_SLEEP) && r.len() >= 5).then(|| r[4] == 0)
}

/// An event the mouse sends by itself that changes what is shown: its battery, sleep or link (not its DPI and others).
pub fn is_push_event(r: &[u8]) -> bool {
    r.len() >= 5
        && r[0] == INPUT_REPORT_ID
        && r[1] == CMD_EVENT
        && matches!(r[3], EVENT_BATTERY | EVENT_SLEEP | EVENT_LINK)
}

struct ListenerShared {
    stopped: AtomicBool,
    running: AtomicBool,
}

/// Listens on its own read-only handle for the mouse's events and asks for a poll when one comes.
struct EventListener {
    shared: Arc<ListenerShared>,
}

impl Drop for EventListener {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
    }
}

impl EventListener {
    fn start(info: HidInfo, changed: Pusher) -> Self {
        let shared = Arc::new(ListenerShared { stopped: AtomicBool::new(false), running: AtomicBool::new(true) });
        let s = shared.clone();
        let started =
            std::thread::Builder::new().name("AJAZZ AHUB events".into()).spawn(move || listen(info, s, changed));
        if started.is_err() {
            shared.running.store(false, Ordering::Relaxed);
        }
        Self { shared }
    }

    fn running(&self) -> bool {
        self.shared.running.load(Ordering::Relaxed)
    }
}

fn listen(info: HidInfo, shared: Arc<ListenerShared>, changed: Pusher) {
    let _running = ClearOnDrop(&shared.running);
    let _ = (|| -> sys::Result<()> {
        let dev = HidDevice::open_read_only(&info)?;
        while !shared.stopped.load(Ordering::Relaxed) {
            if dev.read(1000)?.is_some_and(|r| is_push_event(&r)) {
                changed();
            }
        }
        Ok(())
    })();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(bytes: &[u8]) -> Vec<u8> {
        let mut r = vec![0u8; REPORT_LENGTH];
        r[..bytes.len()].copy_from_slice(bytes);
        r
    }

    fn info(mode: u8, charging: u8, level: u8, linked: u8) -> Vec<u8> {
        let mut r = report(&[INPUT_REPORT_ID, CMD_INFO, 0x37, 0x00, mode]);
        (r[17], r[18], r[20]) = (charging, level, linked);
        r
    }

    #[test]
    fn requests_are_64_bytes_with_the_report_id_first() {
        assert_eq!(request(CMD_INFO), report(&[0x0B, 0x13]));
        assert_eq!(request(CMD_SLEEP), report(&[0x0B, 0x14]));
    }

    #[test]
    fn replies_read_on_an_aj200p_nl_ai_mc_receiver() {
        // Issue 77: off the dock at 72%, then on the magnetic dock at 96%
        let off_dock = report(&[
            0x0A, 0x13, 0x37, 0x00, 0x00, 0xFE, 0xF6, 0x98, 0xCD, 0xE3, 0x85, 0x2B, 0x01, 0x2B, 0x01, 0x02, 0x01, 0x00,
            0x48, 0x00, 0x01,
        ]);
        assert_eq!(parse_info(&off_dock, false), Some(Battery { level: 72, charging: false }));
        let on_dock = report(&[
            0x0A, 0x13, 0x37, 0x00, 0x00, 0xFE, 0xF6, 0x98, 0xCD, 0xE3, 0x85, 0x2B, 0x01, 0x2B, 0x01, 0x02, 0x01, 0x01,
            0x60, 0x00, 0x01,
        ]);
        assert_eq!(parse_info(&on_dock, false), Some(Battery { level: 96, charging: true }));
        assert_eq!(parse_sleep(&report(&[0x0A, 0x14, 0x03, 0x00, 0x01])), Some(false));
        assert_eq!(parse_sleep(&report(&[0x0A, 0x14, 0x03, 0x00, 0x00, 0x01])), Some(true));
    }

    #[test]
    fn a_reply_read_on_an_aj200_ai_mc_cable() {
        // OpenMouse issue 331: full on the cable
        let r = report(&[
            0x0A, 0x13, 0x37, 0x00, 0x03, 0xFE, 0xF1, 0xF0, 0x0F, 0x8A, 0xBB, 0x22, 0x01, 0x22, 0x01, 0x02, 0x01, 0x01,
            0x64, 0x00,
        ]);
        assert_eq!(parse_info(&r, true), Some(Battery { level: 100, charging: true }));
    }

    #[test]
    fn a_receiver_that_does_not_reach_its_mouse_has_no_level() {
        assert_eq!(parse_info(&info(0, 0, 80, 0), false), None);
        // The cable needs no link
        assert_eq!(parse_info(&info(2, 0, 80, 0), true), Some(Battery { level: 80, charging: false }));
    }

    #[test]
    fn replies_that_are_not_a_level() {
        assert_eq!(parse_info(&info(0, 0, 101, 1), false), None);
        assert_eq!(parse_info(&info(0, 0, 0, 1), false), None);
        assert_eq!(parse_info(&info(2, 1, 0, 0), true), Some(Battery { level: 0, charging: true }));
        let mut failed = info(0, 0, 50, 1);
        failed[3] = 1;
        assert_eq!(parse_info(&failed, false), None);
        let mut other = info(0, 0, 50, 1);
        other[1] = 0x17;
        assert_eq!(parse_info(&other, false), None);
        assert_eq!(parse_info(&[0x0A, 0x13, 0x37, 0x00], true), None);
        assert_eq!(parse_sleep(&[0x0A, 0x14, 0x03]), None);
    }

    #[test]
    fn events_that_ask_for_a_poll() {
        for event in [EVENT_BATTERY, EVENT_SLEEP, EVENT_LINK] {
            assert!(is_push_event(&report(&[0x0A, 0x12, 0x03, event])));
        }
        // A DPI change, a reply, a short report
        assert!(!is_push_event(&report(&[0x0A, 0x12, 0x03, 0xC1])));
        assert!(!is_push_event(&info(0, 1, 96, 1)));
        assert!(!is_push_event(&[0x0A, 0x12, 0x03, 0xC4]));
    }

    #[test]
    fn a_cable_and_its_receivers_are_one_mouse() {
        let (receiver, on_cable) = model(0xED00).unwrap();
        assert_eq!((receiver.name, on_cable), ("AJAZZ AJ200P NL AI MC", false));
        let (cable, on_cable) = model(0xED06).unwrap();
        assert!(on_cable);
        assert_eq!(id(receiver), id(cable));
        assert_eq!(id(model(0xFC1C).unwrap().0), id(model(0xED1B).unwrap().0));
        // The K203 keyboard shares the vendor ID and the collection
        assert!(model(0xED20).is_none());
    }

    #[test]
    fn every_id_belongs_to_one_mouse() {
        let mut seen = HashSet::new();
        for m in MODELS {
            for pid in std::iter::once(m.cable).chain(m.receivers.iter().copied()) {
                assert!(seen.insert(pid), "{pid:04x} twice");
            }
        }
        // The web driver lists 60 IDs of mice
        assert_eq!(seen.len(), 60);
    }
}
