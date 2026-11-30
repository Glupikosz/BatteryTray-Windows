//! Devices as the app shows them and the order the list has them in, and the decisions made from them: a finished
//! charge to announce, low battery reminders due, and devices that have just connected (Windows' flyout).

use crate::reading::{DeviceKind, DeviceReading};
use crate::settings::AppSettings;
use chrono::{DateTime, Local};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// A device as the UI shows it: what the provider reports now, plus the last level we ever saw.
#[derive(Clone, Debug)]
pub struct DeviceRow {
    pub id: String,
    pub current: Option<DeviceReading>,
    pub last: Option<DeviceReading>,
    pub name: String,
}

impl DeviceRow {
    pub fn any(&self) -> &DeviceReading {
        self.current.as_ref().or(self.last.as_ref()).expect("a row has a current or a last reading")
    }

    pub fn kind(&self) -> DeviceKind {
        self.any().kind
    }

    pub fn online(&self) -> bool {
        self.current.as_ref().is_some_and(|c| c.online)
    }
}

/// Every device known: what the providers report now, plus devices only remembered from before; by kind, then name.
pub fn rows(
    current: Vec<DeviceReading>,
    remembered: &[(String, Option<DeviceReading>)],
    settings: &AppSettings,
) -> Vec<DeviceRow> {
    let mut rows: Vec<DeviceRow> = Vec::new();
    for r in current {
        match rows.iter_mut().find(|row| row.id == r.id) {
            Some(row) => row.current = Some(r),
            None => rows.push(DeviceRow { id: r.id.clone(), current: Some(r), last: None, name: String::new() }),
        }
    }
    for (id, last) in remembered {
        match rows.iter_mut().find(|row| &row.id == id) {
            Some(row) => row.last = last.clone(),
            None if last.is_some() => {
                rows.push(DeviceRow { id: id.clone(), current: None, last: last.clone(), name: String::new() })
            }
            None => {}
        }
    }
    for row in &mut rows {
        row.name = settings.display_name(&row.id, &row.any().name);
    }
    rows.sort_by_key(|r| (r.kind() as u8, r.name.to_lowercase()));
    rows
}

/// The rows in the order of the list, which the overlay and the tray's tooltip follow: the pinned devices first, and
/// each of the two groups in the order the user put its devices in. A device without a place there comes after those
/// that have one, by kind, then name - which is every device until the first pin or drag.
pub fn list_order<'a>(rows: &'a [DeviceRow], settings: &AppSettings) -> Vec<&'a DeviceRow> {
    let mut ordered: Vec<&DeviceRow> = rows.iter().collect();
    ordered.sort_by_cached_key(|r| {
        let place = settings.device_order.iter().position(|id| *id == r.id).unwrap_or(usize::MAX);
        // The id last: two devices of one kind and name keep their order from one poll to the next
        (!settings.is_pinned(&r.id), place, r.kind() as u8, r.name.to_lowercase(), r.id.clone())
    });
    ordered
}

/// The part of the list a device is shown in. A drag stays within one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// A card at the top, connected or not.
    Pinned,
    /// A card: on the air.
    Connected,
    /// A row under "Not connected".
    Offline,
    /// A row under "Hidden", whatever else is true of the device.
    Hidden,
}

/// Where the list shows a device.
pub fn block(row: &DeviceRow, settings: &AppSettings) -> Block {
    let device = settings.device(&row.id);
    if device.hidden {
        Block::Hidden
    } else if device.pinned {
        Block::Pinned
    } else if row.online() {
        Block::Connected
    } else {
        Block::Offline
    }
}

/// Gives every device a place in the user's order, if it has none yet: after the last one, which is where the list
/// has it already. So the first pin or drag keeps the order it finds. True when a device was added.
fn adopt(settings: &mut AppSettings, rows: &[DeviceRow]) -> bool {
    let new: Vec<String> = list_order(rows, settings)
        .into_iter()
        .filter(|r| !settings.device_order.contains(&r.id))
        .map(|r| r.id.clone())
        .collect();
    settings.device_order.extend_from_slice(&new);
    !new.is_empty()
}

/// Once the user has put the list in order, a device seen for the first time gets its place for good: the end of its
/// block. True when there was such a device, and the settings are worth saving.
pub fn adopt_new(settings: &mut AppSettings, rows: &[DeviceRow]) -> bool {
    !settings.device_order.is_empty() && adopt(settings, rows)
}

/// Pins a device, which makes it the last of the pinned ones, or unpins it, which makes it the first of the others.
/// True when that changed anything.
pub fn set_pinned(settings: &mut AppSettings, rows: &[DeviceRow], id: &str, pinned: bool) -> bool {
    if settings.is_pinned(id) == pinned {
        return false;
    }
    adopt(settings, rows);
    settings.device_order.retain(|other| other != id);
    // The pinned devices are shown in the order they are named in, wherever the others stand between them, and so are
    // the others: the end of the whole order is the end of the pinned ones, and its start the start of the rest
    if pinned {
        settings.device_order.push(id.to_string());
    } else {
        settings.device_order.insert(0, id.to_string());
    }
    settings.device_mut(id).pinned = pinned;
    true
}

