//! The flyout that a device has connected (issue #65): a card in the bottom right corner of the primary screen, 16 px
//! in from its edges, where the reminder and Windows' own notices come; as wide as the reminder, and 8 px above it
//! while it is open, so the two stand in one column. It slides in from the right and fades in, stays for
//! `Countdown::SHOWN` (the pointer over it, or its menu, stops the time; once the pointer leaves, at least
//! `Countdown::AFTER_HOVER` more) and fades out. It never takes focus. A click opens the app, the cross closes it, a
//! right click opens a native menu. Windows' "Animation effects" off, nothing moves or fades: it is there, then gone.
//!
//! What it shows, and when, is the app's (app.rs, rows::ConnectWatcher); this is the window. Like the reminder it is
//! made anew for each appearance: winit shows a window without activating it only the first time.

use crate::gui::{self, ConnectRow, ConnectWindow, Kind};
use crate::loc::{t, tf};
use crate::overlay::Rect;
use crate::reading::DeviceKind;
use crate::theme;
use crate::view::Tone;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetCursorPos, GetLayeredWindowAttributes, GetWindowRect, IsWindowVisible,
};

type Rgb = (u8, u8, u8);

/// A device the flyout names.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub level: Option<i32>,
    pub estimate: bool,
    pub charging: bool,
    pub tone: Tone,
}

impl Shown {
    /// "64%", "≈48%", or nothing while the level isn't known
    fn level_text(&self) -> String {
        self.level.map(|l| format!("{}{l}%", if self.estimate { "≈" } else { "" })).unwrap_or_default()
    }
}

/// The rows it has room for; the rest are "and N more".
const ROWS: usize = 3;
const WIDTH: f32 = 376.0;
/// From the work area's edges, as the reminder
const MARGIN: f32 = 16.0;
/// Between it and the reminder under it
const GAP: f32 = 8.0;
/// How far it slides in from
const SLIDE: f32 = 16.0;
const SLIDE_IN: Duration = Duration::from_millis(200);
const FADE_OUT: Duration = Duration::from_millis(150);
/// Moving to another place: the reminder came or went under it, it grew a row
const MOVE: Duration = Duration::from_millis(200);
/// How often it looks at the pointer, its place and its time; often enough for a smooth slide
const TICK: Duration = Duration::from_millis(15);

/// How long it stays: `SHOWN` in sight; the time stands while it is held (the pointer over it, its menu open), and
/// once that ends at least `AFTER_HOVER` is left. A device added starts it again.
#[derive(Debug)]
pub struct Countdown {
    left: Duration,
    held: bool,
    last: Option<Instant>,
}

impl Default for Countdown {
    fn default() -> Self {
        Self { left: Self::SHOWN, held: false, last: None }
    }
}

impl Countdown {
    pub const SHOWN: Duration = Duration::from_secs(4);
    pub const AFTER_HOVER: Duration = Duration::from_secs(2);

    pub fn restart(&mut self) {
        self.left = Self::SHOWN;
    }

    /// One look at the clock while it is in sight; true once its time is up.
    pub fn tick(&mut self, now: Instant, held: bool) -> bool {
        let last = self.last.replace(now);
        if held {
            self.held = true;
            return false;
        }
        if std::mem::take(&mut self.held) {
            self.left = self.left.max(Self::AFTER_HOVER);
        } else if let Some(last) = last {
            self.left = self.left.saturating_sub(now.saturating_duration_since(last));
        }
        self.left.is_zero()
    }
}

/// Where the window goes, and how opaque, from one point to another in a given time, slowing down at the end.
#[derive(Clone, Copy, Debug)]
struct Motion {
    from: (f32, f32, f32),
    to: (f32, f32, f32),
    start: Instant,
    length: Duration,
}

