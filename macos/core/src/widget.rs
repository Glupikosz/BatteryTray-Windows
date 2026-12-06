//! The desktop widgets' devices (macos/Widget). The widget extension runs in a sandbox that may read one folder of the
//! user's: the app writes what the widgets show there, `widget/devices.json` in the app's folder, and asks WidgetKit to
//! draw them again. WidgetKit allows a widget some 40-70 redraws a day, so a change of a level alone, the most
//! frequent one, asks for one at most every 15 minutes; anything else that shows (a device that comes or goes, starts
//! or stops charging, runs low; a name; the language) asks at once.

use crate::app::{kind, Effects};
use crate::icons::{self, Thumbnail};
use batterytray::loc::{self, t};
use batterytray::log;
use batterytray::view::WidgetView;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How often the widgets are asked to draw again for levels that changed
const LEVELS_EVERY: Duration = Duration::from_secs(15 * 60);

pub struct WidgetFeed {
    file: PathBuf,
    /// Whether WidgetKit is asked to draw: not for the demo's devices, which are written to the demo's folder
    redraws: bool,
    /// What was written last, and the same without the levels
    written: String,
    shape: String,
    /// When the widgets were last asked to draw, and whether a level changed since
    asked: Option<Instant>,
    levels_changed: bool,
}

impl WidgetFeed {
    /// The widgets' file in the app's folder (the demo's for the demo).
    pub fn new(folder: &Path, redraws: bool) -> Self {
        Self {
            file: folder.join("widget").join("devices.json"),
            redraws,
            written: String::new(),
            shape: String::new(),
            asked: None,
            levels_changed: false,
        }
    }

    /// What the widgets show now: written when it changed, with the effect that asks WidgetKit to draw them again
    /// when the change is due, after the one that has the Swift app make the small copies of the users' pictures
    /// the widgets lack. `icons`: the Icons folder. `running`: false once the app quits; the widgets then say it is
    /// closed.
    pub fn update(&mut self, view: &WidgetView, icons: &Path, running: bool, now: Instant) -> Effects {
        let thumbnails: Vec<Option<Thumbnail>> =
            view.devices.iter().map(|d| d.picture.as_deref().and_then(|name| icons::thumbnail(icons, name))).collect();
        let mut feed = feed(view, &thumbnails, running);
        let text = feed.to_string();
        let mut effects = Vec::new();
        if text != self.written {
            effects.extend(self.pictures(&thumbnails));
            if let Err(e) = write(&self.file, &text) {
                log::write(&format!("widgets: can't write {}: {e}", self.file.display()));
            }
            self.written = text;
            for device in feed["devices"].as_array_mut().into_iter().flatten() {
                if let Some(device) = device.as_object_mut() {
                    device.remove("level");
                    device.remove("fill");
                }
            }
            let shape = feed.to_string();
            if shape != self.shape {
                self.shape = shape;
                effects.extend(self.redraw(now));
                return effects;
            }
            self.levels_changed = true;
        }
        match self.asked {
            Some(asked) if self.levels_changed && now.duration_since(asked) >= LEVELS_EVERY => {
                effects.extend(self.redraw(now))
            }
            _ => {}
        }
        effects
    }

    /// The widgets' copies of the users' pictures (`widget/pictures`): those the feed names and the folder lacks, for
    /// the Swift app to draw small there; those it names no more are deleted.
    fn pictures(&self, thumbnails: &[Option<Thumbnail>]) -> Option<Value> {
        let folder = self.file.parent()?.join("pictures");
        let wanted: Vec<&Thumbnail> = thumbnails.iter().flatten().collect();
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if !wanted.iter().any(|t| name.to_str() == Some(t.name.as_str())) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let missing: Vec<Value> = wanted
            .iter()
            .filter(|t| !folder.join(&t.name).is_file())
            .map(|t| json!({ "from": t.from.display().to_string(), "to": folder.join(&t.name).display().to_string() }))
            .collect();
        (!missing.is_empty()).then(|| json!({ "type": "widget_pictures", "pictures": missing }))
    }

    fn redraw(&mut self, now: Instant) -> Effects {
        self.asked = Some(now);
        self.levels_changed = false;
        if self.redraws {
            vec![json!({ "type": "widget_reload" })]
        } else {
            Vec::new()
        }
    }
}

/// The file's contents (macos/Widget/Feed.swift reads them): the devices, the one to charge next, those a widget
/// with four places and one with six shows (indices into "devices"), and the texts the widgets take from the app, in
/// its language. A device that is off has "seen", when its last level was read, in seconds since 1970, and the date
/// to say when that is a day ago or more.
fn feed(view: &WidgetView, thumbnails: &[Option<Thumbnail>], running: bool) -> Value {
    let devices: Vec<Value> = view
        .devices
        .iter()
        .zip(thumbnails)
        .map(|(d, thumbnail)| {
            json!({
                "id": d.id, "name": d.name, "kind": kind(d.kind), "connected": d.connected, "level": d.level_text,
                "picture": thumbnail.as_ref().map(|t| t.name.clone()),
                "fill": d.fill, "estimate": d.estimate, "power": d.power, "indeterminate": d.indeterminate,
                "tone": d.tone.name(), "detail": d.detail, "seen": d.seen.map(|s| s.timestamp()),
                "seen_date": d.seen.map(|s| loc::date_time(&s)),
            })
        })
        .collect();
    json!({
        "version": 1,
        "running": running,
        "lang": loc::current(),
        "devices": devices,
        "next": view.next,
        "four": view.four,
        "six": view.six,
        "texts": {
            "charging": t("state.charging"), "offline": t("state.offline"), "none_online": t("none.online"),
            "now": t("ago.now"), "min": t("ago.min"), "hours": t("ago.hours"),
        },
    })
}

