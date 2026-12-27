//! The app itself, as something to pick up: dragging it carries the `.app` file, as from Finder.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSCursor, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEvent, NSImage, NSView,
};
use objc2_foundation::{NSArray, NSObjectProtocol, NSPoint, NSRect, NSSize, NSURL};

const DRAG_ICON: f64 = 64.0;

pub enum DragEvent {
    Started,
    Ended { accepted: bool, at: NSPoint },
}

pub struct Ivars {
    app: Retained<NSURL>,
    icon: Retained<NSImage>,
    dragging: Cell<bool>,
    on_drag: Box<dyn Fn(DragEvent)>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements beyond the main thread, and AppTile does
    // not implement Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OverlookAppTile"]
    #[ivars = Ivars]
    pub struct AppTile;

    impl AppTile {
        /// System Settings is the active app, so the first press must already count.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        /// The icon and labels inside must not swallow the press.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            super::geometry::contains(self.frame(), point)
                .then(|| Retained::into_super(self.retain_self()))
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::openHandCursor());
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if !self.ivars().dragging.replace(true) {
                self.begin_drag(event);
            }
        }
    }

    unsafe impl NSObjectProtocol for AppTile {}

    unsafe impl NSDraggingSource for AppTile {
        /// Never a move, so a drop in the wrong place cannot take the app out of Applications.
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Link | NSDragOperation::Generic
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _session: &NSDraggingSession, at: NSPoint, operation: NSDragOperation) {
            self.ivars().dragging.set(false);
            (self.ivars().on_drag)(DragEvent::Ended {
                accepted: operation != NSDragOperation::None,
                at,
            });
        }
    }
);

impl AppTile {
    #[allow(unsafe_code)]
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        app: Retained<NSURL>,
        icon: Retained<NSImage>,
        on_drag: Box<dyn Fn(DragEvent)>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            app,
            icon,
            dragging: Cell::new(false),
            on_drag,
        });
        // SAFETY: NSView's designated initializer, with its documented signature.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn retain_self(&self) -> Retained<Self> {
        objc2::Message::retain(self)
    }

    #[allow(unsafe_code)]
    fn begin_drag(&self, event: &NSEvent) {
        let ivars = self.ivars();
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            ProtocolObject::from_ref(&*ivars.app),
        );
        let frame = NSRect::new(
            NSPoint::new(at.x - DRAG_ICON / 2.0, at.y - DRAG_ICON / 2.0),
            NSSize::new(DRAG_ICON, DRAG_ICON),
        );
        // SAFETY: an NSImage is one of the documented kinds of dragging contents.
        unsafe { item.setDraggingFrame_contents(frame, Some(&ivars.icon)) };
        self.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&[item]),
            event,
            ProtocolObject::from_ref(self),
        );
        (ivars.on_drag)(DragEvent::Started);
    }
}