impl Motion {
    /// Where it is at `now`, and whether it has arrived.
    fn at(&self, now: Instant) -> ((i32, i32, u8), bool) {
        let done = if self.length.is_zero() {
            1.0
        } else {
            (now.saturating_duration_since(self.start).as_secs_f32() / self.length.as_secs_f32()).min(1.0)
        };
        // Ease out, cubic: fast at first, gently into place (Windows' own flyouts do the same)
        let k = 1.0 - (1.0 - done).powi(3);
        let mix = |a: f32, b: f32| a + (b - a) * k;
        let (x, y, alpha) = (mix(self.from.0, self.to.0), mix(self.from.1, self.to.1), mix(self.from.2, self.to.2));
        ((x.round() as i32, y.round() as i32, alpha.round().clamp(0.0, 255.0) as u8), done >= 1.0)
    }
}

/// What the timers share with the view.
#[derive(Default)]
struct Life {
    /// Shown, waiting for its real size before it is seen
    revealing: Cell<bool>,
    /// Fading out; then `gone`
    closing: Cell<bool>,
    gone: Cell<bool>,
    /// Its menu is open: its time stands
    held: Cell<bool>,
    /// Its time is up, and the app has been asked to close it
    expired: Cell<bool>,
    countdown: RefCell<Countdown>,
    motion: Cell<Option<Motion>>,
    /// Where it stands and how opaque, as last set
    at: Cell<Option<(i32, i32, u8)>>,
    /// Its height at the last look: a new one keeps its bottom edge where it was
    height: Cell<Option<i32>>,
    /// The place it should be in at the last look: a place is gone to once two looks in a row agree on it
    wanted: Cell<Option<(i32, i32)>>,
}

pub struct ConnectView {
    pub ui: ConnectWindow,
    shown: Vec<Shown>,
    rows: Rc<VecModel<ConnectRow>>,
    life: Rc<Life>,
    reveal_timer: Rc<slint::Timer>,
    _tick: slint::Timer,
    _keep_on_top: slint::Timer,
}

impl ConnectView {
    /// A flyout, not shown yet. `open`: a click on it; `close`: the cross, or its time is up; `menu`: a right click,
    /// with the row under the pointer (-1 for none). Each is called from the event loop, the app's state free.
    pub fn new(
        open: impl Fn() + 'static,
        close: impl Fn() + 'static,
        menu: impl Fn(i32) + 'static,
    ) -> Result<Self, slint::PlatformError> {
        let ui = gui::create(Kind::Connect, ConnectWindow::new)?;
        gui::setup_texts(&ui.global::<gui::T>());
        gui::set_theme(&ui, theme::current().apps_light);
        apply_contrast(&ui);
        let rows = Rc::new(VecModel::default());
        ui.set_rows(ModelRc::from(rows.clone()));
        let (open, close, menu) = (Rc::new(open), Rc::new(close), Rc::new(menu));
        ui.on_open(later(open));
        let close_now = later(close.clone());
        ui.on_dismiss(close_now);
        ui.on_menu(move |index| {
            let menu = menu.clone();
            slint::Timer::single_shot(Duration::ZERO, move || menu(index));
        });
        let life = Rc::new(Life::default());
        let reveal_timer = Rc::new(slint::Timer::default());

        // Shown but unseen: whenever its size changes, it is seen once that size has stayed for a moment
        let weak = ui.as_weak();
        let (l, timer) = (life.clone(), Rc::downgrade(&reveal_timer));
        ui.window().on_winit_window_event(move |_, event| {
            use slint::winit_030::winit::event::WindowEvent;
            if matches!(event, WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }) {
                if let (Some(ui), Some(timer)) = (weak.upgrade(), timer.upgrade()) {
                    if l.revealing.get() {
                        reveal_after(&timer, &ui, &l, 40);
                    } else {
                        keep_bottom(&ui, &l);
                    }
                }
            }
            slint::winit_030::EventResult::Propagate
        });

