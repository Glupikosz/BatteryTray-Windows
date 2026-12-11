//! Fork: notices about a device's second battery - the spare charging in the Arctis Pro Wireless's base station.
//! "Swap the battery" once when the headset drops to its reminder level while the spare is full, and "spare charged"
//! when the spare in the slot reaches 100%. Kept in a file of its own, so that the fork's changes to the app's own
//! files stay small when a new release of the original is merged.

use crate::reading::DeviceReading;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// The Arctis Pro Wireless's base station: its settings in the tray menu, as HeadsetControl sends them
/// (lib/devices/steelseries_arctis_pro_wireless.hpp): sidetone 39 AA <0-9>, the headset's auto-off 3C AA <minutes /
/// 10>, then 90 AA to keep them. On Windows a 00 goes in front (the base has no report IDs). The base can't say what
/// they are, so the menu shows what was last set from here.
pub const STATION_ID: &str = "headset:arctis-pro-wireless";
#[cfg(windows)]
const STATION_PID: u16 = 0x1290;
/// Menu items: sidetone levels at SIDETONE + 0..=9, auto-off choices at AUTO_OFF + their index in AUTO_OFF_MINUTES
pub const MENU_SIDETONE: u32 = 0x7100;
pub const MENU_AUTO_OFF: u32 = 0x7200;
pub const AUTO_OFF_MINUTES: [u8; 7] = [0, 10, 20, 30, 60, 90, 120];
/// No value known
const UNKNOWN: u8 = 0xFF;

static STATION_PRESENT: AtomicBool = AtomicBool::new(false);
static SIDETONE: AtomicU8 = AtomicU8::new(UNKNOWN);
static AUTO_OFF: AtomicU8 = AtomicU8::new(UNKNOWN);

/// What the menu needs to know: whether the base is plugged in, and the values last set (settings.json).
pub fn station_state(present: bool, sidetone: Option<u8>, auto_off: Option<u8>) {
    STATION_PRESENT.store(present, Ordering::Relaxed);
    SIDETONE.store(sidetone.unwrap_or(UNKNOWN), Ordering::Relaxed);
    AUTO_OFF.store(auto_off.unwrap_or(UNKNOWN), Ordering::Relaxed);
}

/// A menu choice of the base's: (sidetone, auto-off minutes), one of them set.
pub fn station_choice(id: u32) -> Option<(Option<u8>, Option<u8>)> {
    if (MENU_SIDETONE..=MENU_SIDETONE + 9).contains(&id) {
        return Some((Some((id - MENU_SIDETONE) as u8), None));
    }
    let at = id.checked_sub(MENU_AUTO_OFF)? as usize;
    AUTO_OFF_MINUTES.get(at).map(|&m| (None, Some(m)))
}

/// Sends a setting to the base and keeps it there. False when no base answered the write.
#[cfg(windows)]
pub fn station_send(sidetone: Option<u8>, auto_off: Option<u8>) -> bool {
    use crate::hid;
    let infos = hid::enumerate(|v, p| v == 0x1038 && p == STATION_PID);
    let Some(info) = infos.iter().find(|i| i.interface_number() == 0 && i.usage_page == 0xFF00 && i.output_length > 0)
    else {
        crate::log::write("base station: not found");
        return false;
    };
    let Ok(device) = hid::HidDevice::open(info) else {
        crate::log::write("base station: couldn't be opened");
        return false;
    };
    let mut sent = true;
    let mut write = |report: &[u8]| {
        let ok = device.write(report, 500).unwrap_or(false);
        crate::log::write(&format!("base station: > {report:02x?} {}", if ok { "sent" } else { "not sent" }));
        sent &= ok;
        std::thread::sleep(std::time::Duration::from_millis(40));
    };
    if let Some(level) = sidetone {
        write(&[0x00, 0x39, 0xAA, level.min(9)]);
    }
    if let Some(minutes) = auto_off {
        write(&[0x00, 0x3C, 0xAA, minutes / 10]);
    }
    write(&[0x00, 0x90, 0xAA]);
    sent
}

/// The base's submenu in the tray menu, when the base is plugged in.
#[cfg(windows)]
pub fn station_menu(menu: windows::Win32::UI::WindowsAndMessaging::HMENU) {
    use crate::loc::{t, tf};
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, MF_CHECKED, MF_POPUP, MF_STRING};
    if !STATION_PRESENT.load(Ordering::Relaxed) {
        return;
    }
    unsafe {
        let item = |menu, flags, id: usize, text: &str| {
            let text = crate::win::wide(text);
            let _ = AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr()));
        };
        let (Ok(station), Ok(sidetone), Ok(auto_off)) = (CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu())
        else {
            return;
        };
        let now = SIDETONE.load(Ordering::Relaxed);
        for level in 0..=9u8 {
            let text = if level == 0 { t("fork.station.off") } else { level.to_string() };
            let check = if now == level { MF_CHECKED } else { MF_STRING };
            item(sidetone, MF_STRING | check, (MENU_SIDETONE + level as u32) as usize, &text);
        }
        let now = AUTO_OFF.load(Ordering::Relaxed);
        for (i, &minutes) in AUTO_OFF_MINUTES.iter().enumerate() {
            let text = if minutes == 0 { t("fork.station.never") } else { tf("fork.station.minutes", &[&minutes]) };
            let check = if now == minutes { MF_CHECKED } else { MF_STRING };
            item(auto_off, MF_STRING | check, (MENU_AUTO_OFF + i as u32) as usize, &text);
        }
        item(station, MF_POPUP, sidetone.0 as usize, &t("fork.station.sidetone"));
        item(station, MF_POPUP, auto_off.0 as usize, &t("fork.station.autooff"));
        item(menu, MF_POPUP, station.0 as usize, &t("fork.station"));
    }
}

