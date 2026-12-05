//! The user's own pictures for devices (the paperclip under "Icon" in a device's menu): a picture file that stands
//! for a device in place of its kind's symbol - in the window, on the taskbar, in the overlay, the reminder and the
//! desktop widgets.
//!
//! A picked file is copied into the `Icons` folder next to settings.json, as a sound is into `Sounds`, and the
//! device's settings name it ("Icon": "hexa.ico"); the file it was picked from is not needed again. A file of the
//! same name is replaced, and a copy no device names any more is deleted. Any picture file will do that the app can
//! read: an SVG, or pixels in any format the `image` crate reads by itself (PNG, JPG, ICO, WebP, GIF, BMP, TIFF and
//! the rarer ones; of a moving picture its first frame). Not HEIC or AVIF, which that crate has no reader of its own
//! for. 100 MB at most, which no picture comes near: it only keeps out a file picked by mistake.
//!
//! A picture is shown in its own colors, as a whole, in the middle of a square: every place that shows it asks for
//! the square in the screen's pixels it has there, so nothing scales a picture a second time. The pictures are read
//! once and kept, for the window's thread as for the taskbar strip's and the widgets'; a large one (a photo) is kept
//! small, as no place shows it larger than a few dozen pixels.

use crate::{log, settings, sys};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The largest file taken. No limit a picture meets, only a guard against a file picked by mistake: the file is read
/// whole into memory, in the window's thread. What a picture costs to read goes by its pixels, not by its file: about
/// 20 ms for every million of them and 3 to 4 bytes of memory for each while it is read (measured: a 16K photo, a JPG
/// of 34 MB, takes 2.8 seconds and 460 MB; a 4K PNG 0.13 seconds and 45 MB), and that again at every start, as the
/// folder keeps the file as it was picked. Once read, a picture takes a quarter of a megabyte at most.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
/// The most pixels along a side a picture file may have (a 16K picture is 15360 wide): a small file can unpack into
/// gigabytes
const MAX_SIDE: u32 = 16384;
/// The most pixels along a side a picture is kept at once read: several times what any place shows (32 px in the
/// icon window, at 300% 96), so a photo of the user's costs a quarter of a megabyte and not a hundred
const KEPT_SIDE: u32 = 256;
/// The largest square a picture is drawn into
const MAX_DRAWN: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A drawing: an SVG, as it is or packed (SVGZ)
    Svg,
    /// Pixels, in a format `image` reads here
    Pixels(image::ImageFormat),
}

/// What a file is by its name.
fn kind(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "svg" | "svgz" => Some(Kind::Svg),
        other => image::ImageFormat::from_extension(other).filter(|format| format.reading_enabled()).map(Kind::Pixels),
    }
}

/// The endings a picture file's name may have, the usual ones first: what the "Open" window lists.
pub fn extensions() -> Vec<&'static str> {
    let mut all = vec!["png", "jpg", "jpeg", "svg", "ico", "webp", "gif", "bmp"];
    let read = image::ImageFormat::all().filter(|format| format.reading_enabled());
    for extension in read.flat_map(|format| format.extensions_str().iter().copied()).chain(["jfif", "apng", "svgz"]) {
        if !all.contains(&extension) {
            all.push(extension);
        }
    }
    all
}

/// A file's name that can be a picture of the folder: of a kind the app reads, a name and not a path.
pub fn is_icon_name(name: &str) -> bool {
    settings::is_file_name(name) && kind(Path::new(name)).is_some()
}

/// The user's pictures: `Icons` next to settings.json.
pub fn folder() -> PathBuf {
    sys::app_data_folder().join("Icons")
}

pub fn path_of(name: &str) -> PathBuf {
    folder().join(name)
}

/// Why a file wasn't taken.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a picture the app reads, by its name or by what is in it
    NotPicture,
    TooBig,
    Io(String),
}

enum Source {
    /// Red, green, blue, alpha for every pixel, the colors multiplied by the alpha; no larger than `KEPT_SIDE`
    Pixels(image::RgbaImage),
    /// The file itself: drawn anew at every size
    Svg(Vec<u8>),
}

