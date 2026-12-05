//! ATK's N9 headsets on their 2.4 GHz dongles: the N9 Pro (373B:11CB) and the N9 Ultra (373B:1204). The dongle is a
//! sound card with a USB serial port next to it, and ATK HUB asks for the battery through that port, not over HID
//! (the dongle's vendor HID collection, FF02:0002, is its firmware update channel: nothing is written to it here).
//! 9600 baud, 8N1; both directions are frames of 64 bytes:
//!   [0] the number of data bytes plus 2  [1] category  [2] command  [3..] data
//! Two reads of category 0 are sent, and nothing else:
//!   02 00 04   is the headset there:  reply 04 00 04 xx 01   01 = it is
//!   02 00 03   the battery:           reply 04 00 03 xx LL   LL: bit 7 charging, the rest the level in percent
//! The dongle also sends frames by itself (the battery, the microphone's switches), which are read past.
//! The port has one user at a time: while ATK HUB is open the headset can't be asked, and it is listed as busy.
//! Protocol facts from atk-n9-mac (github.com/ibroxiim/atk-n9-mac: README and tools/diagnose.py, read on an N9 Ultra)
//! and HaloBattery (github.com/HeyOkay/HaloBattery, providers/atk_n9.py, which read an N9 Pro this way on Windows);
//! own implementation. Not verified on hardware by this project, which is why the exchange goes to the log.
//! Windows only: on macOS a write of a whole 64-byte frame makes the dongle stop answering until it is plugged in
//! again (atk-n9-mac sends 63 bytes there), and nobody has tried that on an N9 Pro.
//! The N9 V2 headsets have no such port: their dongles answer over HID, and their rows are in `headset.rs`.

use super::{hex_trimmed as hex, secs, Provider};
use crate::hid::{self, ffi};
use crate::loc::{t, tf};
use crate::log;
use crate::reading::{DeviceKind, DeviceReading};
use crate::win::{self, CloseHandle, Error, Result, INVALID_HANDLE};
use std::collections::HashSet;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

const ATK: u16 = 0x373B;

/// A dongle: its product ID, the key of its reading and the headset's name.
struct Model {
    pid: u16,
    key: &'static str,
    name: &'static str,
}

static MODELS: &[Model] = &[
    Model { pid: 0x11CB, key: "atk-n9-pro", name: "ATK N9 Pro" },
    Model { pid: 0x1204, key: "atk-n9-ultra", name: "ATK N9 Ultra" },
];

fn model(pid: u16) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.pid == pid)
}

/// GUID_DEVINTERFACE_COMPORT: the device interface of every serial port, a USB one included.
const COM_PORT_INTERFACE: ffi::Guid = ffi::Guid {
    data1: 0x86E0D1E0,
    data2: 0x8089,
    data3: 0x11D0,
    data4: [0x9C, 0xE4, 0x08, 0x00, 0x3E, 0x30, 0x1F, 0x73],
};

const FRAME: usize = 64;
const LINK: u8 = 0x04;
const BATTERY: u8 = 0x03;
/// How long a reply is waited for, and the longest one read or write may take.
const REPLY_TIMEOUT: Duration = Duration::from_millis(1000);
const READ_MS: u32 = 200;
const WRITE_MS: u32 = 500;
const ERROR_ACCESS_DENIED: u32 = 5;

/// A read of category 0: no data, so a length of 2, then the category and the command.
pub fn request(command: u8) -> [u8; FRAME] {
    let mut frame = [0u8; FRAME];
    frame[..3].copy_from_slice(&[0x02, 0x00, command]);
    frame
}

/// The value in the reply to a read of `command`: the second data byte of a whole frame that names the command. None
/// for any other frame, the ones the dongle sends by itself among them.
pub fn reply_value(frame: &[u8], command: u8) -> Option<u8> {
    let whole = frame.len() == FRAME && (4..FRAME as u8).contains(&frame[0]);
    (whole && frame[1] == 0x00 && frame[2] == command).then(|| frame[4])
}

/// The battery byte: the level in percent and whether the headset is charging. None when the level is over 100.
pub fn battery(value: u8) -> Option<(i32, bool)> {
    let level = (value & 0x7F) as i32;
    (level <= 100).then_some((level, value & 0x80 != 0))
}