        // Its whole life: the slide and the fades, its place (above the reminder when one is open), the pointer, its time
        let tick = slint::Timer::default();
        let (weak, l) = (ui.as_weak(), life.clone());
        tick.start(slint::TimerMode::Repeated, TICK, move || {
            let Some(ui) = weak.upgrade() else { return };
            if l.revealing.get() || l.gone.get() || !ui.window().is_visible() {
                return;
            }
            let now = Instant::now();
            step(&ui, &l, now);
            if l.closing.get() {
                return;
            }
            let over = pointer_over(&ui);
            ui.set_hot(over);
            // Its time is up: the app is asked once to close it
            if !l.expired.get() && l.countdown.borrow_mut().tick(now, over || l.held.get()) {
                l.expired.set(true);
                let close = close.clone();
                slint::Timer::single_shot(Duration::ZERO, move || close());
            }
        });
        let keep_on_top = slint::Timer::default();
        let weak = ui.as_weak();
        // Full-screen apps and other topmost windows can push it back
        keep_on_top.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            if let Some(ui) = weak.upgrade() {
                gui::keep_on_top(ui.window());
            }
        });
        Ok(Self { ui, shown: Vec::new(), rows, life, reveal_timer, _tick: tick, _keep_on_top: keep_on_top })
    }

    /// The devices it names, in the order they came. A device it didn't name yet starts its time again.
    pub fn set(&mut self, shown: Vec<Shown>) {
        if shown.iter().any(|s| !self.shown.iter().any(|o| o.id == s.id)) {
            self.life.countdown.borrow_mut().restart();
        }
        let rows: Vec<ConnectRow> = shown
            .iter()
            .take(ROWS)
            .map(|s| ConnectRow {
                glyph: crate::main_view::glyph(s.kind).into(),
                name: s.name.clone().into(),
                level: s.level_text().into(),
                tone: s.tone.index(),
                charging: s.charging,
            })
            .collect();
        // As many rows as before: changed where they differ, so a row under the pointer keeps its hover and a press
        if rows.len() == self.rows.row_count() {
            for (i, row) in rows.into_iter().enumerate() {
                if self.rows.row_data(i).as_ref() != Some(&row) {
                    self.rows.set_row_data(i, row);
                }
            }
        } else {
            self.rows.set_vec(rows);
        }
        let more = shown.len().saturating_sub(ROWS);
        self.ui.set_more(if more > 0 { tf("connect.more", &[&more]) } else { String::new() }.into());
        self.ui.set_said(said(&shown).into());
        self.shown = shown;
    }

    /// Tells a screen reader about devices that joined the flyout while it was seen (its first ones are told as it
    /// comes).
    pub fn announce_added(&self, added: &[Shown]) {
        let life = &self.life;
        if added.is_empty() || life.revealing.get() || life.closing.get() || !self.ui.window().is_visible() {
            return;
        }
        if let Some(hwnd) = gui::hwnd(self.ui.window()) {
            announce(hwnd, &said(added));
        }
    }

    /// The devices it names: the app keeps them up to date while it is seen.
    pub fn shown(&self) -> &[Shown] {
        &self.shown
    }

    pub fn ids(&self) -> Vec<String> {
        self.shown.iter().map(|s| s.id.clone()).collect()
    }

    /// Shows it: unseen at first, in its place by the size Slint guesses, then seen once it has its real one.
    pub fn show(&self) {
        if self.ui.window().is_visible() {
            return;
        }
        let (area, scale) = gui::primary_monitor();
        let (w, h) = ((WIDTH * scale).round() as i32, (self.ui.get_content_height() * scale).round() as i32);
        let margin = (MARGIN * scale).round() as i32;
        self.ui.window().set_position(slint::PhysicalPosition::new(area.right - w - margin, area.bottom - h - margin));
        self.life.revealing.set(true);
        let _ = self.ui.show();
        reveal_after(&self.reveal_timer, &self.ui, &self.life, 80);
    }

    /// Its menu is open (or closed again): its time stands meanwhile. Closed, the window forgets the pointer that
    /// went to the menu, so nothing in it stays lit.
    pub fn hold(&self, held: bool) {
        self.life.held.set(held);
        if !held {
            self.ui.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
    }

    /// Fades it out; `gone` once it has.
    pub fn close(&self) {
        let life = &self.life;
        if life.closing.replace(true) || life.gone.get() {
            return;
        }
        let at = life.at.get();
        match at {
            Some((x, y, alpha)) if gui::animations_on() && !life.revealing.get() && self.ui.window().is_visible() => {
                life.motion.set(Some(Motion {
                    from: (x as f32, y as f32, alpha as f32),
                    to: (x as f32, y as f32, 0.0),
                    start: Instant::now(),
                    length: FADE_OUT,
                }));
            }
            _ => self.hide_now(),
        }
    }

    /// Gone at once (another one takes its place, the app is closing).
    pub fn hide_now(&self) {
        self.life.closing.set(true);
        self.life.gone.set(true);
        self.reveal_timer.stop();
        let _ = self.ui.hide();
    }

    /// It has faded out: the app may let it go.
    pub fn gone(&self) -> bool {
        self.life.gone.get()
    }

    pub fn closing(&self) -> bool {
        self.life.closing.get()
    }

    /// The app mode or the contrast theme changed: the window follows, its border too once it is seen.
    pub fn follow_theme(&self) {
        gui::fade_theme(&self.ui, theme::current().apps_light);
        apply_contrast(&self.ui);
        if self.ui.window().is_visible() && !self.life.revealing.get() {
            gui::set_border(self.ui.window(), Some(border()));
        }
    }

    /// A language picked in the settings: the window's own texts follow, and the ones made here are made again.
    pub fn set_language(&mut self) {
        self.ui.global::<gui::T>().set_lang(crate::loc::current().into());
        let shown = std::mem::take(&mut self.shown);
        self.set(shown);
    }

    /// Where it is on the screen, for the overlay to stay clear of it.
    pub fn bounds(&self) -> Option<Rect> {
        if !self.ui.window().is_visible() || self.life.gone.get() {
            return None;
        }
        let r = screen_rect(&self.ui)?;
        Some(Rect { x: r.left as f64, y: r.top as f64, w: (r.right - r.left) as f64, h: (r.bottom - r.top) as f64 })
    }
}

