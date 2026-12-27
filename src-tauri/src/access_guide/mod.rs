//! Full Disk Access by drag and drop.
//!
//! macOS has no way to ask for Full Disk Access, but its list accepts an app dropped on it. While
//! System Settings is in front, a card sits under it holding the app to drag, and an animation
//! shows the move. The card never takes focus, so System Settings stays the active window.

mod card;
mod demo;
mod geometry;
mod settings_window;
mod tile;

use std::cell::RefCell;
use std::path::Path;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFloatingWindowLevel, NSPanel, NSScreen, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer, NSURL,
};

use card::Card;
use demo::Demo;
use tile::DragEvent;

const TICKS_PER_SECOND: u32 = 30;
/// System Settings can take a while to open, above all right after a restart.
const OPENING_TICKS: u32 = 30 * TICKS_PER_SECOND;
/// Starting the animation while the window still moves would make it jump.
const SETTLED_TICKS: u32 = TICKS_PER_SECOND / 4;

/// What the rest of the app hears about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The list took the app. macOS may still ask for a password and a restart.
    Dropped,
    Refused,
    /// The user closed the card.
    Dismissed,
    /// System Settings was closed, or never opened.
    SettingsClosed,
}

type OnProgress = Box<dyn Fn(Progress)>;

enum Event {
    Drag(DragEvent),
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Showing,
    Dragging,
    Dropped,
}

type Events = Rc<RefCell<Vec<Event>>>;

struct Guide {
    mtm: MainThreadMarker,
    card: Card,
    card_panel: Retained<NSPanel>,
    demo: Demo,
    demo_panel: Retained<NSPanel>,
    /// Handled on the next tick, so no view is freed while AppKit still calls it.
    events: Events,
    phase: Phase,
    settings: Option<NSRect>,
    still_ticks: u32,
    waiting_ticks: u32,
    was_seen: bool,
    timer: Retained<NSTimer>,
    on_progress: OnProgress,
}

thread_local! {
    static GUIDE: RefCell<Option<Guide>> = const { RefCell::new(None) };
}

/// Shows the guide for `app` as soon as System Settings is in front. Main thread only.
pub fn show(app: &Path, on_progress: OnProgress) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let guide = Guide::new(mtm, app, on_progress);
    // the old one, if any, is closed after the borrow ends
    let replaced = GUIDE.with_borrow_mut(|current| current.replace(guide));
    drop(replaced);
}

/// Returns whether the guide was open. Main thread only.
pub fn hide() -> bool {
    GUIDE.with_borrow_mut(Option::take).is_some()
}

fn tick() {
    let ended = GUIDE.with(|guide| {
        // AppKit may run the timer again while a tick is still working; that one is skipped
        let mut guide = guide.try_borrow_mut().ok()?;
        let end = guide.as_mut()?.tick()?;
        guide.take().map(|guide| (guide, end))
    });
    if let Some((mut guide, end)) = ended {
        let on_progress = std::mem::replace(&mut guide.on_progress, Box::new(|_| {}));
        drop(guide);
        on_progress(end);
    }
}

impl Guide {
    fn new(mtm: MainThreadMarker, app: &Path, on_progress: OnProgress) -> Self {
        let app = NSURL::fileURLWithPath(&NSString::from_str(&app.to_string_lossy()));
        let events = Events::default();

        let (on_drag, on_close) = (events.clone(), events.clone());
        let card = Card::new(
            mtm,
            app.clone(),
            Box::new(move |event| on_drag.borrow_mut().push(Event::Drag(event))),
            Box::new(move || on_close.borrow_mut().push(Event::Close)),
        );
        let card_panel = panel(mtm, card::SIZE);
        card_panel.setHasShadow(true);
        card_panel.setContentView(Some(&card.view));

        let demo_panel = panel(mtm, card::SIZE);
        demo_panel.setIgnoresMouseEvents(true);
        let canvas = NSView::new(mtm);
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&app.path().unwrap_or_default());
        let demo = Demo::new(&canvas, &icon);
        demo_panel.setContentView(Some(&canvas));