/// What the dongle said of its headset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Nothing: no reply to the first question.
    Silent,
    /// The headset is off or out of range.
    Away,
    /// The headset is there, with its level and whether it is charging when the battery reply could be read.
    There(Option<(i32, bool)>),
}

/// The reading an answer makes.
fn reading(model: &Model, answer: Answer) -> DeviceReading {
    let base = DeviceReading::new(format!("headset:{}", model.key), model.name, DeviceKind::Headset, t("via.24"));
    match answer {
        Answer::Silent => DeviceReading { detail: Some(t("d.receiverSilent")), ..base },
        Answer::Away => DeviceReading { detail: Some(t("d.offOrAway")), ..base },
        Answer::There(None) => DeviceReading { online: true, detail: Some(t("d.readFailed")), ..base },
        Answer::There(Some((level, charging))) => DeviceReading { online: true, level: Some(level), charging, ..base },
    }
}

#[derive(Default)]
pub struct AtkHeadsetProvider {
    /// What this session's log already has: see `note`.
    logged: HashSet<String>,
}

impl AtkHeadsetProvider {
    /// One line in the log per dongle and outcome in a session: how the headset was asked and what came back.
    fn note(&mut self, model: &Model, outcome: &str, line: &str) {
        if self.logged.insert(format!("{:04x}{outcome}", model.pid)) {
            log::write(&format!("{} {ATK:04x}:{:04x}: {outcome}, {line}", model.name, model.pid));
        }
    }

    fn read(&mut self, model: &Model, port: Option<&String>) -> DeviceReading {
        let Some(path) = port else {
            self.note(model, "no serial port", "the dongle's HID collections are there");
            return DeviceReading { detail: Some(t("d.noLink")), ..reading(model, Answer::Silent) };
        };
        let mut trace = Vec::new();
        match Port::open(path).and_then(|port| exchange(&port, &mut trace)) {
            Ok(answer) => {
                let outcome = if matches!(answer, Answer::There(_)) { "found on" } else { "found off" };
                self.note(model, outcome, &format!("{path}: {}", trace.join("  ")));
                reading(model, answer)
            }
            Err(e) => {
                // ATK HUB, most likely: the port is opened by one program at a time
                let busy = e.code == Some(ERROR_ACCESS_DENIED);
                self.note(model, if busy { "busy" } else { "error" }, &format!("{path}: {}  {e}", trace.join("  ")));
                let detail = if busy { t("d.busy") } else { tf("d.error", &[&e]) };
                DeviceReading { detail: Some(detail), ..reading(model, Answer::Silent) }
            }
        }
    }
}

impl Provider for AtkHeadsetProvider {
    fn name(&self) -> &'static str {
        "ATK N9"
    }

    fn poll(&mut self) -> Vec<DeviceReading> {
        // The dongle's HID collections say it is plugged in; none of them is opened for reading or writing
        let mut plugged: Vec<u16> = Vec::new();
        for info in hid::enumerate_unclaimed(|vid, pid| vid == ATK && model(pid).is_some()) {
            if !plugged.contains(&info.product_id) {
                plugged.push(info.product_id);
            }
        }
        if plugged.is_empty() {
            return Vec::new();
        }
        let ports = hid::interface_paths(&COM_PORT_INTERFACE);
        let mut result = Vec::new();
        for pid in plugged {
            let Some(model) = model(pid) else { continue };
            let port = ports.iter().find(|path| hid::parse_ids(path) == Some((ATK, pid)));
            result.push(self.read(model, port));
        }
        result
    }

    fn delay(&self, last: &[DeviceReading]) -> Duration {
        if last.iter().any(|r| r.online) {
            secs(60)
        } else {
            secs(30)
        }
    }
}

/// Asks whether the headset is there and, when it is, for its battery.
fn exchange(port: &Port, trace: &mut Vec<String>) -> Result<Answer> {
    let Some(link) = port.ask(LINK, trace)? else { return Ok(Answer::Silent) };
    if link != 0x01 {
        return Ok(Answer::Away);
    }
    Ok(Answer::There(port.ask(BATTERY, trace)?.and_then(battery)))
}

/// The dongle's serial port, opened for this process alone and closed when dropped.
struct Port(isize);