impl Drop for ConnectView {
    fn drop(&mut self) {
        let _ = self.ui.hide();
    }
}

/// A callback of the window's, called once the event loop gets to it: never while the app is in the middle of
/// something (the window's own events come while it may be).
fn later(f: Rc<impl Fn() + 'static>) -> impl Fn() + 'static {
    move || {
        let f = f.clone();
        slint::Timer::single_shot(Duration::ZERO, move || f());
    }
}

/// What a screen reader says: "Connected: Razer Barracuda X, 64%; Attack Shark R3, 37%"
fn said(shown: &[Shown]) -> String {
    let names: Vec<String> = shown
        .iter()
        .map(|s| match s.level {
            Some(_) => format!("{}, {}", s.name, s.level_text()),
            None => s.name.clone(),
        })
        .collect();
    tf("connect.said", &[&names.join("; ")])
}

/// One step of its life: a new height kept growing upwards, the motion under way gone on with (or sent on to a place
/// that has changed meanwhile), or a motion to its place if it isn't there.
fn step(ui: &ConnectWindow, life: &Life, now: Instant) {
    let closing = life.closing.get();
    keep_bottom(ui, life);
    // Where it should be, once two looks in a row agree: a size or a reminder that lasts a moment moves nothing
    let target = if closing { None } else { target(ui) };
    let wanted = target.filter(|&t| life.wanted.replace(Some(t)) == Some(t));
    if let Some(motion) = life.motion.get() {
        let (at, arrived) = motion.at(now);
        let heading = (motion.to.0.round() as i32, motion.to.1.round() as i32);
        match wanted {
            // On from where it is now to where it should be now, fading in still if it was
            Some(place) if place != heading => {
                let to = (place.0 as f32, place.1 as f32, motion.to.2);
                let from = (at.0 as f32, at.1 as f32, at.2 as f32);
                life.motion.set(Some(Motion { from, to, start: now, length: length(MOVE) }));
                put(ui, life, at);
            }
            _ => {
                put(ui, life, at);
                if arrived {
                    life.motion.set(None);
                    if closing {
                        life.gone.set(true);
                        let _ = ui.hide();
                    }
                }
            }
        }
        return;
    }
    let (Some(place), Some((x, y, alpha))) = (wanted, life.at.get()) else { return };
    if (x, y) != place {
        let to = (place.0 as f32, place.1 as f32, alpha as f32);
        life.motion.set(Some(Motion {
            from: (x as f32, y as f32, alpha as f32),
            to,
            start: now,
            length: length(MOVE),
        }));
        step(ui, life, now);
    }
}

/// A row more or less: the window grew or shrank from its top edge, and goes back onto its bottom one at once, so it
/// never covers the reminder under it. From the resize itself, before the window is drawn at its new size, and at
/// each step.
fn keep_bottom(ui: &ConnectWindow, life: &Life) {
    let Some((r, _)) = gui::window_rect(ui.window()) else { return };
    let h = r.bottom - r.top;
    let (Some(old), Some((x, y, alpha))) = (life.height.replace(Some(h)), life.at.get()) else { return };
    if old == h || life.closing.get() {
        return;
    }
    let shift = old - h;
    put(ui, life, (x, y + shift, alpha));
    if let Some(mut motion) = life.motion.get() {
        motion.from.1 += shift as f32;
        motion.to.1 += shift as f32;
        life.motion.set(Some(motion));
    }
}

/// How long a motion takes: none while Windows' animations are off.
fn length(motion: Duration) -> Duration {
    if gui::animations_on() {
        motion
    } else {
        Duration::ZERO
    }
}

/// Moves the window and sets its opacity, only what changed.
fn put(ui: &ConnectWindow, life: &Life, (x, y, alpha): (i32, i32, u8)) {
    let before = life.at.replace(Some((x, y, alpha)));
    if before.map(|(bx, by, _)| (bx, by)) != Some((x, y)) {
        gui::move_window(ui.window(), x, y);
    }
    if before.map(|(_, _, a)| a) != Some(alpha) {
        gui::set_alpha(ui.window(), alpha);
    }
}

/// Its place: the bottom right corner of the primary screen's work area, or above the reminder there.
fn target(ui: &ConnectWindow) -> Option<(i32, i32)> {
    let (r, scale) = gui::window_rect(ui.window())?;
    let area = gui::primary_work_area();
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let margin = (MARGIN * scale).round() as i32;
    let x = area.right - w - margin;
    let mut y = area.bottom - h - margin;
    if let Some(top) = reminder_top() {
        y = y.min(top - (GAP * scale).round() as i32 - h);
    }
    Some((x, y.max(area.top)))
}

/// The top of the highest reminder window on the screen (the real one or the sample), if one is shown.
fn reminder_top() -> Option<i32> {
    let class = crate::win::wide(gui::REMINDER_CLASS);
    let mut top: Option<i32> = None;
    let mut after: Option<HWND> = None;
    // A handful at most: the reminder and the sample one
    for _ in 0..8 {
        let found =
            unsafe { FindWindowExW(None, after, windows::core::PCWSTR(class.as_ptr()), windows::core::PCWSTR::null()) };
        let Ok(hwnd) = found else { break };
        if hwnd.is_invalid() {
            break;
        }
        after = Some(hwnd);
        // Only one that is drawn: until then it stands at a guessed place, waiting for its real size
        let mut r = RECT::default();
        let mut alpha = 0u8;
        let drawn = unsafe {
            IsWindowVisible(hwnd).as_bool()
                && GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), None).is_ok()
                && alpha > 0
                && GetWindowRect(hwnd, &mut r).is_ok()
        };
        if drawn {
            top = Some(top.map_or(r.top, |t| t.min(r.top)));
        }
    }
    top
}