        Self {
            mtm,
            card,
            card_panel,
            demo,
            demo_panel,
            events,
            phase: Phase::Showing,
            settings: None,
            still_ticks: 0,
            waiting_ticks: 0,
            was_seen: false,
            timer: start_timer(),
            on_progress,
        }
    }

    /// Returns how the guide ended, once it has.
    fn tick(&mut self) -> Option<Progress> {
        let events = self.events.take();
        for event in events {
            match event {
                Event::Close => return Some(Progress::Dismissed),
                Event::Drag(DragEvent::Started) => self.drag_started(),
                Event::Drag(DragEvent::Ended { accepted, at }) => self.drag_ended(accepted, at),
            }
        }

        let Some(settings) = settings_window::frame(self.mtm) else {
            self.disappear();
            return self.gave_up().then_some(Progress::SettingsClosed);
        };
        self.was_seen = true;
        self.waiting_ticks = 0;
        if self.settings == Some(settings) {
            self.still_ticks = self.still_ticks.saturating_add(1);
        } else {
            self.follow(settings);
        }
        if self.still_ticks == SETTLED_TICKS && self.phase != Phase::Dropped {
            self.play(settings);
        }
        None
    }

    fn drag_started(&mut self) {
        if self.phase == Phase::Dropped {
            self.still_ticks = 0;
        }
        self.phase = Phase::Dragging;
        self.card.ask();
        self.demo.show_target_only();
    }

    fn drag_ended(&mut self, accepted: bool, at: NSPoint) {
        let on_card = geometry::contains(self.card_panel.frame(), at);
        let on_list = !on_card
            && self
                .settings
                .is_some_and(|settings| geometry::contains(geometry::pane(settings), at));
        if accepted && on_list {
            self.phase = Phase::Dropped;
            self.demo.stop();
            self.demo_panel.orderOut(None);
            self.card.say("Click Quit & Reopen if asked");
            (self.on_progress)(Progress::Dropped);
        } else {
            if on_list {
                self.card.say("Didn't work? Click + below the list");
                (self.on_progress)(Progress::Refused);
            }
            self.phase = Phase::Showing;
            self.still_ticks = 0;
        }
    }

    fn follow(&mut self, settings: NSRect) {
        let first = self.settings.is_none();
        self.settings = Some(settings);
        self.still_ticks = 0;
        if self.phase == Phase::Showing {
            self.demo_panel.orderOut(None);
        }
        let screen = screen_of(self.mtm, settings);
        let frame = geometry::card_frame(settings, card::SIZE, screen);
        self.card_panel.setFrame_display(frame, true);
        if first {
            self.card_panel.orderFrontRegardless();
        }
    }

    fn play(&self, settings: NSRect) {
        let card = self.card_panel.frame();
        let area = geometry::union(settings, card);
        let list = geometry::list_target(settings);
        let tile = Card::tile_center();
        self.demo_panel.setFrame_display(area, true);
        self.demo.set_scale(self.demo_panel.backingScaleFactor());
        let inside =
            |point: NSPoint| NSPoint::new(point.x - area.origin.x, point.y - area.origin.y);
        self.demo.play(
            inside(NSPoint::new(card.origin.x + tile.x, card.origin.y + tile.y)),
            NSRect::new(inside(list.origin), list.size),
        );
        if self.phase == Phase::Dragging {
            self.demo.show_target_only();
        }
        self.demo_panel.orderFrontRegardless();
    }

    fn disappear(&mut self) {
        if self.settings.take().is_some() {
            self.demo.stop();
            self.demo_panel.orderOut(None);
            self.card_panel.orderOut(None);
        }
    }

    fn gave_up(&mut self) -> bool {
        self.waiting_ticks += 1;
        if self.was_seen {
            !settings_window::is_running()
        } else {
            self.waiting_ticks > OPENING_TICKS
        }
    }
}

impl Drop for Guide {
    fn drop(&mut self) {
        self.timer.invalidate();
        self.demo_panel.close();
        self.card_panel.close();
    }
}

#[allow(unsafe_code)]
fn start_timer() -> Retained<NSTimer> {
    let block = RcBlock::new(|_: NonNull<NSTimer>| tick());
    // SAFETY: the block captures nothing, and the timer fires on this run loop's thread. The
    // common modes keep it going during a drag.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(
            1.0 / f64::from(TICKS_PER_SECOND),
            true,
            &block,
        );
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        timer
    }
}

#[allow(unsafe_code)]
fn panel(mtm: MainThreadMarker, size: NSSize) -> Retained<NSPanel> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::ZERO, size),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: ownership is Rust's; AppKit must not release it once more on close.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(NSFloatingWindowLevel);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel
}

/// The usable part of the screen that holds most of the window.
fn screen_of(mtm: MainThreadMarker, window: NSRect) -> NSRect {
    let middle = geometry::center(window);
    let screens = NSScreen::screens(mtm);
    let screen = screens
        .iter()
        .find(|screen| geometry::contains(screen.frame(), middle))
        .or_else(|| screens.firstObject());
    screen.map_or(window, |screen| screen.visibleFrame())
}