impl Port {
    fn open(path: &str) -> Result<Self> {
        const OPEN_EXISTING: u32 = 3;
        let name = win::wide(path);
        let access = ffi::GENERIC_READ | ffi::GENERIC_WRITE;
        // No sharing, as a serial port wants it
        let handle = unsafe { win::CreateFileW(name.as_ptr(), access, 0, null(), OPEN_EXISTING, 0, 0) };
        if handle == INVALID_HANDLE {
            return Err(Error::last());
        }
        let port = Self(handle);
        port.set_up()?;
        Ok(port)
    }

    /// 9600 baud, 8 data bits, no parity, one stop bit, no flow control, DTR and RTS raised; reads and writes that
    /// give up after a while. The driver's own settings are the base: SetCommState refuses a DCB whose XON and XOFF
    /// characters are the same, as they are in an empty one.
    fn set_up(&self) -> Result<()> {
        let mut dcb = Dcb { length: size_of::<Dcb>() as u32, ..Default::default() };
        let timeouts =
            CommTimeouts { read_total_constant: READ_MS, write_total_constant: WRITE_MS, ..Default::default() };
        unsafe {
            if GetCommState(self.0, &mut dcb) == 0 {
                return Err(Error::last());
            }
            dcb.baud_rate = 9600;
            dcb.flags = DCB_BINARY | DCB_DTR_ENABLE | DCB_RTS_ENABLE;
            (dcb.byte_size, dcb.parity, dcb.stop_bits) = (8, 0, 0);
            if SetCommState(self.0, &dcb) == 0 || SetCommTimeouts(self.0, &timeouts) == 0 {
                return Err(Error::last());
            }
        }
        Ok(())
    }