/// In ms, unless its size changes again first: into its place and seen - sliding in from the right as it fades in.
/// Windows creates the window only once the event loop gets to it after show(); until then this waits for it.
fn reveal_after(timer: &Rc<slint::Timer>, ui: &ConnectWindow, life: &Rc<Life>, ms: u64) {
    let weak = ui.as_weak();
    // Weakly: a timer keeps its callback until it is dropped itself, and a strong one there would keep it for good
    let (again, life) = (Rc::downgrade(timer), life.clone());
    timer.start(slint::TimerMode::SingleShot, Duration::from_millis(ms), move || {
        let (Some(ui), Some(again)) = (weak.upgrade(), again.upgrade()) else { return };
        if gui::hwnd(ui.window()).is_none() {
            reveal_after(&again, &ui, &life, 20);
            return;
        }
        if !life.revealing.replace(false) {
            return;
        }
        let Some((x, y)) = target(&ui) else { return };
        gui::set_border(ui.window(), Some(border()));
        let rect = gui::window_rect(ui.window());
        let scale = rect.map_or(1.0, |(_, s)| s);
        life.height.set(rect.map(|(r, _)| r.bottom - r.top));
        life.wanted.set(Some((x, y)));
        let now = Instant::now();
        if gui::animations_on() {
            let from = ((x as f32 + SLIDE * scale).round(), y as f32, 0.0);
            put(&ui, &life, (from.0 as i32, y, 0));
            let to = (x as f32, y as f32, 255.0);
            life.motion.set(Some(Motion { from, to, start: now, length: SLIDE_IN }));
        } else {
            put(&ui, &life, (x, y, 255));
        }
        if let Some(hwnd) = gui::hwnd(ui.window()) {
            announce(hwnd, &ui.get_said());
        }
    });
}