/// Moves a device to the place of another one in its block, which makes room: dragged down it lands right below that
/// one, dragged up right above it. No other device changes its place among the rest, in this block or in any other.
/// Refused (false) unless the list shows the two in the same block, and for hidden ones: a drag never leaves its
/// block.
pub fn move_onto(settings: &mut AppSettings, rows: &[DeviceRow], id: &str, onto: &str) -> bool {
    let block_of = |id: &str| rows.iter().find(|r| r.id == id).map(|r| block(r, settings));
    let (Some(own), Some(other)) = (block_of(id), block_of(onto)) else { return false };
    if id == onto || own != other || own == Block::Hidden {
        return false;
    }
    adopt(settings, rows);
    let order = &mut settings.device_order;
    let place = |order: &[String], id: &str| order.iter().position(|other| other == id);
    if let (Some(from), Some(to)) = (place(order, id), place(order, onto)) {
        // Taken out first, the device goes in at the index the other one had. If the other one stood further down,
        // it has moved up by one meanwhile and the device lands right below it; if further up, right above it
        let moved = order.remove(from);
        order.insert(to, moved);
    }
    true
}

/// Spots the moment a charge finishes: a device that was charging reports itself full with the charger still in.
/// Only devices that say so count - many report nothing new until the cable comes out. One announcement per charge:
/// chargers top a full battery up now and then, which must not repeat it.
#[derive(Default)]
pub struct ChargeDoneWatcher {
    was_charging: HashMap<String, bool>,
    announced: HashSet<String>,
}

impl ChargeDoneWatcher {
    const REARM_PERCENT: i32 = 90; // below this a new charge may be announced again

    /// The rows whose charge finished since the last call.
    pub fn finished<'a>(&mut self, rows: &'a [DeviceRow]) -> Vec<&'a DeviceRow> {
        let mut done = Vec::new();
        for row in rows {
            let Some(r) = &row.current else { continue };
            if !r.online {
                // Turned off or out of range: whatever it does meanwhile wasn't seen
                self.was_charging.remove(&row.id);
                continue;
            }
            if r.level.is_some_and(|l| l <= Self::REARM_PERCENT) {
                self.announced.remove(&row.id);
            }
            let was = self.was_charging.insert(row.id.clone(), r.charging).unwrap_or(false);
            // Already full when first seen (e.g. the app started overnight) is no news
            if was && r.full_on_charger && self.announced.insert(row.id.clone()) {
                done.push(row);
            }
        }
        done
    }
}

/// Spots devices that come on the air: switched on, connected over Bluetooth, a receiver plugged in, a mouse woken
/// after a break. Windows shows them in a flyout for a few seconds (connect_view.rs).
///
/// What is on the air when the app starts, or right after the computer wakes, is where things stand, not news: all
/// of it would "connect" at once. A device that drops out for less than `AWAY` (out of range for a moment, a mouse
/// asleep between two clicks) comes back unannounced. Away is counted from the last look a device was seen on the air
/// at (before a sleep, the last look before it), or, for one not seen on the air since the app started, from its last
/// level before then (state.json, as the first look at the device off found it: once it is back the monitor has
/// written over it). So a device that was on the air just before an update restarted the app is no news either, and
/// one never seen before is.
///
/// Every device is watched whatever the settings say; the app decides at the announcement whether to show it, so a
/// switch turned on later finds nothing stale. Away times are on the wall clock, which goes on while the computer
/// sleeps; the short waits are on `Instant`.
#[derive(Default)]
pub struct ConnectWatcher {
    /// On the air at the last look
    online: HashSet<String>,
    /// Since when each device not on the air has been away, as far as is known; none for one never seen
    gone_since: HashMap<String, DateTime<Local>>,
    /// Nothing is news until then: the computer has just woken
    quiet_until: Option<Instant>,
    /// Came on the air and not announced yet
    pending: Vec<Pending>,
    /// The wall clock at the last look: a long gap is a sleep nobody announced
    last_look: Option<DateTime<Local>>,
    /// The start was over at the last look already
    was_settled: bool,
}

/// A device that came on the air and waits for its flyout: when it was seen, and since when it had been away.
struct Pending {
    id: String,
    seen: Instant,
    since: Option<DateTime<Local>>,
}

impl ConnectWatcher {
    /// Gone for at least this long, a device that comes back is announced
    pub const AWAY: Duration = Duration::from_secs(5 * 60);
    /// Devices that come within this much of the first one share its flyout
    pub const GROUP: Duration = Duration::from_secs(2);
    /// How long a device's level may take after the device itself: a Bluetooth headset's, a mouse a receiver has just
    /// woken (the monitor's second early poll comes about 5 s after the first, monitor::AFTER_A_CHANGE)
    pub const LEVEL_WAIT: Duration = Duration::from_secs(6);
    /// After the computer wakes, devices find their way back by themselves for this long: a Bluetooth headset, the
    /// providers that poll every minute
    pub const QUIET_AFTER_RESUME: Duration = Duration::from_secs(60);
    /// The app looks at least every 30 s (the UPS provider polls that often whatever it finds); a gap this long on
    /// the wall clock means the computer was asleep
    const SLEPT_AFTER: Duration = Duration::from_secs(3 * 60);