struct Inner {
    name: String,
    size: (u32, u32),
    source: Source,
    /// The picture at the sizes it was asked for
    drawn: Mutex<HashMap<u32, Arc<Vec<u8>>>>,
}

/// A picture of the user's, read: cheap to hand around, and the same one for as long as its file isn't replaced
/// (two of them are equal when they are one).
#[derive(Clone)]
pub struct Picture(Arc<Inner>);

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Picture {}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({})", self.0.name)
    }
}

impl Picture {
    /// Reads a picture file, wherever it is.
    pub fn open(path: &Path) -> Result<Picture, Error> {
        let name = path.file_name().and_then(|n| n.to_str()).filter(|n| is_icon_name(n)).ok_or(Error::NotPicture)?;
        Self::read(name, &contents(path)?)
    }

    /// A picture from a file's name and contents.
    pub(crate) fn read(name: &str, bytes: &[u8]) -> Result<Picture, Error> {
        let (size, source) = match kind(Path::new(name)).ok_or(Error::NotPicture)? {
            Kind::Svg => {
                let size = svg(bytes).ok_or(Error::NotPicture)?.size();
                let whole = |v: f32| v.round().clamp(1.0, u32::MAX as f32) as u32;
                ((whole(size.width()), whole(size.height())), Source::Svg(bytes.to_vec()))
            }
            Kind::Pixels(named) => {
                let (size, pixels) = pixels(bytes, named).ok_or(Error::NotPicture)?;
                (size, Source::Pixels(pixels))
            }
        };
        Ok(Picture(Arc::new(Inner { name: name.to_string(), size, source, drawn: Mutex::default() })))
    }

    /// The file's name.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// How large the picture itself is: its file's pixels, or the size an SVG gives itself.
    pub fn size(&self) -> (u32, u32) {
        self.0.size
    }

    /// How large the pixels kept of it are
    #[cfg(test)]
    fn kept(&self) -> Option<(u32, u32)> {
        match &self.0.source {
            Source::Pixels(pixels) => Some((pixels.width(), pixels.height())),
            Source::Svg(_) => None,
        }
    }

    /// The picture in a square `side` pixels wide: as a whole, in the middle, see-through around it. Red, green,
    /// blue, alpha for every pixel, top row first, the colors multiplied by the alpha.
    pub fn pixels(&self, side: u32) -> Arc<Vec<u8>> {
        let side = side.clamp(1, MAX_DRAWN);
        let mut drawn = self.0.drawn.lock().unwrap_or_else(|e| e.into_inner());
        drawn.entry(side).or_insert_with(|| Arc::new(self.draw(side))).clone()
    }

    fn draw(&self, side: u32) -> Vec<u8> {
        let mut square = vec![0u8; (side * side * 4) as usize];
        match &self.0.source {
            Source::Pixels(own) => {
                let (w, h) = (own.width(), own.height());
                let scale = side as f32 / w.max(h) as f32;
                let fit = |v: u32| ((v as f32 * scale).round() as u32).clamp(1, side);
                let (fw, fh) = (fit(w), fit(h));
                // Every pixel of the small one a mean of those it stands for; a larger one smooth
                let filter = image::imageops::FilterType::CatmullRom;
                let fitted =
                    if (fw, fh) == (w, h) { own.clone() } else { image::imageops::resize(own, fw, fh, filter) };
                let (left, top) = ((side - fw) / 2, (side - fh) / 2);
                for (x, y, pixel) in fitted.enumerate_pixels() {
                    let at = (((top + y) * side + left + x) * 4) as usize;
                    // The filter overshoots at a sharp edge: a color is never more than its alpha
                    let alpha = pixel.0[3];
                    square[at..at + 4].copy_from_slice(&[
                        pixel.0[0].min(alpha),
                        pixel.0[1].min(alpha),
                        pixel.0[2].min(alpha),
                        alpha,
                    ]);
                }
            }
            Source::Svg(file) => {
                use resvg::tiny_skia::{Pixmap, Transform};
                let (Some(tree), Some(mut pixmap)) = (svg(file), Pixmap::new(side, side)) else { return square };
                let size = tree.size();
                let scale = side as f32 / size.width().max(size.height());
                let (left, top) =
                    ((side as f32 - size.width() * scale) / 2.0, (side as f32 - size.height() * scale) / 2.0);
                resvg::render(
                    &tree,
                    Transform::from_scale(scale, scale).post_translate(left, top),
                    &mut pixmap.as_mut(),
                );
                square.copy_from_slice(pixmap.data());
            }
        }
        square
    }
}