/// The window's border, as the reminder's: neutral. In a contrast theme, the theme's text colour.
fn border() -> Rgb {
    if let Some(contrast) = contrast_colors() {
        return contrast.text;
    }
    if theme::current().apps_light {
        (0xC5, 0xC5, 0xC5)
    } else {
        (0x3F, 0x3F, 0x3F)
    }
}

/// A contrast theme's colours for the window: its background, its text, and what is marked (the cross's plate) with
/// its own text colour.
fn apply_contrast(ui: &ConnectWindow) {
    let colors = contrast_colors();
    ui.set_contrast(colors.is_some());
    if let Some(Contrast { window, text, hot, hot_text }) = colors {
        let color = |(r, g, b): Rgb| slint::Color::from_rgb_u8(r, g, b);
        ui.set_hc_window(color(window));
        ui.set_hc_text(color(text));
        ui.set_hc_hot(color(hot));
        ui.set_hc_hot_text(color(hot_text));
    }
}

/// A contrast theme's colours: the window's and its text's, the highlight's and the text on it.
struct Contrast {
    window: Rgb,
    text: Rgb,
    hot: Rgb,
    hot_text: Rgb,
}

/// The contrast theme's colours; None without one.
fn contrast_colors() -> Option<Contrast> {
    use windows::Win32::Graphics::Gdi::{
        GetSysColor, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, SYS_COLOR_INDEX,
    };
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    unsafe {
        let mut info = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
        let asked = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            info.cbSize,
            Some(&mut info as *mut HIGHCONTRASTW as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if asked.is_err() || info.dwFlags.0 & HCF_HIGHCONTRASTON.0 == 0 {
            return None;
        }
        let color = |index: SYS_COLOR_INDEX| {
            let c = GetSysColor(index);
            (c as u8, (c >> 8) as u8, (c >> 16) as u8)
        };
        Some(Contrast {
            window: color(COLOR_WINDOW),
            text: color(COLOR_WINDOWTEXT),
            hot: color(COLOR_HIGHLIGHT),
            hot_text: color(COLOR_HIGHLIGHTTEXT),
        })
    }
}

/// Tells a screen reader what the flyout says: it never has the focus, so nothing would read it otherwise.
/// UiaRaiseNotificationEvent came with Windows 10 1709: it is looked up as the app runs, so the app still starts on an
/// older Windows (an import of it would keep the exe from loading there), which just says nothing.
fn announce(hwnd: HWND, text: &str) {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use windows::core::{s, w, Interface, BSTR, HRESULT};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::Accessibility::{
        NotificationKind_Other, NotificationProcessing_ImportantMostRecent, UiaClientsAreListening,
        UiaHostProviderFromHwnd,
    };
    type Raise = unsafe extern "system" fn(*mut c_void, i32, i32, *const u16, *const u16) -> HRESULT;
    static RAISE: OnceLock<Option<Raise>> = OnceLock::new();
    let raise = *RAISE.get_or_init(|| unsafe {
        let module = GetModuleHandleW(w!("uiautomationcore.dll")).or_else(|_| LoadLibraryW(w!("uiautomationcore.dll")));
        let found = GetProcAddress(module.ok()?, s!("UiaRaiseNotificationEvent"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Raise>(found))
    });
    let Some(raise) = raise else { return };
    unsafe {
        if !UiaClientsAreListening().as_bool() {
            return;
        }
        if let Ok(provider) = UiaHostProviderFromHwnd(hwnd) {
            let (text, activity) = (BSTR::from(text), BSTR::from("BatteryTray.Connected"));
            let _ = raise(
                provider.as_raw(),
                NotificationKind_Other.0,
                NotificationProcessing_ImportantMostRecent.0,
                text.as_ptr(),
                activity.as_ptr(),
            );
        }
    }
}

fn screen_rect(ui: &ConnectWindow) -> Option<RECT> {
    let hwnd = gui::hwnd(ui.window())?;
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r).ok()? };
    Some(r)
}

