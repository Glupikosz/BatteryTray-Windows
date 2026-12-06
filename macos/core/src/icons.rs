//! The user's pictures for devices on a Mac ("Your own icon…" in a device's menu), as src/icons.rs keeps them on
//! Windows: a picked file is copied into the `Icons` folder next to settings.json, as a sound is into `Sounds`, and the
//! device's settings name it ("Icon": "hexa.png"); the file it was picked from is not needed again. A file of the same
//! name is replaced, and a copy no device names any more is deleted.
//!
//! The Swift app reads and draws the pictures (NSImage reads all of them: PNG, JPEG, HEIC, AVIF, WebP, GIF, TIFF, BMP,
//! ICO, ICNS, PDF, SVG); it checks in the open panel that a file opens as a picture before it sends it here. The core
//! keeps the files, and for the desktop widgets, whose sandbox reads only their own folder, names a small copy of
//! each picture there, which the Swift app draws (`Thumbnail`).

use batterytray::settings;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The largest file taken, as on Windows: no limit a picture meets, only a guard against a file picked by mistake.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// The endings of the picture files the app takes: what NSImage reads.
pub const EXTENSIONS: [&str; 17] = [
    "png", "jpg", "jpeg", "heic", "heif", "avif", "webp", "gif", "tif", "tiff", "bmp", "ico", "icns", "pdf", "svg",
    "jfif", "apng",
];

/// Why a file wasn't taken.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a picture file by its name
    NotPicture,
    TooBig,
    Io(String),
}

/// A file's name that can be a picture of the folder: of a kind the app reads, a name and not a path.
pub fn is_icon_name(name: &str) -> bool {
    settings::is_file_name(name)
        && Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The user's pictures: `Icons` in the app's folder.
pub fn folder(app_folder: &Path) -> PathBuf {
    app_folder.join("Icons")
}

/// A picture of the folder by its name, when its file is there.
pub fn existing(folder: &Path, name: Option<&str>) -> Option<PathBuf> {
    let name = name.filter(|n| is_icon_name(n))?;
    let path = folder.join(name);
    path.is_file().then_some(path)
}

/// Copies a file the user picked into the folder and returns its name there. A file of the same name is replaced:
/// picking it again is how a picture is updated.
pub fn import_into(source: &Path, folder: &Path) -> Result<String, Error> {
    let name = source.file_name().and_then(|n| n.to_str()).filter(|n| is_icon_name(n)).ok_or(Error::NotPicture)?;
    let io = |e: std::io::Error| Error::Io(e.to_string());
    let size = fs::metadata(source).map_err(io)?.len();
    if size > MAX_FILE_BYTES {
        return Err(Error::TooBig);
    }
    let target = folder.join(name);
    // Picked from the folder itself: it is there already
    if fs::canonicalize(source).ok().is_some_and(|s| fs::canonicalize(&target).ok() == Some(s)) {
        return Ok(name.to_string());
    }
    fs::create_dir_all(folder).map_err(io)?;
    fs::copy(source, &target).map_err(io)?;
    Ok(name.to_string())
}

/// Deletes a picture's copy from the folder: no device names it any more.
pub fn remove(folder: &Path, name: &str) {
    if !is_icon_name(name) {
        return;
    }
    match fs::remove_file(folder.join(name)) {
        Ok(()) => batterytray::log::write(&format!("icon {name} removed")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => batterytray::log::write(&format!("icon {name} not removed: {e}")),
    }
}

/// A picture of the folder made small for the widgets, in their folder: named after the file, its size and when it
/// was written, so that a file replaced by another of the same name gets a copy of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub from: PathBuf,
    /// The copy's name in the widgets' pictures folder
    pub name: String,
}

pub fn thumbnail(folder: &Path, name: &str) -> Option<Thumbnail> {
    let from = existing(folder, Some(name))?;
    let meta = fs::metadata(&from).ok()?;
    let written = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Thumbnail { name: format!("{name}-{written}-{}.png", meta.len()), from })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("bt-icons-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_picture_is_a_file_of_a_kind_the_mac_reads_by_name() {
        for name in ["hexa.png", "Photo.HEIC", "logo.svg", "app.icns", "scan.pdf", "a.b.webp"] {
            assert!(is_icon_name(name), "{name}");
        }
        for name in ["notes.txt", "song.mp3", "png", "../hexa.png", "a/hexa.png", "", "hexa"] {
            assert!(!is_icon_name(name), "{name}");
        }
    }

    #[test]
    fn a_picked_file_is_copied_into_the_folder_and_replaces_one_of_its_name() {
        let scratch = Scratch::new("import");
        let icons = folder(&scratch.0);
        let source = scratch.0.join("hexa.png");
        fs::write(&source, b"one").unwrap();
        assert_eq!(import_into(&source, &icons), Ok("hexa.png".into()));
        assert_eq!(fs::read(icons.join("hexa.png")).unwrap(), b"one");
        fs::write(&source, b"two").unwrap();
        assert_eq!(import_into(&source, &icons), Ok("hexa.png".into()));
        assert_eq!(fs::read(icons.join("hexa.png")).unwrap(), b"two");
        // Picked from the folder itself
        assert_eq!(import_into(&icons.join("hexa.png"), &icons), Ok("hexa.png".into()));
        assert_eq!(existing(&icons, Some("hexa.png")), Some(icons.join("hexa.png")));
        remove(&icons, "hexa.png");
        assert_eq!(existing(&icons, Some("hexa.png")), None);
    }

    #[test]
    fn what_is_no_picture_or_too_big_stays_out() {
        let scratch = Scratch::new("refused");
        let icons = folder(&scratch.0);
        let text = scratch.0.join("notes.txt");
        fs::write(&text, b"milk").unwrap();
        assert_eq!(import_into(&text, &icons), Err(Error::NotPicture));
        let big = scratch.0.join("panorama.tiff");
        fs::File::create(&big).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
        assert_eq!(import_into(&big, &icons), Err(Error::TooBig));
        assert!(matches!(import_into(&scratch.0.join("gone.png"), &icons), Err(Error::Io(_))));
        assert!(!icons.exists(), "nothing was kept");
    }

    #[test]
    fn a_replaced_file_gets_a_thumbnail_of_its_own() {
        let scratch = Scratch::new("thumb");
        let icons = folder(&scratch.0);
        fs::create_dir_all(&icons).unwrap();
        fs::write(icons.join("hexa.png"), b"one").unwrap();
        let first = thumbnail(&icons, "hexa.png").unwrap();
        assert!(first.name.starts_with("hexa.png-") && first.name.ends_with("-3.png"), "{}", first.name);
        fs::write(icons.join("hexa.png"), b"longer").unwrap();
        assert_ne!(thumbnail(&icons, "hexa.png").unwrap().name, first.name);
        assert_eq!(thumbnail(&icons, "gone.png"), None);
    }
}