/// A file's contents, when it is no larger than a picture may be.
fn contents(path: &Path) -> Result<Vec<u8>, Error> {
    let io = |e: std::io::Error| Error::Io(e.to_string());
    if fs::metadata(path).map_err(io)?.len() > MAX_FILE_BYTES {
        return Err(Error::TooBig);
    }
    fs::read(path).map_err(io)
}

/// The pixels of a picture file (of an ICO its largest picture, of a moving one its first frame) and how large the
/// picture is. Read as what the file starts with says it is (a PNG named .jpg is the PNG it is), and as its name says
/// when its format starts with nothing of its own (a TGA). The colors multiplied by the alpha, so that scaling doesn't
/// bring out what a see-through pixel has for a color; a photo the way up its camera says it is to be shown; a large
/// picture made small (`KEPT_SIDE`), each pixel the mean of those it stands for.
fn pixels(bytes: &[u8], named: image::ImageFormat) -> Option<((u32, u32), image::RgbaImage)> {
    use image::ImageDecoder;
    let format = image::guess_format(bytes).ok().filter(|format| format.reading_enabled()).unwrap_or(named);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    // The sides are what is kept in bounds: the decoder's own half a gigabyte would turn a 16K picture away
    limits.max_alloc = None;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let turned = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(turned);
    let (w, h) = (picture.width(), picture.height());
    if w == 0 || h == 0 {
        return None;
    }
    let large = w.max(h) > KEPT_SIDE;
    let fit = |v: u32| ((v as u64 * KEPT_SIDE as u64 / w.max(h) as u64) as u32).max(1);
    let pixels = match picture {
        // Nothing see-through in it (a photo): made small as it is, three bytes a pixel, and only the small one is
        // given an alpha. The other way round a 16K photo would be held twice over
        image::DynamicImage::ImageRgb8(solid) if large => {
            image::DynamicImage::ImageRgb8(image::imageops::thumbnail(&solid, fit(w), fit(h))).into_rgba8()
        }
        other => {
            let mut pixels = match other {
                image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_) => {
                    for_screen(&other.into_rgba32f())
                }
                other => other.into_rgba8(),
            };
            for pixel in pixels.pixels_mut() {
                let alpha = pixel.0[3] as u32;
                for color in &mut pixel.0[..3] {
                    *color = ((*color as u32 * alpha + 127) / 255) as u8;
                }
            }
            if large {
                pixels = image::imageops::thumbnail(&pixels, fit(w), fit(h));
            }
            pixels
        }
    };
    Some(((w, h), pixels))
}

/// A picture that counts light itself (an HDR, an EXR) as a screen shows it: half the light is 0.74 of the way to
/// white there, and what is brighter than white is white.
fn for_screen(light: &image::Rgba32FImage) -> image::RgbaImage {
    let curve = |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    image::RgbaImage::from_fn(light.width(), light.height(), |x, y| {
        let [red, green, blue, alpha] = light.get_pixel(x, y).0;
        image::Rgba([byte(curve(red)), byte(curve(green)), byte(curve(blue)), byte(alpha)])
    })
}

/// An SVG file as a drawing. Pictures it names by a path are left out: it is drawn from what is in it alone.
fn svg(bytes: &[u8]) -> Option<resvg::usvg::Tree> {
    let mut options = resvg::usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    resvg::usvg::Tree::from_data(bytes, &options).ok()
}

/// The pictures of the folder read so far, by name; None for a file that isn't there or is no picture.
static READ: LazyLock<Mutex<HashMap<String, Option<Picture>>>> = LazyLock::new(Mutex::default);