    /// Sends a read of `command` and returns the value of its reply, None when none came in time. What was sent
    /// and every frame that came goes to `trace`.
    fn ask(&self, command: u8, trace: &mut Vec<String>) -> Result<Option<u8>> {
        let request = request(command);
        trace.push(format!("> {}", hex(&request)));
        let mut count = 0u32;
        unsafe {
            // What the dongle sent by itself since the last poll
            PurgeComm(self.0, PURGE_RXCLEAR);
            if ffi::WriteFile(self.0, request.as_ptr(), FRAME as u32, &mut count, null_mut()) == 0 {
                return Err(Error::last());
            }
        }
        if count as usize != FRAME {
            trace.push("(not sent)".into());
            return Ok(None);
        }
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let mut frame = [0u8; FRAME];
        let mut filled = 0;
        while Instant::now() < deadline {
            let rest = &mut frame[filled..];
            if unsafe { ffi::ReadFile(self.0, rest.as_mut_ptr(), rest.len() as u32, &mut count, null_mut()) } == 0 {
                return Err(Error::last());
            }
            filled += count as usize;
            if filled < FRAME {
                continue;
            }
            filled = 0;
            trace.push(format!("< {}", hex(&frame)));
            if let Some(value) = reply_value(&frame, command) {
                return Ok(Some(value));
            }
        }
        trace.push("< nothing".into());
        Ok(None)
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// DCB's bit field: fBinary, fDtrControl = DTR_CONTROL_ENABLE, fRtsControl = RTS_CONTROL_ENABLE.
const DCB_BINARY: u32 = 1;
const DCB_DTR_ENABLE: u32 = 1 << 4;
const DCB_RTS_ENABLE: u32 = 1 << 12;
const PURGE_RXCLEAR: u32 = 0x0008;

/// DCB, the settings of a serial port.
#[repr(C)]
#[derive(Default)]
struct Dcb {
    length: u32,
    baud_rate: u32,
    flags: u32,
    reserved: u16,
    xon_limit: u16,
    xoff_limit: u16,
    byte_size: u8,
    parity: u8,
    stop_bits: u8,
    xon_char: u8,
    xoff_char: u8,
    error_char: u8,
    eof_char: u8,
    event_char: u8,
    reserved_1: u16,
}

/// COMMTIMEOUTS, in milliseconds. With only the two constants set, a read returns when its buffer is full or its time
/// is up, whichever comes first.
#[repr(C)]
#[derive(Default)]
struct CommTimeouts {
    read_interval: u32,
    read_total_multiplier: u32,
    read_total_constant: u32,
    write_total_multiplier: u32,
    write_total_constant: u32,
}

#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    fn GetCommState(handle: isize, dcb: *mut Dcb) -> i32;
    fn SetCommState(handle: isize, dcb: *const Dcb) -> i32;
    fn SetCommTimeouts(handle: isize, timeouts: *const CommTimeouts) -> i32;
    fn PurgeComm(handle: isize, flags: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(bytes: &[u8]) -> [u8; FRAME] {
        let mut frame = [0u8; FRAME];
        frame[..bytes.len()].copy_from_slice(bytes);
        frame
    }

    #[test]
    fn the_two_requests_are_reads_of_category_0() {
        assert_eq!(request(LINK), frame(&[0x02, 0x00, 0x04]));
        assert_eq!(request(BATTERY), frame(&[0x02, 0x00, 0x03]));
    }

    #[test]
    fn a_reply_names_its_command() {
        // The reply atk-n9-mac shows for "is the headset there": 04 00 04 00 01
        assert_eq!(reply_value(&frame(&[0x04, 0x00, 0x04, 0x00, 0x01]), LINK), Some(0x01));
        assert_eq!(reply_value(&frame(&[0x04, 0x00, 0x03, 0x00, 0x46]), BATTERY), Some(0x46));
        // The reply to the other question, a frame the dongle sends by itself, one of another category
        assert_eq!(reply_value(&frame(&[0x04, 0x00, 0x04, 0x00, 0x01]), BATTERY), None);
        assert_eq!(reply_value(&frame(&[0x04, 0x00, 0x83, 0x00, 0x46]), BATTERY), None);
        assert_eq!(reply_value(&frame(&[0x04, 0x02, 0x03, 0x00, 0x46]), BATTERY), None);
        // Too few data bytes to hold the value, an empty frame, half a frame
        assert_eq!(reply_value(&frame(&[0x03, 0x00, 0x03, 0x46]), BATTERY), None);
        assert_eq!(reply_value(&frame(&[]), BATTERY), None);
        assert_eq!(reply_value(&[0x04, 0x00, 0x03, 0x00, 0x46], BATTERY), None);
    }

    #[test]
    fn the_battery_byte_is_the_level_and_the_charging_bit() {
        assert_eq!(battery(0x46), Some((70, false)));
        assert_eq!(battery(0xC6), Some((70, true)));
        assert_eq!(battery(0x00), Some((0, false)));
        assert_eq!(battery(0xE4), Some((100, true)));
        assert_eq!(battery(0x65), None);
        assert_eq!(battery(0xFF), None);
    }

    #[test]
    fn readings_of_what_the_dongle_said() {
        let pro = model(0x11CB).unwrap();
        let on = reading(pro, Answer::There(Some((50, true))));
        assert_eq!(
            (on.id.as_str(), on.name.as_str(), on.kind),
            ("headset:atk-n9-pro", "ATK N9 Pro", DeviceKind::Headset)
        );
        assert_eq!((on.online, on.level, on.charging, on.detail), (true, Some(50), true, None));
        let unread = reading(pro, Answer::There(None));
        assert_eq!((unread.online, unread.level, unread.detail), (true, None, Some(t("d.readFailed"))));
        let away = reading(pro, Answer::Away);
        assert_eq!((away.online, away.level, away.detail), (false, None, Some(t("d.offOrAway"))));
        assert_eq!(reading(pro, Answer::Silent).detail, Some(t("d.receiverSilent")));
        assert_eq!(reading(model(0x1204).unwrap(), Answer::Away).id, "headset:atk-n9-ultra");
        assert!(model(0x11CA).is_none());
    }

    #[test]
    fn the_port_of_a_dongle_is_found_by_its_ids() {
        let port = r"\\?\usb#vid_373b&pid_11cb&mi_00#7&2c5a1f0&0&0000#{86e0d1e0-8089-11d0-9ce4-08003e301f73}";
        assert_eq!(hid::parse_ids(port), Some((ATK, 0x11CB)));
    }

    #[test]
    fn the_structures_are_as_long_as_windows_has_them() {
        assert_eq!(size_of::<Dcb>(), 28);
        assert_eq!(size_of::<CommTimeouts>(), 20);
    }
}