    /// After every poll. `settled`: every provider has reported at least once since the app started (until then a
    /// device not reported yet looks the same as one that is off).
    pub fn observe(&mut self, rows: &[DeviceRow], settled: bool, now: Instant, wall: DateTime<Local>) {
        let previous = self.last_look.replace(wall);
        if previous.is_some_and(|last| (wall - last).to_std().is_ok_and(|gap| gap > Self::SLEPT_AFTER)) {
            self.resumed(now);
        }
        // The look at which the start is over is still the start: the devices of the last provider to report are
        // first seen in it, and they were there all along
        let quiet = !(settled && self.was_settled) || self.quiet_until.is_some_and(|until| now < until);
        self.was_settled = settled;
        let on: HashSet<String> = rows.iter().filter(|r| r.online()).map(|r| r.id.clone()).collect();
        // Gone since this look: last seen on the air at the one before
        let last_seen = previous.unwrap_or(wall);
        for id in self.online.difference(&on) {
            self.gone_since.entry(id.clone()).or_insert(last_seen);
        }
        // Gone again before its flyout came: away as long as before, not from this moment
        let (kept, dropped): (Vec<Pending>, Vec<Pending>) =
            std::mem::take(&mut self.pending).into_iter().partition(|p| !quiet && on.contains(&p.id));
        self.pending = kept;
        for p in dropped.into_iter().filter(|p| !on.contains(&p.id)) {
            match p.since {
                Some(since) => self.gone_since.insert(p.id, since),
                None => self.gone_since.remove(&p.id),
            };
        }
        // Not seen on the air since the start: away since its last level before it
        for row in rows.iter().filter(|r| !on.contains(&r.id)) {
            if let Some(last) = &row.last {
                self.gone_since.entry(row.id.clone()).or_insert(last.time);
            }
        }
        for row in rows.iter().filter(|r| on.contains(&r.id) && !self.online.contains(&r.id)) {
            let since = self.gone_since.remove(&row.id);
            let away = since.is_none_or(|since| (wall - since).to_std().unwrap_or_default() >= Self::AWAY);
            if !quiet && away && !self.pending.iter().any(|p| p.id == row.id) {
                self.pending.push(Pending { id: row.id.clone(), seen: now, since });
            }
        }
        self.online = on;
    }

    /// The computer has woken (the system says so, or the wall clock jumped between two looks).
    pub fn resumed(&mut self, now: Instant) {
        self.quiet_until = Some(now + Self::QUIET_AFTER_RESUME);
        self.pending.clear();
    }

    /// The devices of one flyout, in the order they came, once `GROUP` has passed since the first of them and each
    /// has its level or has waited `LEVEL_WAIT` for it; empty while they wait.
    pub fn ready(&mut self, rows: &[DeviceRow], now: Instant) -> Vec<String> {
        let Some(first) = self.pending.iter().map(|p| p.seen).min() else { return Vec::new() };
        if now < first + Self::GROUP {
            return Vec::new();
        }
        let has_level =
            |id: &str| rows.iter().any(|r| r.id == id && r.current.as_ref().is_some_and(|c| c.level.is_some()));
        if self.pending.iter().all(|p| has_level(&p.id) || now >= p.seen + Self::LEVEL_WAIT) {
            self.pending.drain(..).map(|p| p.id).collect()
        } else {
            Vec::new()
        }
    }