/// A picture of the folder by its name: read at its first use and kept until the app replaces or deletes the file.
pub fn get(name: &str) -> Option<Picture> {
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = read.get(name) {
        return known.clone();
    }
    let picture = if is_icon_name(name) { Picture::open(&path_of(name)) } else { Err(Error::NotPicture) };
    if let Err(e) = &picture {
        log::write(&format!("icon {name} not shown: {e:?}"));
    }
    let picture = picture.ok();
    read.insert(name.to_string(), picture.clone());
    picture
}

/// Has a picture stand for its name with no file of that name in the folder: for the app's own pictures of its
/// windows (examples/snapshot), which show a device with a picture on a PC that has none.
pub fn stage(picture: &Picture) {
    READ.lock().unwrap_or_else(|e| e.into_inner()).insert(picture.name().to_string(), Some(picture.clone()));
}

/// The picture a device has in the app's own pictures of its windows, its taskbar strip and its widgets (the
/// examples): the mockups' "hexa", a hexagon in two colors.
pub fn sample() -> Picture {
    const HEXA: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">
<defs><linearGradient id="a" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#FFB547"/>
<stop offset="1" stop-color="#E5397A"/></linearGradient></defs>
<path fill-rule="evenodd" fill="url(#a)" d="M12 1l9.5 5.5v11L12 23l-9.5-5.5v-11zM12 7.4l-4 2.3v4.6l4 2.3 4-2.3V9.7z"/>
</svg>"##;
    Picture::read("hexa.svg", HEXA.as_bytes()).expect("the app's own picture is a picture")
}

/// The file of this name changed or went: it is read anew at its next use.
fn forget(name: &str) {
    READ.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
}

/// Copies a file the user picked into the Icons folder and returns its name there. A file of the same name is
/// replaced: picking it again is how a picture is updated.
pub fn import(source: &Path) -> Result<String, Error> {
    let name = import_into(source, &folder())?;
    forget(&name);
    Ok(name)
}

pub fn import_into(source: &Path, folder: &Path) -> Result<String, Error> {
    let name = source.file_name().and_then(|n| n.to_str()).filter(|n| is_icon_name(n)).ok_or(Error::NotPicture)?;
    let bytes = contents(source)?;
    // Only what can be shown is kept
    Picture::read(name, &bytes)?;
    let target = folder.join(name);
    // Picked from the folder itself: it is there already
    if fs::canonicalize(source).ok().is_some_and(|s| fs::canonicalize(&target).ok() == Some(s)) {
        return Ok(name.to_string());
    }
    let io = |e: std::io::Error| Error::Io(e.to_string());
    fs::create_dir_all(folder).map_err(io)?;
    fs::write(&target, &bytes).map_err(io)?;
    Ok(name.to_string())
}