/// The pointer is over the window (it never gets the focus, so its hover is asked of Windows).
fn pointer_over(ui: &ConnectWindow) -> bool {
    let Some(r) = screen_rect(ui) else { return false };
    let mut p = POINT::default();
    let found = unsafe { GetCursorPos(&mut p).is_ok() };
    found && (r.left..r.right).contains(&p.x) && (r.top..r.bottom).contains(&p.y)
}

/// What was chosen in the flyout's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuChoice {
    Open,
    /// The device's own switch: flipped
    Device,
    /// The switch for every device: off now
    All,
    Settings,
}

const MENU_OPEN: usize = 1;
const MENU_DEVICE: usize = 2;
const MENU_ALL: usize = 3;
const MENU_SETTINGS: usize = 4;

/// The flyout's menu at the pointer: open the app, the device's switch (its name and whether it is on; when a row was
/// right-clicked, or the flyout has one), the switch for every device, the settings. Owned by the app's hidden window,
/// so the flyout isn't activated by it. It runs a loop of its own until it closes, so the app's state has to be free
/// meanwhile. A switch flipped, or nothing chosen: the app the user was in gets the keyboard back.
pub fn show_menu(owner: HWND, device: Option<(&str, bool)>) -> Option<MenuChoice> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetForegroundWindow, IsWindow, PostMessageW, SetForegroundWindow,
        SetMenuDefaultItem, TrackPopupMenuEx, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WM_NULL,
    };
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let open = crate::win::wide(&t("widget.menu.open"));
        // A "&" in a name would underline the letter after it
        let one = device.map(|(name, on)| (crate::win::wide(&tf("connect.device", &[&name.replace('&', "&&")])), on));
        let all = crate::win::wide(&t("connect.toggle"));
        let settings = crate::win::wide(&t("connect.settings"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, PCWSTR(open.as_ptr()));
        let _ = SetMenuDefaultItem(menu, MENU_OPEN as u32, 0);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        if let Some((one, on)) = &one {
            let checked = if *on { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, MF_STRING | checked, MENU_DEVICE, PCWSTR(one.as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_STRING | MF_CHECKED, MENU_ALL, PCWSTR(all.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, PCWSTR(settings.as_ptr()));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let before = GetForegroundWindow();
        // Without this the menu stays open when clicking elsewhere
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, at.x, at.y, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, Default::default(), Default::default());
        let _ = DestroyMenu(menu);
        let choice = match chosen.0 as usize {
            MENU_OPEN => Some(MenuChoice::Open),
            MENU_DEVICE => Some(MenuChoice::Device),
            MENU_ALL => Some(MenuChoice::All),
            MENU_SETTINGS => Some(MenuChoice::Settings),
            _ => None,
        };
        // Nothing to open: the keyboard goes back where it was
        if !matches!(choice, Some(MenuChoice::Open | MenuChoice::Settings))
            && !before.is_invalid()
            && IsWindow(Some(before)).as_bool()
        {
            let _ = SetForegroundWindow(before);
        }
        choice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_stays_four_seconds_and_the_pointer_holds_it() {
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        let mut c = Countdown::default();
        assert!(!c.tick(at(0), false));
        assert!(!c.tick(at(3000), false));
        // The pointer comes at 3 s and stays a minute: the time stands
        assert!(!c.tick(at(3010), true));
        assert!(!c.tick(at(63_000), true));
        // It leaves: two seconds more, not the one that was left
        assert!(!c.tick(at(63_010), false));
        assert!(!c.tick(at(64_900), false));
        assert!(c.tick(at(65_100), false));
    }

    #[test]
    fn a_device_added_starts_its_time_again() {
        let t = Instant::now();
        let mut c = Countdown::default();
        c.tick(t, false);
        assert!(!c.tick(t + Duration::from_millis(3500), false));
        c.restart();
        assert!(!c.tick(t + Duration::from_millis(7000), false));
        assert!(c.tick(t + Duration::from_millis(7600), false));
    }

    #[test]
    fn a_motion_slows_into_its_end_and_stays_there() {
        let t = Instant::now();
        let m = Motion { from: (116.0, 50.0, 0.0), to: (100.0, 50.0, 255.0), start: t, length: SLIDE_IN };
        assert_eq!(m.at(t), ((116, 50, 0), false));
        let ((half_x, _, half_alpha), _) = m.at(t + SLIDE_IN / 2);
        // Most of the way at half the time
        assert!(half_x <= 103 && half_alpha >= 220, "{half_x} {half_alpha}");
        assert_eq!(m.at(t + SLIDE_IN), ((100, 50, 255), true));
        assert_eq!(m.at(t + SLIDE_IN * 3), ((100, 50, 255), true));
        // No time to take: there at once
        let jump = Motion { length: Duration::ZERO, ..m };
        assert_eq!(jump.at(t), ((100, 50, 255), true));
    }

    #[test]
    fn a_screen_reader_hears_each_device_and_its_level() {
        crate::loc::set("en");
        let device = |name: &str, level: Option<i32>| Shown {
            id: name.into(),
            name: name.into(),
            kind: DeviceKind::Headset,
            level,
            estimate: false,
            charging: false,
            tone: Tone::Good,
        };
        assert_eq!(said(&[device("Barracuda", Some(64))]), "Connected: Barracuda, 64%");
        assert_eq!(said(&[device("A", Some(5)), device("B", None)]), "Connected: A, 5%; B");
    }
}