/// Written whole or not at all: the widget may read it at any moment.
fn write(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let part = file.with_extension("json.part");
    std::fs::write(&part, text)?;
    std::fs::rename(&part, file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use batterytray::reading::{DeviceKind, DeviceReading};
    use batterytray::rows::DeviceRow;
    use batterytray::settings::AppSettings;
    use batterytray::view;

    fn rows(levels: &[(&str, Option<i32>, bool)]) -> Vec<DeviceRow> {
        levels
            .iter()
            .map(|&(id, level, charging)| {
                let reading = DeviceReading {
                    online: true,
                    level,
                    charging,
                    ..DeviceReading::new(id, id, DeviceKind::Mouse, "")
                };
                DeviceRow {
                    id: id.into(),
                    current: Some(reading.clone()),
                    last: Some(reading),
                    name: id.into(),
                    icon: Default::default(),
                }
            })
            .collect()
    }

    #[test]
    fn levels_redraw_the_widgets_at_most_every_15_minutes_anything_else_at_once() {
        let folder = std::env::temp_dir().join(format!("batterytray-widget-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut feed = WidgetFeed::new(&folder, true);
        let icons = crate::icons::folder(&folder);
        let s = AppSettings::default();
        let start = Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let mut update = |levels: &[(&str, Option<i32>, bool)], running: bool, minutes: u64| {
            feed.update(&view::widget_view(&rows(levels), &s), &icons, running, at(minutes)).len()
        };

        // The first state redraws, and is in the file
        assert_eq!(update(&[("a", Some(50), false)], true, 0), 1);
        let file = folder.join("widget").join("devices.json");
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!((written["running"].as_bool(), written["devices"][0]["level"].as_str()), (Some(true), Some("50%")));
        // Nothing new: nothing; a level: written, drawn once 15 minutes have passed, the latest level
        assert_eq!(update(&[("a", Some(50), false)], true, 1), 0);
        assert_eq!(update(&[("a", Some(49), false)], true, 2), 0);
        assert_eq!(update(&[("a", Some(48), false)], true, 10), 0);
        assert!(std::fs::read_to_string(&file).unwrap().contains("\"48%\""));
        assert_eq!(update(&[("a", Some(48), false)], true, 15), 1);
        assert_eq!(update(&[("a", Some(48), false)], true, 40), 0, "drawn already");
        // Low now: at once; so is a device that starts charging, another that comes, and the app quitting
        assert_eq!(update(&[("a", Some(19), false)], true, 41), 1);
        assert_eq!(update(&[("a", Some(19), true)], true, 42), 1);
        assert_eq!(update(&[("a", Some(19), true), ("b", Some(70), false)], true, 43), 1);
        assert_eq!(update(&[("a", Some(19), true), ("b", Some(70), false)], false, 44), 1);
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(written["running"].as_bool(), Some(false));

        // The demo's devices are written, never drawn
        let mut demo = WidgetFeed::new(&folder, false);
        assert!(demo.update(&view::widget_view(&rows(&[("a", Some(50), false)]), &s), &icons, true, start).is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_users_picture_comes_to_the_widgets_as_a_small_copy_the_app_makes() {
        let folder = std::env::temp_dir().join(format!("batterytray-widget-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let icons = crate::icons::folder(&folder);
        std::fs::create_dir_all(&icons).unwrap();
        std::fs::write(icons.join("hexa.png"), b"png").unwrap();
        let mut feed = WidgetFeed::new(&folder, true);
        let mut s = AppSettings::default();
        s.set_picture("a", "hexa.png");
        s.set_picture("b", "gone.png");
        let devices = rows(&[("a", Some(50), false), ("b", Some(60), false)]);
        let with_icons = |s: &AppSettings| -> Vec<DeviceRow> {
            batterytray::rows::rows(devices.iter().filter_map(|r| r.current.clone()).collect(), &[], s)
        };
        let effects = feed.update(&view::widget_view(&with_icons(&s), &s), &icons, true, Instant::now());
        // The copy is asked for before the widgets are drawn; a picture whose file is gone has the kind's symbol
        assert_eq!(
            effects.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(),
            ["widget_pictures", "widget_reload"]
        );
        let wanted = &effects[0]["pictures"];
        assert_eq!(wanted.as_array().unwrap().len(), 1);
        let to = std::path::PathBuf::from(wanted[0]["to"].as_str().unwrap());
        assert_eq!(wanted[0]["from"].as_str(), Some(icons.join("hexa.png").to_str().unwrap()));
        assert_eq!(to.parent(), Some(folder.join("widget").join("pictures").as_path()));
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(folder.join("widget").join("devices.json")).unwrap())
                .unwrap();
        let named: Vec<Option<&str>> =
            written["devices"].as_array().unwrap().iter().map(|d| d["picture"].as_str()).collect();
        assert_eq!(named, [to.file_name().and_then(|n| n.to_str()), None]);

        // Made (the app makes the folder too): not asked again; a copy no device names any more goes
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&to, b"small").unwrap();
        std::fs::write(to.with_file_name("old.png-1-1.png"), b"old").unwrap();
        s.set_picture("b", "hexa.png");
        let effects = feed.update(&view::widget_view(&with_icons(&s), &s), &icons, true, Instant::now());
        assert!(effects.iter().all(|e| e["type"] != "widget_pictures"));
        assert!(to.is_file() && !to.with_file_name("old.png-1-1.png").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
