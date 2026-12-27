//! The card under System Settings: the app to drag, one line saying where, and a close button.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSBezierPath, NSButton, NSCellImagePosition, NSColor, NSFont,
    NSFontWeightSemibold, NSImage, NSImageView, NSTextAlignment, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWorkspace,
};
use objc2_foundation::{
    ns_string, NSFileManager, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};

use super::tile::{AppTile, DragEvent};

pub const SIZE: NSSize = NSSize::new(316.0, 138.0);
const TILE: NSRect = NSRect::new(NSPoint::new(38.0, 70.0), NSSize::new(240.0, 54.0));
const ICON: f64 = 34.0;
const RADIUS: f64 = 20.0;

type OnClose = Box<dyn Fn()>;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and CloseTarget does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OverlookCloseTarget"]
    #[ivars = OnClose]
    struct CloseTarget;

    impl CloseTarget {
        #[unsafe(method(close:))]
        fn close(&self, _sender: Option<&AnyObject>) {
            (self.ivars())();
        }
    }

    unsafe impl NSObjectProtocol for CloseTarget {}
);

pub struct Card {
    pub view: Retained<NSVisualEffectView>,
    label: Retained<NSTextField>,
    request: String,
    /// A button does not keep its target alive.
    _close_target: Retained<CloseTarget>,
}

impl Card {
    pub fn new(
        mtm: MainThreadMarker,
        app: Retained<NSURL>,
        on_drag: Box<dyn Fn(DragEvent)>,
        on_close: OnClose,
    ) -> Self {
        let path = app.path().unwrap_or_default();
        let name = NSFileManager::defaultManager().displayNameAtPath(&path);
        // Finder can be set to show every extension.
        let name = name.to_string();
        let name = NSString::from_str(name.strip_suffix(".app").unwrap_or(&name));
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);

        let view = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, SIZE),
        );
        view.setMaterial(NSVisualEffectMaterial::Popover);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        view.setMaskImage(Some(&rounded_mask()));
        round(&view, RADIUS);

        let tile = AppTile::new(mtm, TILE, app, icon.clone(), on_drag);
        round(&tile, 14.0);
        if let Some(layer) = tile.layer() {
            layer.setBackgroundColor(Some(&NSColor::quaternaryLabelColor().CGColor()));
        }
        tile.setAccessibilityLabel(Some(&name));
        fill_tile(mtm, &tile, &icon, &name);
        view.addSubview(&tile);

        let request = format!("Drag {name} into the list");
        let label = text(mtm, &request, 13.0);
        label.setAlignment(NSTextAlignment::Center);
        label.setFrame(NSRect::new(
            NSPoint::new(12.0, 38.0),
            NSSize::new(SIZE.width - 24.0, 18.0),
        ));
        view.addSubview(&label);

        let promise = NSTextField::labelWithString(
            ns_string!("Only used to read your messages locally"),
            mtm,
        );
        promise.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        promise.setTextColor(Some(&NSColor::secondaryLabelColor()));
        promise.setAlignment(NSTextAlignment::Center);
        promise.setFrame(NSRect::new(
            NSPoint::new(12.0, 18.0),
            NSSize::new(SIZE.width - 24.0, 16.0),
        ));
        view.addSubview(&promise);

        let close_target = CloseTarget::new(mtm, on_close);
        view.addSubview(&close_button(mtm, &close_target));

        Self {
            view,
            label,
            request,
            _close_target: close_target,
        }
    }

    pub fn ask(&self) {
        self.say(&self.request);
    }

    pub fn say(&self, message: &str) {
        self.label.setStringValue(&NSString::from_str(message));
    }

    /// The middle of the app tile, in the card's own coordinates.
    pub fn tile_center() -> NSPoint {
        super::geometry::center(TILE)
    }
}

impl CloseTarget {
    #[allow(unsafe_code)]
    fn new(mtm: MainThreadMarker, on_close: OnClose) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(on_close);
        // SAFETY: NSObject's plain initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn fill_tile(mtm: MainThreadMarker, tile: &NSView, icon: &NSImage, name: &NSString) {
    let height = TILE.size.height;
    let picture = NSImageView::imageViewWithImage(icon, mtm);
    picture.setFrame(NSRect::new(
        NSPoint::new(12.0, (height - ICON) / 2.0),
        NSSize::new(ICON, ICON),
    ));
    tile.addSubview(&picture);

    let app_name = text(mtm, &name.to_string(), 14.0);
    app_name.setFrame(NSRect::new(
        NSPoint::new(56.0, (height - 18.0) / 2.0),
        NSSize::new(TILE.size.width - 92.0, 18.0),
    ));
    tile.addSubview(&app_name);

    // Six dots, the usual sign for something that can be picked up.
    let grip = text(mtm, "\u{283F}", 16.0);
    grip.setTextColor(Some(&NSColor::tertiaryLabelColor()));
    grip.setAccessibilityElement(false);
    grip.setFrame(NSRect::new(
        NSPoint::new(TILE.size.width - 30.0, (height - 22.0) / 2.0),
        NSSize::new(20.0, 22.0),
    ));
    tile.addSubview(&grip);
}

#[allow(unsafe_code)]
fn close_button(mtm: MainThreadMarker, target: &CloseTarget) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(
        NSButton::alloc(mtm),
        NSRect::new(
            NSPoint::new(SIZE.width - 28.0, SIZE.height - 28.0),
            NSSize::new(20.0, 20.0),
        ),
    );
    button.setBordered(false);
    button.setTitle(ns_string!(""));
    button.setImage(NSImage::imageNamed(ns_string!("NSStopProgressTemplate")).as_deref());
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    button.setAccessibilityLabel(Some(ns_string!("Close")));
    // SAFETY: CloseTarget implements `close:` with a control action's signature.
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(sel!(close:)));
    }
    button
}

#[allow(unsafe_code)]
fn text(mtm: MainThreadMarker, value: &str, size: f64) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(value), mtm);
    // SAFETY: a constant AppKit exports for the life of the process.
    let weight = unsafe { NSFontWeightSemibold };
    label.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    label
}

/// The blur behind the window ignores the layer's corners; only a mask rounds it and the shadow.
fn rounded_mask() -> Retained<NSImage> {
    let draw = RcBlock::new(|rect: NSRect| {
        NSColor::blackColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, RADIUS, RADIUS).fill();
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(SIZE, false, &draw)
}

fn round(view: &NSView, radius: f64) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
        layer.setBorderWidth(1.0);
        layer.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
    }
}