/// Deletes a picture's copy from the folder: no device names it any more.
pub fn remove(name: &str) {
    if !is_icon_name(name) {
        return;
    }
    forget(name);
    match fs::remove_file(path_of(name)) {
        Ok(()) => log::write(&format!("icon {name} removed")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log::write(&format!("icon {name} not removed: {e}")),
    }
}

/// How many of the screen's pixels a picture shown `size` wide gets at a scale (1.25 at 125%): what the windows'
/// `Picture` element is wide (ui/theme.slint), and the side to ask a picture for.
pub fn side(size: f32, scale: f32) -> u32 {
    (size * scale).round().max(1.0) as u32
}

thread_local! {
    /// The pictures as Slint has them, by picture and side. Slint tells two images apart by their pixels' address,
    /// so a row that shows the same picture as before must be handed the very same image, or every refresh would
    /// change every row.
    static IMAGES: std::cell::RefCell<Vec<(Picture, u32, slint::Image)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A picture for a window, `side` pixels wide (see `side`).
pub fn image(picture: &Picture, side: u32) -> slint::Image {
    /// More than the windows show at once; the oldest go first
    const KEPT: usize = 64;
    IMAGES.with(|images| {
        let mut images = images.borrow_mut();
        if let Some((_, _, image)) = images.iter().find(|(p, s, _)| p == picture && *s == side) {
            return image.clone();
        }
        let pixels = picture.pixels(side);
        let side = side.clamp(1, MAX_DRAWN);
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side, side);
        buffer.make_mut_bytes().copy_from_slice(&pixels);
        let image = slint::Image::from_rgba8_premultiplied(buffer);
        if images.len() >= KEPT {
            images.remove(0);
        }
        images.push((picture.clone(), side, image.clone()));
        image
    })
}

/// The picture of this name for a window, shown `size` wide at a scale; None when the folder has no such picture.
pub fn image_of(name: Option<&str>, size: f32, scale: f32) -> Option<slint::Image> {
    get(name?).map(|picture| image(&picture, side(size, scale)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("batterytray-icons-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A file of `w` by `h` pixels, all of one color (as it is, not multiplied by its alpha).
    fn encoded(w: u32, h: u32, color: [u8; 4], format: image::ImageFormat) -> Vec<u8> {
        let picture = image::RgbaImage::from_pixel(w, h, image::Rgba(color));
        let mut file = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    fn png(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
        encoded(w, h, color, image::ImageFormat::Png)
    }

    fn at(pixels: &[u8], side: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * side + x) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    const RING: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 12" width="24" height="12">
        <rect width="24" height="12" fill="#12B5A6"/></svg>"##;

    #[test]
    fn a_picture_is_a_file_of_a_kind_the_app_reads_by_name() {
        for name in ["hexa.ico", "Wave.PNG", "ring.svg", "логотип.png", "photo.jpg", "Photo.JPEG", "moving.gif"]
        {
            assert!(is_icon_name(name), "{name}");
        }
        // What `image` has no reader of its own for, and what is no picture
        for name in ["phone.heic", "web.avif", "skin.dds", "sound.wav", "notes.txt", "setup.exe"] {
            assert!(!is_icon_name(name), "{name}");
        }
        for name in ["", "png", "..\\hexa.ico", "a/b.png", "C:hexa.ico", ".."] {
            assert!(!is_icon_name(name), "{name}");
        }
        // Everything the "Open" window lists is taken
        let listed = extensions();
        assert_eq!(listed[..5], ["png", "jpg", "jpeg", "svg", "ico"]);
        for extension in &listed {
            assert!(is_icon_name(&format!("a.{extension}")), "{extension}");
        }
        for extension in ["webp", "gif", "bmp", "tif", "tiff", "tga", "qoi", "ppm", "hdr", "exr", "ff", "jfif", "svgz"]
        {
            assert!(listed.contains(&extension), "{extension}");
        }
    }

    #[test]
    fn every_kind_of_picture_is_read() {
        use image::ImageFormat::*;
        let red = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(8, 6, image::Rgba([255, 0, 0, 255])));
        let kinds = [
            ("a.png", Png),
            ("a.jpg", Jpeg),
            ("a.ico", Ico),
            ("a.bmp", Bmp),
            ("a.gif", Gif),
            ("a.webp", WebP),
            ("a.tif", Tiff),
            ("a.tga", Tga),
            ("a.qoi", Qoi),
            ("a.pam", Pnm),
            ("a.hdr", Hdr),
            ("a.exr", OpenExr),
            ("a.ff", Farbfeld),
        ];
        for (name, format) in kinds {
            // Each as its format can hold it: without an alpha, as light, sixteen bits a color
            let picture = match format {
                Jpeg => image::DynamicImage::ImageRgb8(red.to_rgb8()),
                Hdr => image::DynamicImage::ImageRgb32F(red.to_rgb32f()),
                OpenExr => image::DynamicImage::ImageRgba32F(red.to_rgba32f()),
                Farbfeld => image::DynamicImage::ImageRgba16(red.to_rgba16()),
                _ => red.clone(),
            };
            let mut file = std::io::Cursor::new(Vec::new());
            picture.write_to(&mut file, format).unwrap_or_else(|e| panic!("{name}: {e}"));
            let read = Picture::read(name, &file.into_inner()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(read.size(), (8, 6), "{name}");
            let pixel = at(&read.pixels(8), 8, 4, 4);
            assert!(pixel[0] >= 249 && pixel[1] <= 6 && pixel[2] <= 6 && pixel[3] == 255, "{name}: {pixel:?}");
            assert_eq!(at(&read.pixels(8), 8, 4, 0), [0; 4], "{name}: above it, the picture is wider than high");
        }
    }

    #[test]
    fn a_picture_of_light_is_shown_as_a_screen_shows_it() {
        // Half the light: 0.5 in the file, 188 of 255 on a screen
        let grey = image::Rgb32FImage::from_pixel(4, 4, image::Rgb([0.5, 0.5, 0.5]));
        let mut file = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb32F(grey).write_to(&mut file, image::ImageFormat::OpenExr).unwrap();
        let read = Picture::read("grey.exr", &file.into_inner()).unwrap();
        assert_eq!(at(&read.pixels(4), 4, 2, 2), [188, 188, 188, 255]);
    }

    #[test]
    fn a_picked_file_is_copied_into_the_folder() {
        let temp = Temp::new("import");
        let folder = temp.0.join("Icons");
        let source = temp.file("hexa.png", &png(8, 8, [255, 0, 0, 255]));
        assert_eq!(import_into(&source, &folder).as_deref(), Ok("hexa.png"));
        assert_eq!(fs::read(folder.join("hexa.png")).unwrap(), fs::read(&source).unwrap());
        // Picked again after it changed: the copy is replaced
        fs::write(&source, png(8, 8, [0, 255, 0, 255])).unwrap();
        assert_eq!(import_into(&source, &folder).as_deref(), Ok("hexa.png"));
        assert_eq!(fs::read(folder.join("hexa.png")).unwrap(), fs::read(&source).unwrap());
        // Picked from the folder itself: nothing to copy, and nothing lost
        assert_eq!(import_into(&folder.join("hexa.png"), &folder).as_deref(), Ok("hexa.png"));
        assert_eq!(fs::read(folder.join("hexa.png")).unwrap(), fs::read(&source).unwrap());
        // The other two kinds
        let ico = temp.file("old.ico", &encoded(16, 16, [0, 0, 255, 255], image::ImageFormat::Ico));
        let drawing = temp.file("ring.svg", RING.as_bytes());
        assert_eq!(import_into(&ico, &folder).as_deref(), Ok("old.ico"));
        assert_eq!(import_into(&drawing, &folder).as_deref(), Ok("ring.svg"));
    }

    #[test]
    fn what_is_no_picture_or_too_big_stays_out() {
        let temp = Temp::new("refused");
        let folder = temp.0.join("Icons");
        let refused = |name: &str, bytes: &[u8]| import_into(&temp.file(name, bytes), &folder);
        assert_eq!(refused("notes.png", b"just some text"), Err(Error::NotPicture), "a PNG by its name alone");
        assert_eq!(refused("page.svg", b"<html><body/></html>"), Err(Error::NotPicture));
        assert_eq!(refused("phone.heic", &png(4, 4, [1, 2, 3, 255])), Err(Error::NotPicture), "not by its name");
        assert_eq!(refused("notes.tga", b"just some text"), Err(Error::NotPicture), "a TGA by its name alone");
        // An ICO that is a PNG inside, or the other way round, is a picture all the same
        assert_eq!(refused("renamed.ico", &png(4, 4, [1, 2, 3, 255])).as_deref(), Ok("renamed.ico"));
        // A picture's start and then nothing up to a byte past the limit: told by its length, without reading it
        let big = temp.file("big.png", &png(4, 4, [1, 2, 3, 255]));
        fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
        assert_eq!(import_into(&big, &folder), Err(Error::TooBig));
        assert!(matches!(import_into(&temp.0.join("gone.png"), &folder), Err(Error::Io(_))));
        let kept: Vec<_> = fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(kept, ["renamed.ico"], "nothing else got into the folder");
    }

    #[test]
    fn a_picture_is_drawn_whole_in_the_middle_of_its_square() {
        // Twice as wide as high: see-through bands above and below
        let wide = Picture::read("wide.png", &png(64, 32, [255, 0, 0, 255])).unwrap();
        assert_eq!(wide.size(), (64, 32));
        let pixels = wide.pixels(16);
        assert_eq!(pixels.len(), 16 * 16 * 4);
        assert_eq!(at(&pixels, 16, 8, 8), [255, 0, 0, 255]);
        assert_eq!((at(&pixels, 16, 0, 4), at(&pixels, 16, 15, 11)), ([255, 0, 0, 255], [255, 0, 0, 255]));
        assert_eq!((at(&pixels, 16, 8, 3), at(&pixels, 16, 8, 12)), ([0; 4], [0; 4]));
        // The same size again is the same picture, not drawn twice
        assert!(Arc::ptr_eq(&pixels, &wide.pixels(16)));
        // As large as it is, and larger
        assert_eq!(at(&wide.pixels(64), 64, 63, 16), [255, 0, 0, 255]);
        assert_eq!(at(&wide.pixels(128), 128, 64, 64), [255, 0, 0, 255]);
    }

    #[test]
    fn a_photo_is_a_picture_too_and_is_kept_small() {
        // A JPG has no alpha: the whole of its rectangle is the picture
        let photo = image::RgbImage::from_pixel(1600, 1200, image::Rgb([200, 60, 20]));
        let mut file = std::io::Cursor::new(Vec::new());
        photo.write_to(&mut file, image::ImageFormat::Jpeg).unwrap();
        let photo = Picture::read("photo.jpg", &file.into_inner()).unwrap();
        assert_eq!((photo.size(), photo.kept()), ((1600, 1200), Some((256, 192))));
        let pixel = at(&photo.pixels(32), 32, 16, 16);
        let near = |got: u8, want: u8| got.abs_diff(want) <= 6;
        assert!(near(pixel[0], 200) && near(pixel[1], 60) && near(pixel[2], 20) && pixel[3] == 255, "{pixel:?}");
        assert_eq!(at(&photo.pixels(32), 32, 16, 2), [0; 4], "above it: the picture is wider than high");
        // A picture no larger than that is kept as it is
        let small = Picture::read("small.png", &png(256, 64, [1, 2, 3, 255])).unwrap();
        assert_eq!(small.kept(), Some((256, 64)));
        let tall = Picture::read("tall.png", &png(10, 2000, [1, 2, 3, 255])).unwrap();
        assert_eq!((tall.size(), tall.kept()), ((10, 2000), Some((1, 256))));
    }

    #[test]
    fn a_see_through_color_stays_multiplied_by_its_alpha() {
        let glass = Picture::read("glass.png", &png(32, 32, [255, 128, 0, 128])).unwrap();
        for side in [8, 32, 48] {
            let pixel = at(&glass.pixels(side), side, side / 2, side / 2);
            assert_eq!(pixel, [128, 64, 0, 128], "{side}");
        }
    }

    #[test]
    fn an_svg_is_drawn_at_the_size_asked() {
        let ring = Picture::read("ring.svg", RING.as_bytes()).unwrap();
        assert_eq!(ring.size(), (24, 12));
        for side in [16, 40] {
            let pixels = ring.pixels(side);
            assert_eq!(at(&pixels, side, side / 2, side / 2), [0x12, 0xB5, 0xA6, 255], "{side}");
            assert_eq!(at(&pixels, side, side / 2, 1), [0; 4], "{side}: above it");
        }
    }

    #[test]
    fn the_apps_own_picture_is_a_picture() {
        let hexa = sample();
        assert_eq!((hexa.name(), hexa.size()), ("hexa.svg", (24, 24)));
        let pixels = hexa.pixels(48);
        // The hexagon has a hole in its middle and color around it
        assert_eq!(at(&pixels, 48, 24, 24), [0; 4]);
        assert_eq!(at(&pixels, 48, 24, 6)[3], 255);
    }

    #[test]
    fn two_pictures_are_equal_when_they_are_one() {
        let file = png(4, 4, [9, 9, 9, 255]);
        let one = Picture::read("a.png", &file).unwrap();
        assert!(one == one.clone());
        assert!(one != Picture::read("a.png", &file).unwrap(), "read again, as after its file was replaced");
    }

    #[test]
    fn a_picture_gets_whole_pixels_at_every_scale() {
        assert_eq!([side(20.0, 1.0), side(20.0, 1.25), side(16.0, 1.5), side(17.0, 1.25)], [20, 25, 24, 21]);
        assert_eq!(side(16.0, 0.01), 1);
    }
}