/// A notice to show: its title and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    /// The spare's level at the last reading that had one
    spare: Option<i32>,
    /// "Swap" was said for the low the device is in now
    swap_told: bool,
}

#[derive(Default)]
pub struct SpareWatch {
    seen: HashMap<String, Seen>,
}

impl SpareWatch {
    /// The notices the new readings call for. `low`: the device's reminder level.
    pub fn check<'a>(
        &mut self,
        readings: impl IntoIterator<Item = (&'a str, &'a DeviceReading)>,
        low: impl Fn(&str) -> i32,
        texts: &dyn Fn(&str, &[&dyn std::fmt::Display]) -> String,
    ) -> Vec<Notice> {
        let mut notices = Vec::new();
        for (name, r) in readings {
            if !r.online {
                continue;
            }
            let seen = self.seen.entry(r.id.clone()).or_default();
            // The spare charged: it was read below 100 and now is full
            if let (Some(before), Some(100)) = (seen.spare, r.spare) {
                if before < 100 {
                    notices.push(Notice {
                        title: texts("fork.spare.charged.title", &[]),
                        text: texts("fork.spare.charged.text", &[&name]),
                    });
                }
            }
            if r.spare.is_some() {
                seen.spare = r.spare;
            } else if r.level.is_some() {
                // Read, and the slot is empty: a battery put in later starts a new count
                seen.spare = None;
            }
            // Swap: once per low, while the headset runs on its battery and the spare is full
            match r.level {
                Some(level) if level <= low(&r.id) && !r.charging => {
                    if !seen.swap_told && r.spare == Some(100) {
                        seen.swap_told = true;
                        notices.push(Notice {
                            title: texts("fork.swap.title", &[]),
                            text: texts("fork.swap.text", &[&name, &level]),
                        });
                    }
                }
                Some(_) => seen.swap_told = false,
                None => {}
            }
        }
        notices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(level: i32, spare: Option<i32>) -> DeviceReading {
        DeviceReading {
            id: "headset:arctis-pro-wireless".into(),
            online: true,
            level: Some(level),
            spare,
            ..Default::default()
        }
    }

    fn texts(key: &str, args: &[&dyn std::fmt::Display]) -> String {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        format!("{key}({})", args.join(","))
    }

    fn run(watch: &mut SpareWatch, r: &DeviceReading) -> Vec<String> {
        watch.check([("Arctis", r)], |_| 20, &texts).into_iter().map(|n| n.text).collect::<Vec<_>>()
    }

    #[test]
    fn swap_is_said_once_per_low_and_only_with_a_full_spare() {
        let mut w = SpareWatch::default();
        assert!(run(&mut w, &reading(50, Some(100))).is_empty());
        assert!(run(&mut w, &reading(20, Some(75))).is_empty(), "the spare isn't full");
        assert_eq!(
            run(&mut w, &reading(20, Some(100))),
            ["fork.spare.charged.text(Arctis)", "fork.swap.text(Arctis,20)"]
        );
        assert!(run(&mut w, &reading(0, Some(100))).is_empty(), "said already");
        // Swapped: a full headset, the low battery now in the slot
        assert!(run(&mut w, &reading(100, None)).is_empty());
        assert!(run(&mut w, &reading(100, Some(25))).is_empty());
        assert!(run(&mut w, &reading(15, Some(100))).len() == 2, "charged, and low again: swap again");
    }

    #[test]
    fn the_spare_charged_is_said_when_it_reaches_100() {
        let mut w = SpareWatch::default();
        assert!(run(&mut w, &reading(80, Some(100))).is_empty(), "full from the start: nothing new");
        assert!(run(&mut w, &reading(80, None)).is_empty(), "taken out");
        assert!(run(&mut w, &reading(80, Some(50))).is_empty());
        assert!(run(&mut w, &reading(80, Some(75))).is_empty());
        assert_eq!(run(&mut w, &reading(80, Some(100))), ["fork.spare.charged.text(Arctis)"]);
        assert!(run(&mut w, &reading(80, Some(100))).is_empty());
    }
}