    /// When `ready` may have devices without anything new reported: for a timer. None while nothing waits.
    pub fn next_check(&self, now: Instant) -> Option<Instant> {
        let first = self.pending.iter().map(|p| p.seen).min()?;
        let grouped = first + Self::GROUP;
        if now < grouped {
            return Some(grouped);
        }
        self.pending.iter().map(|p| p.seen + Self::LEVEL_WAIT).max().map(|waited| waited.max(grouped))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertItem {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub level: i32,
    pub critical: bool,
}

#[derive(Default)]
struct AlertState {
    snoozed_until: Option<Instant>,
    muted: bool,
    critical_seen: bool,
}

/// Decides which devices need a low battery reminder right now. Each device alerts at its own level when one is set,
/// and at the global one otherwise. A reminder stays due until the user snoozes it (it comes back after the repeat
/// interval) or mutes it (quiet until the device is charged). Reaching the critical level breaks through a snooze or
/// mute once. Charging, or a level clearly above the threshold, re-arms everything.
#[derive(Default)]
pub struct AlertManager {
    states: HashMap<String, AlertState>,
}

impl AlertManager {
    const REARM_MARGIN: i32 = 5;

    pub fn due(&mut self, rows: &[DeviceRow], settings: &AppSettings, now: Instant) -> Vec<AlertItem> {
        let mut due = Vec::new();
        for row in rows {
            let Some(r) = &row.current else { continue }; // provider lost the device: keep its state as is
            let ds = settings.device(&row.id);
            let low = settings.low_for(&row.id);
            if ds.hidden || !ds.alerts || r.charging || r.level.is_some_and(|l| l > low + Self::REARM_MARGIN) {
                self.states.remove(&row.id);
                continue;
            }
            let Some(level) = r.level.filter(|&l| r.online && l <= low) else { continue };

            let st = self.states.entry(row.id.clone()).or_default();
            let critical = level <= settings.critical_for(&row.id);
            if critical && !st.critical_seen {
                st.critical_seen = true;
                st.muted = false;
                st.snoozed_until = None;
            }
            if st.muted || st.snoozed_until.is_some_and(|until| now < until) {
                continue;
            }
            due.push(AlertItem { id: row.id.clone(), name: row.name.clone(), kind: row.kind(), level, critical });
        }
        due
    }

    pub fn snooze(&mut self, ids: &[String], duration: Duration) {
        for id in ids {
            self.states.entry(id.clone()).or_default().snoozed_until = Some(Instant::now() + duration);
        }
    }

    pub fn mute_until_charged(&mut self, ids: &[String]) {
        for id in ids {
            self.states.entry(id.clone()).or_default().muted = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(level: i32, charging: bool, full: bool) -> DeviceRow {
        let r = DeviceReading {
            online: true,
            level: Some(level),
            charging,
            full_on_charger: full,
            ..DeviceReading::new("m", "Mouse", DeviceKind::Mouse, "2.4 GHz")
        };
        DeviceRow { id: "m".into(), current: Some(r), last: None, name: "Mouse".into() }
    }

    fn device(id: &str, kind: DeviceKind, name: &str, online: bool) -> DeviceReading {
        DeviceReading { online, ..DeviceReading::new(id, name, kind, "test") }
    }

    /// A headset, a mouse and a keyboard on the air, a second keyboard and a gamepad that are off: by kind and name
    /// that is headset, mouse, old, keys, pad.
    fn devices() -> Vec<DeviceReading> {
        vec![
            device("pad", DeviceKind::Gamepad, "Xbox", false),
            device("keys", DeviceKind::Keyboard, "Rainy 75", true),
            device("old", DeviceKind::Keyboard, "MX Keys", false),
            device("mouse", DeviceKind::Mouse, "Attack Shark R3", true),
            device("headset", DeviceKind::Headset, "Barracuda X", true),
        ]
    }

    /// The whole list, top to bottom.
    fn list(devices: &[DeviceReading], settings: &AppSettings) -> Vec<String> {
        list_order(&rows(devices.to_vec(), &[], settings), settings).iter().map(|r| r.id.clone()).collect()
    }

    /// What the list shows in one block, top to bottom.
    fn shown(devices: &[DeviceReading], settings: &AppSettings, in_block: Block) -> Vec<String> {
        let rows = rows(devices.to_vec(), &[], settings);
        list_order(&rows, settings).iter().filter(|r| block(r, settings) == in_block).map(|r| r.id.clone()).collect()
    }

    fn pin(settings: &mut AppSettings, devices: &[DeviceReading], id: &str, pinned: bool) -> bool {
        set_pinned(settings, &rows(devices.to_vec(), &[], settings), id, pinned)
    }

    fn drag(settings: &mut AppSettings, devices: &[DeviceReading], id: &str, onto: &str) -> bool {
        move_onto(settings, &rows(devices.to_vec(), &[], settings), id, onto)
    }

    /// What the app does after every poll.
    fn poll(settings: &mut AppSettings, devices: &[DeviceReading]) -> bool {
        adopt_new(settings, &rows(devices.to_vec(), &[], settings))
    }

    #[test]
    fn the_list_goes_by_kind_then_name_until_the_user_orders_it() {
        let mut settings = AppSettings::default();
        assert_eq!(list(&devices(), &settings), ["headset", "mouse", "old", "keys", "pad"]);
        // By the name the user gave, whatever its case
        settings.set_name("old", "Sofa keyboard");
        assert_eq!(list(&devices(), &settings), ["headset", "mouse", "keys", "old", "pad"]);
        assert!(settings.device_order.is_empty(), "nothing is kept for it");
    }

    #[test]
    fn two_devices_of_one_kind_and_name_go_by_id() {
        let twins =
            [device("ry:b", DeviceKind::Mouse, "Mouse", true), device("ry:a", DeviceKind::Mouse, "mouse", true)];
        let mut settings = AppSettings::default();
        assert_eq!(list(&twins, &settings), ["ry:a", "ry:b"]);
        let swapped = [twins[1].clone(), twins[0].clone()];
        assert_eq!(list(&swapped, &settings), ["ry:a", "ry:b"], "whichever the providers report first");
        // And that is the order the first pin keeps, not the one the readings came in
        let all = [twins[0].clone(), twins[1].clone(), device("pad", DeviceKind::Gamepad, "Xbox", true)];
        pin(&mut settings, &all, "pad", true);
        assert_eq!(list(&all, &settings), ["pad", "ry:a", "ry:b"]);
    }

    #[test]
    fn a_device_is_shown_in_one_block() {
        let devices = devices();
        let mut settings = AppSettings::default();
        pin(&mut settings, &devices, "pad", true);
        settings.device_mut("old").hidden = true;
        assert_eq!(shown(&devices, &settings, Block::Pinned), ["pad"], "pinned while off: still at the top");
        assert_eq!(shown(&devices, &settings, Block::Connected), ["headset", "mouse", "keys"]);
        assert!(shown(&devices, &settings, Block::Offline).is_empty());
        assert_eq!(shown(&devices, &settings, Block::Hidden), ["old"]);
        // A hidden device is under "Hidden" and nowhere else, pinned or not
        settings.device_mut("pad").hidden = true;
        assert!(shown(&devices, &settings, Block::Pinned).is_empty());
        assert_eq!(shown(&devices, &settings, Block::Hidden), ["pad", "old"]);
    }

    #[test]
    fn the_first_pin_keeps_the_order_it_finds() {
        let devices = devices();
        let mut settings = AppSettings::default();
        assert!(pin(&mut settings, &devices, "pad", true));
        assert_eq!(list(&devices, &settings), ["pad", "headset", "mouse", "old", "keys"]);
        // From here on a name moves nothing: by name this keyboard would now come after the other one
        settings.set_name("old", "Sofa keyboard");
        assert_eq!(list(&devices, &settings), ["pad", "headset", "mouse", "old", "keys"]);
        let pinned = settings.clone();
        assert!(!pin(&mut settings, &devices, "pad", true), "pinned already");
        assert!(!pin(&mut settings, &devices, "keys", false), "not pinned anyway");
        assert_eq!(settings, pinned);
    }

    #[test]
    fn a_pinned_device_goes_last_of_the_pinned_and_an_unpinned_one_first_of_the_rest() {
        let devices = devices();
        let mut settings = AppSettings::default();
        pin(&mut settings, &devices, "pad", true);
        pin(&mut settings, &devices, "headset", true);
        assert_eq!(shown(&devices, &settings, Block::Pinned), ["pad", "headset"]);
        assert_eq!(shown(&devices, &settings, Block::Connected), ["mouse", "keys"]);
        assert_eq!(shown(&devices, &settings, Block::Offline), ["old"]);
        // Unpinned: the first of its block, on the air or not
        pin(&mut settings, &devices, "pad", false);
        assert_eq!(shown(&devices, &settings, Block::Offline), ["pad", "old"]);
        pin(&mut settings, &devices, "headset", false);
        assert_eq!(shown(&devices, &settings, Block::Connected), ["headset", "mouse", "keys"]);
        assert!(shown(&devices, &settings, Block::Pinned).is_empty());
    }

    #[test]
    fn a_drag_moves_one_device_within_its_block() {
        let devices = devices();
        let mut settings = AppSettings::default();
        // Dragged up: above the one it is dropped on
        assert!(drag(&mut settings, &devices, "keys", "headset"));
        assert_eq!(shown(&devices, &settings, Block::Connected), ["keys", "headset", "mouse"]);
        assert_eq!(shown(&devices, &settings, Block::Offline), ["old", "pad"], "the other block is as it was");
        // Dragged down: below it
        assert!(drag(&mut settings, &devices, "keys", "mouse"));
        assert_eq!(shown(&devices, &settings, Block::Connected), ["headset", "mouse", "keys"]);
        assert!(drag(&mut settings, &devices, "old", "pad"));
        assert_eq!(shown(&devices, &settings, Block::Offline), ["pad", "old"]);
        assert_eq!(shown(&devices, &settings, Block::Connected), ["headset", "mouse", "keys"]);
        // The pinned ones among themselves, connected or not
        pin(&mut settings, &devices, "pad", true);
        pin(&mut settings, &devices, "mouse", true);
        assert!(drag(&mut settings, &devices, "mouse", "pad"));
        assert_eq!(shown(&devices, &settings, Block::Pinned), ["mouse", "pad"]);
        assert_eq!(shown(&devices, &settings, Block::Connected), ["headset", "keys"]);
    }

    #[test]
    fn a_drag_passes_no_more_devices_than_it_has_to() {
        // a, c and e are on the air, b and d between them are off
        let mut devices: Vec<DeviceReading> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|id| device(id, DeviceKind::Mouse, id, *id != "b" && *id != "d"))
            .collect();
        let mut settings = AppSettings::default();
        assert!(drag(&mut settings, &devices, "e", "c"));
        // e went over d only because d stood between it and c; b, further up, is still above it
        assert_eq!(settings.device_order, ["a", "b", "e", "c", "d"]);
        assert!(drag(&mut settings, &devices, "a", "e"));
        assert_eq!(settings.device_order, ["b", "e", "a", "c", "d"]);
        // Which shows once they are all on the air
        for d in &mut devices {
            d.online = true;
        }
        assert_eq!(shown(&devices, &settings, Block::Connected), ["b", "e", "a", "c", "d"]);
    }

    #[test]
    fn a_drag_never_leaves_its_block() {
        let devices = devices();
        let mut settings = AppSettings::default();
        pin(&mut settings, &devices, "mouse", true);
        settings.device_mut("keys").hidden = true;
        settings.device_mut("pad").hidden = true;
        let before = settings.clone();
        for (id, onto) in [
            ("headset", "old"),     // on the air onto one that is off
            ("old", "headset"),     // and the other way round
            ("headset", "mouse"),   // onto a pinned one
            ("mouse", "headset"),   // a pinned one out of its block
            ("keys", "headset"),    // a hidden one
            ("headset", "keys"),    // onto a hidden one
            ("keys", "pad"),        // under "Hidden" nothing is dragged at all
            ("headset", "headset"), // onto itself
            ("headset", "gone"),    // onto a device the list doesn't have
            ("gone", "headset"),
        ] {
            assert!(!drag(&mut settings, &devices, id, onto), "{id} onto {onto}");
        }
        assert_eq!(settings, before);
        // A drag that is refused is no reason to stop going by kind and name
        let mut untouched = AppSettings::default();
        assert!(!drag(&mut untouched, &devices, "headset", "old"));
        assert_eq!(untouched, AppSettings::default());
    }

    #[test]
    fn a_device_seen_for_the_first_time_goes_last_in_its_block() {
        let mut devices = devices();
        let mut settings = AppSettings::default();
        // Nothing ordered yet: it goes where its kind and name put it, and nothing is kept
        devices.push(device("new", DeviceKind::Headset, "Aaa", true));
        assert_eq!(shown(&devices, &settings, Block::Connected), ["new", "headset", "mouse", "keys"]);
        assert!(!poll(&mut settings, &devices));
        assert!(settings.device_order.is_empty());

        // Ordered by the user before it turns up: last, also before it is given its place for good
        devices.pop();
        drag(&mut settings, &devices, "keys", "headset");
        devices.push(device("new", DeviceKind::Headset, "Aaa", true));
        assert_eq!(shown(&devices, &settings, Block::Connected), ["keys", "headset", "mouse", "new"]);
        assert!(poll(&mut settings, &devices));
        assert!(!poll(&mut settings, &devices), "once");
        assert_eq!(settings.device_order.last().map(String::as_str), Some("new"));
        // The next one comes after it, though its name would put it first
        devices.push(device("newer", DeviceKind::Headset, "Aa", true));
        devices.push(device("off", DeviceKind::Headset, "A", false));
        assert!(poll(&mut settings, &devices));
        assert_eq!(shown(&devices, &settings, Block::Connected), ["keys", "headset", "mouse", "new", "newer"]);
        assert_eq!(shown(&devices, &settings, Block::Offline), ["old", "pad", "off"]);
    }

    #[test]
    fn a_device_keeps_its_place_while_it_is_hidden_off_or_gone() {
        let mut devices = devices();
        let mut settings = AppSettings::default();
        drag(&mut settings, &devices, "mouse", "headset");
        assert_eq!(shown(&devices, &settings, Block::Connected), ["mouse", "headset", "keys"]);

        settings.device_mut("headset").hidden = true;
        assert_eq!(shown(&devices, &settings, Block::Connected), ["mouse", "keys"]);
        settings.device_mut("headset").hidden = false;
        assert_eq!(shown(&devices, &settings, Block::Connected), ["mouse", "headset", "keys"]);

        // Off: among the rows under "Not connected" by the same order; back on the air, where it was
        devices.iter_mut().find(|d| d.id == "headset").unwrap().online = false;
        assert_eq!(shown(&devices, &settings, Block::Connected), ["mouse", "keys"]);
        assert_eq!(shown(&devices, &settings, Block::Offline), ["headset", "old", "pad"]);
        devices.iter_mut().find(|d| d.id == "headset").unwrap().online = true;

        // Gone (its dongle unplugged) while the others are moved, and back
        let without: Vec<DeviceReading> = devices.iter().filter(|d| d.id != "mouse").cloned().collect();
        assert!(drag(&mut settings, &without, "keys", "headset"));
        assert_eq!(shown(&without, &settings, Block::Connected), ["keys", "headset"]);
        assert!(!poll(&mut settings, &devices), "it is no new device");
        assert_eq!(shown(&devices, &settings, Block::Connected), ["mouse", "keys", "headset"]);
    }

    #[test]
    fn pins_set_in_the_file_by_hand_work_without_an_order() {
        let devices = devices();
        let mut settings = AppSettings::default();
        settings.device_mut("pad").pinned = true;
        settings.device_mut("keys").pinned = true;
        // Both halves by kind and name, and still no order to add a new device to
        assert_eq!(list(&devices, &settings), ["keys", "pad", "headset", "mouse", "old"]);
        assert!(!poll(&mut settings, &devices));
        // The first drag or pin keeps that picture
        assert!(drag(&mut settings, &devices, "pad", "keys"));
        assert_eq!(list(&devices, &settings), ["pad", "keys", "headset", "mouse", "old"]);
        assert!(pin(&mut settings, &devices, "headset", true));
        assert!(pin(&mut settings, &devices, "keys", false));
        assert_eq!(list(&devices, &settings), ["pad", "headset", "keys", "mouse", "old"]);
    }

    #[test]
    fn the_users_order_is_the_lists_alone() {
        // The reminder, which goes by the rows as they come, lists its devices as it always did
        let devices = devices();
        let mut settings = AppSettings::default();
        let by_kind_and_name: Vec<String> = rows(devices.clone(), &[], &settings).into_iter().map(|r| r.id).collect();
        pin(&mut settings, &devices, "pad", true);
        drag(&mut settings, &devices, "keys", "headset");
        assert_eq!(list(&devices, &settings), ["pad", "keys", "headset", "mouse", "old"]);
        let rows: Vec<String> = rows(devices, &[], &settings).into_iter().map(|r| r.id).collect();
        assert_eq!(rows, by_kind_and_name);
        assert_eq!(rows, ["headset", "mouse", "old", "keys", "pad"]);
    }

    /// A device as the watcher sees it: on the air or not, with a level or not, last seen with a level at `last`.
    fn seen(id: &str, online: bool, level: Option<i32>, last: Option<DateTime<Local>>) -> DeviceRow {
        let r = DeviceReading { online, level, ..DeviceReading::new(id, id, DeviceKind::Headset, "test") };
        let last = last.map(|time| DeviceReading { online: true, level: Some(50), time, ..r.clone() });
        DeviceRow { id: id.into(), current: Some(r), last, name: id.into() }
    }

    /// A watcher that has seen the start: `devices` on the air at the first look, every provider reported.
    fn started(devices: &[DeviceRow], t: Instant, wall: DateTime<Local>) -> ConnectWatcher {
        let mut w = ConnectWatcher::default();
        w.observe(devices, false, t, wall);
        w.observe(devices, true, t, wall);
        w
    }

    #[test]
    fn what_is_on_the_air_at_the_start_is_no_news() {
        let (t, wall) = (Instant::now(), Local::now());
        let mut w = ConnectWatcher::default();
        let on = [seen("a", true, Some(50), None)];
        // Before every provider has reported, nothing counts; afterwards what is on the air stays as it is
        w.observe(&on, false, t, wall);
        w.observe(&on, true, t, wall);
        let later = t + Duration::from_secs(10);
        assert!(w.ready(&on, later).is_empty());
        assert_eq!(w.next_check(later), None);
        // A device a slow provider reports only after that still came on the air during the start
        let mut w = ConnectWatcher::default();
        w.observe(&[seen("a", false, None, None)], false, t, wall);
        w.observe(&on, false, t + Duration::from_secs(1), wall);
        w.observe(&on, true, t + Duration::from_secs(2), wall);
        assert!(w.ready(&on, later).is_empty());
    }

    #[test]
    fn a_device_back_after_five_minutes_is_announced_and_one_back_sooner_is_not() {
        let (t, wall) = (Instant::now(), Local::now());
        let on = [seen("a", true, Some(50), None)];
        let off = [seen("a", false, None, None)];
        let mut w = started(&on, t, wall);
        w.observe(&off, true, t, wall);
        // Back a minute later: a moment out of range, nothing to say
        w.observe(&on, true, t, wall + chrono::Duration::minutes(1));
        assert!(w.ready(&on, t + Duration::from_secs(10)).is_empty());
        // Gone again; the away time runs from the last look it was on the air at, however often the app looks meanwhile
        w.observe(&off, true, t, wall + chrono::Duration::minutes(2));
        w.observe(&off, true, t, wall + chrono::Duration::minutes(3));
        w.observe(&off, true, t, wall + chrono::Duration::minutes(4) + chrono::Duration::seconds(30));
        w.observe(&off, true, t, wall + chrono::Duration::minutes(6));
        w.observe(&on, true, t, wall + chrono::Duration::minutes(7));
        // Its flyout waits for the others that may come with it
        assert!(w.ready(&on, t + Duration::from_secs(1)).is_empty());
        assert_eq!(w.next_check(t + Duration::from_secs(1)), Some(t + ConnectWatcher::GROUP));
        assert_eq!(w.ready(&on, t + ConnectWatcher::GROUP), ["a"]);
        assert!(w.ready(&on, t + Duration::from_secs(10)).is_empty(), "announced once");
        // Polls that change nothing change nothing
        w.observe(&on, true, t, wall + chrono::Duration::minutes(7));
        assert!(w.ready(&on, t + Duration::from_secs(20)).is_empty());
    }

    #[test]
    fn a_device_first_seen_counts_from_its_last_level_before_the_start() {
        let (t, wall) = (Instant::now(), Local::now());
        let minute_ago = Some(wall - chrono::Duration::minutes(1));
        let yesterday = Some(wall - chrono::Duration::days(1));
        // As the app starts: "a" was on the air a minute before (an update restarted the app), "b" yesterday; both
        // are off, remembered with their last levels
        let off = [seen("a", false, None, minute_ago), seen("b", false, None, yesterday)];
        let mut w = started(&off, t, wall);
        // They come on the air with a level: the monitor has written this very reading over the remembered one
        let on = [seen("a", true, Some(50), Some(wall)), seen("b", true, Some(40), Some(wall))];
        let later = wall + chrono::Duration::seconds(30);
        w.observe(&on, true, t, later);
        // "c" was never seen before
        let all = [on[0].clone(), on[1].clone(), seen("c", true, Some(30), Some(later))];
        w.observe(&all, true, t, later);
        assert_eq!(w.ready(&all, t + ConnectWatcher::GROUP), ["b", "c"]);
    }

    #[test]
    fn the_look_at_which_the_start_is_over_is_still_the_start() {
        let (t, wall) = (Instant::now(), Local::now());
        let mut w = ConnectWatcher::default();
        w.observe(&[], false, t, wall);
        // The last provider to report brings its device, online without a level, in the very look that settles
        let on = [seen("a", true, None, Some(wall - chrono::Duration::days(1)))];
        w.observe(&on, true, t, wall);
        assert!(w.ready(&on, t + ConnectWatcher::LEVEL_WAIT).is_empty());
        // Every provider reported before the app's first look: all of it is where things stand
        let mut w = ConnectWatcher::default();
        w.observe(&on, true, t, wall);
        assert!(w.ready(&on, t + ConnectWatcher::LEVEL_WAIT).is_empty());
    }

    #[test]
    fn a_night_asleep_counts_as_away() {
        let (t, wall) = (Instant::now(), Local::now());
        let on = [seen("a", true, Some(50), None)];
        let off = [seen("a", false, None, None)];
        let mut w = started(&on, t, wall);
        // The computer sleeps with the headset on; it wakes eight hours later and finds it off
        let woke = wall + chrono::Duration::hours(8);
        w.observe(&off, true, t + Duration::from_secs(1), woke);
        // Switched on two minutes after the wake, the quiet over: it was away all night
        let back = t + Duration::from_secs(2) + ConnectWatcher::QUIET_AFTER_RESUME;
        w.observe(&off, true, back - Duration::from_secs(1), woke + chrono::Duration::minutes(1));
        w.observe(&on, true, back, woke + chrono::Duration::minutes(2));
        assert_eq!(w.ready(&on, back + ConnectWatcher::GROUP), ["a"]);
    }

    #[test]
    fn a_device_gone_for_a_moment_before_its_flyout_keeps_its_time_away() {
        let (t, wall) = (Instant::now(), Local::now());
        let on = [seen("a", true, Some(50), None)];
        let off = [seen("a", false, None, None)];
        let mut w = started(&on, t, wall);
        w.observe(&off, true, t, wall);
        // Six minutes later (the app looking every three) it comes on without a level, drops out at the next poll and
        // is back at the one after
        w.observe(&off, true, t, wall + chrono::Duration::minutes(3));
        let six = wall + chrono::Duration::minutes(6);
        w.observe(&[seen("a", true, None, None)], true, t, six);
        w.observe(&off, true, t + Duration::from_secs(5), six + chrono::Duration::seconds(5));
        let back = t + Duration::from_secs(15);
        w.observe(&on, true, back, six + chrono::Duration::seconds(15));
        assert_eq!(w.ready(&on, back + ConnectWatcher::GROUP), ["a"]);
    }

    #[test]
    fn a_flyout_waits_for_the_level_and_shows_without_it_in_the_end() {
        let (t, wall) = (Instant::now(), Local::now());
        let mut w = started(&[], t, wall);
        let no_level = [seen("a", true, None, None)];
        w.observe(&no_level, true, t, wall);
        assert!(w.ready(&no_level, t + ConnectWatcher::GROUP).is_empty(), "the level may come");
        assert_eq!(w.next_check(t + ConnectWatcher::GROUP), Some(t + ConnectWatcher::LEVEL_WAIT));
        // It comes: shown at once
        let level = [seen("a", true, Some(70), None)];
        assert_eq!(w.ready(&level, t + Duration::from_secs(3)), ["a"]);
        // It never comes: shown all the same once the wait is over
        let mut w = started(&[], t, wall);
        w.observe(&no_level, true, t, wall);
        assert_eq!(w.ready(&no_level, t + ConnectWatcher::LEVEL_WAIT), ["a"]);
    }

    #[test]
    fn devices_that_come_together_share_a_flyout_and_one_gone_again_is_dropped() {
        let (t, wall) = (Instant::now(), Local::now());
        let mut w = started(&[], t, wall);
        w.observe(&[seen("a", true, Some(50), None)], true, t, wall);
        let both = [seen("a", true, Some(50), None), seen("b", true, Some(60), None)];
        w.observe(&both, true, t + Duration::from_secs(1), wall);
        assert_eq!(w.ready(&both, t + ConnectWatcher::GROUP), ["a", "b"]);
        // A device gone before its flyout came is not announced
        let mut w = started(&[], t, wall);
        w.observe(&[seen("a", true, None, None)], true, t, wall);
        w.observe(&[seen("a", false, None, None)], true, t + Duration::from_secs(1), wall);
        assert!(w.ready(&[], t + ConnectWatcher::LEVEL_WAIT).is_empty());
        assert_eq!(w.next_check(t + ConnectWatcher::LEVEL_WAIT), None);
    }

    #[test]
    fn nothing_is_news_for_a_while_after_the_computer_wakes() {
        let (t, wall) = (Instant::now(), Local::now());
        let on = [seen("a", true, Some(50), None)];
        let off = [seen("a", false, None, None)];
        let mut w = started(&on, t, wall);
        w.observe(&off, true, t, wall);
        // The system says it woke; the headset reconnects by itself
        w.resumed(t + Duration::from_secs(1));
        w.observe(&on, true, t + Duration::from_secs(5), wall + chrono::Duration::hours(8));
        assert!(w.ready(&on, t + Duration::from_secs(20)).is_empty());
        // Nobody said so, but the wall clock jumped: the same
        let mut w = started(&on, t, wall);
        w.observe(&off, true, t, wall);
        w.observe(&on, true, t + Duration::from_secs(30), wall + chrono::Duration::hours(8));
        assert!(w.ready(&on, t + Duration::from_secs(40)).is_empty());
        // Once the quiet is over, a device switched on is news again
        let woke = wall + chrono::Duration::hours(8);
        w.observe(&off, true, t + Duration::from_secs(60), woke);
        w.observe(&off, true, t + Duration::from_secs(90), woke + chrono::Duration::minutes(3));
        let back = t + Duration::from_secs(61) + ConnectWatcher::QUIET_AFTER_RESUME;
        w.observe(&on, true, back, woke + chrono::Duration::minutes(6));
        assert_eq!(w.ready(&on, back + ConnectWatcher::GROUP), ["a"]);
    }

    #[test]
    fn a_finished_charge_is_announced_once() {
        let mut w = ChargeDoneWatcher::default();
        assert!(w.finished(&[row(100, false, true)]).is_empty(), "already full when first seen");
        assert!(w.finished(&[row(80, true, false)]).is_empty());
        assert_eq!(w.finished(&[row(100, false, true)]).len(), 1);
        assert!(w.finished(&[row(99, true, false)]).is_empty());
        assert!(w.finished(&[row(100, false, true)]).is_empty(), "a top-up is no news");
    }

    #[test]
    fn reminder_snooze_and_critical() {
        let settings = AppSettings::default(); // 20% and 10%
        let mut alerts = AlertManager::default();
        let now = Instant::now();
        assert!(alerts.due(&[row(25, false, false)], &settings, now).is_empty());
        assert_eq!(alerts.due(&[row(18, false, false)], &settings, now).len(), 1);
        alerts.snooze(&["m".into()], Duration::from_secs(600));
        assert!(alerts.due(&[row(17, false, false)], &settings, Instant::now()).is_empty(), "snoozed");
        let critical = alerts.due(&[row(9, false, false)], &settings, Instant::now());
        assert!(critical.len() == 1 && critical[0].critical, "critical breaks through the snooze");
        alerts.mute_until_charged(&["m".into()]);
        assert!(alerts.due(&[row(8, false, false)], &settings, Instant::now()).is_empty(), "muted");
        assert!(alerts.due(&[row(8, true, false)], &settings, Instant::now()).is_empty(), "charging re-arms");
        assert_eq!(alerts.due(&[row(8, false, false)], &settings, Instant::now()).len(), 1);
    }
}
