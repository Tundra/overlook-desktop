//! Where the guide goes, in AppKit's bottom-left coordinates.

use objc2_foundation::{NSPoint, NSRect, NSSize};

/// System Settings keeps its right-hand pane this wide; only the sidebar side differs by version.
const PANE_WIDTH: f64 = 500.0;
const PANE_INSET: f64 = 20.0;
/// From the window's top edge to below the pane's introduction.
const LIST_TOP: f64 = 116.0;
/// Leaves the list's + and − buttons clear.
const LIST_BOTTOM: f64 = 84.0;
const LIST_MAX_HEIGHT: f64 = 230.0;
/// How far the card reaches up over the bottom edge of System Settings.
const CARD_OVERLAP: f64 = 30.0;
const SCREEN_MARGIN: f64 = 12.0;
/// The window's title bar, which takes no drops.
const TITLE_BAR: f64 = 52.0;

/// CoreGraphics measures window positions down from the top of the primary screen.
pub fn from_top_left(x: f64, y: f64, size: NSSize, primary_height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, primary_height - y - size.height), size)
}

/// The part of the app list to point at.
pub fn list_target(settings: NSRect) -> NSRect {
    let pane = PANE_WIDTH.min(settings.size.width);
    let height = (settings.size.height - LIST_TOP - LIST_BOTTOM).clamp(80.0, LIST_MAX_HEIGHT);
    let top = settings.origin.y + settings.size.height - LIST_TOP;
    NSRect::new(
        NSPoint::new(
            settings.origin.x + settings.size.width - pane + PANE_INSET,
            top - height,
        ),
        NSSize::new(pane - 2.0 * PANE_INSET, height),
    )
}

/// The whole right-hand pane, where the list takes drops.
pub fn pane(settings: NSRect) -> NSRect {
    let width = PANE_WIDTH.min(settings.size.width);
    NSRect::new(
        NSPoint::new(
            settings.origin.x + settings.size.width - width,
            settings.origin.y,
        ),
        NSSize::new(width, settings.size.height - TITLE_BAR),
    )
}

/// Under the window, or beside it where the card would hide the list's + button.
pub fn card_frame(settings: NSRect, card: NSSize, screen: NSRect) -> NSRect {
    let left = screen.origin.x + SCREEN_MARGIN;
    let bottom = screen.origin.y + SCREEN_MARGIN;
    let right = screen.origin.x + screen.size.width - card.width - SCREEN_MARGIN;
    let top = screen.origin.y + screen.size.height - card.height - SCREEN_MARGIN;

    let list = list_target(settings);
    let below = NSPoint::new(
        list.origin.x + (list.size.width - card.width) / 2.0,
        settings.origin.y + CARD_OVERLAP - card.height,
    );
    let beside_y = list.origin.y + (list.size.height - card.height) / 2.0;
    let after = settings.origin.x + settings.size.width + SCREEN_MARGIN;
    let before = settings.origin.x - card.width - SCREEN_MARGIN;

    let wanted = if below.y >= bottom {
        below
    } else if after <= right {
        NSPoint::new(after, beside_y)
    } else if before >= left {
        NSPoint::new(before, beside_y)
    } else {
        below
    };
    NSRect::new(
        NSPoint::new(wanted.x.min(right).max(left), wanted.y.min(top).max(bottom)),
        card,
    )
}

pub fn union(a: NSRect, b: NSRect) -> NSRect {
    let left = a.origin.x.min(b.origin.x);
    let bottom = a.origin.y.min(b.origin.y);
    let right = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let top = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    NSRect::new(
        NSPoint::new(left, bottom),
        NSSize::new(right - left, top - bottom),
    )
}

pub fn contains(rect: NSRect, point: NSPoint) -> bool {
    (rect.origin.x..=rect.origin.x + rect.size.width).contains(&point.x)
        && (rect.origin.y..=rect.origin.y + rect.size.height).contains(&point.y)
}

pub fn center(rect: NSRect) -> NSPoint {
    NSPoint::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: NSSize = NSSize::new(300.0, 130.0);

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn window_positions_are_flipped_against_the_primary_screen() {
        let flipped = from_top_left(100.0, 50.0, NSSize::new(715.0, 600.0), 1000.0);
        assert_eq!(flipped, rect(100.0, 350.0, 715.0, 600.0));
    }

    #[test]
    fn the_list_is_inside_the_right_hand_pane() {
        let settings = rect(200.0, 300.0, 715.0, 600.0);
        let list = list_target(settings);
        assert!(list.origin.x > 200.0 + 215.0);
        assert!(contains(settings, list.origin));
        assert!(contains(
            settings,
            NSPoint::new(
                list.origin.x + list.size.width,
                list.origin.y + list.size.height
            )
        ));
    }

    #[test]
    fn the_card_hangs_from_the_window_when_there_is_room() {
        let settings = rect(200.0, 300.0, 715.0, 600.0);
        let card = card_frame(settings, CARD, rect(0.0, 0.0, 1512.0, 950.0));
        let reach = card.origin.y + card.size.height - settings.origin.y;
        assert!((reach - CARD_OVERLAP).abs() < 0.5);
        assert!((center(card).x - center(list_target(settings)).x).abs() < 0.5);
    }

    #[test]
    fn the_card_stays_on_screen_at_every_edge() {
        let screen = rect(0.0, 0.0, 1512.0, 950.0);
        for settings in [
            rect(200.0, 0.0, 715.0, 900.0),
            rect(1300.0, 300.0, 715.0, 600.0),
            rect(-600.0, 300.0, 715.0, 600.0),
        ] {
            let card = card_frame(settings, CARD, screen);
            assert!(contains(screen, card.origin), "{card:?}");
            assert!(
                contains(
                    screen,
                    NSPoint::new(card.origin.x + CARD.width, card.origin.y + CARD.height)
                ),
                "{card:?}"
            );
        }
    }

    #[test]
    fn a_low_window_gets_the_card_beside_it() {
        let screen = rect(0.0, 0.0, 1512.0, 950.0);
        for settings in [
            rect(100.0, 20.0, 715.0, 700.0),
            rect(760.0, 20.0, 715.0, 700.0),
        ] {
            let card = card_frame(settings, CARD, screen);
            let clear_right = card.origin.x >= settings.origin.x + settings.size.width;
            let clear_left = card.origin.x + CARD.width <= settings.origin.x;
            assert!(clear_right || clear_left, "{card:?}");
        }
    }

    #[test]
    fn the_sidebar_is_not_part_of_the_pane() {
        let settings = rect(200.0, 300.0, 715.0, 600.0);
        assert!(!contains(pane(settings), NSPoint::new(300.0, 860.0)));
        assert!(contains(pane(settings), center(list_target(settings))));
    }

    #[test]
    fn a_second_screen_left_of_the_primary_works() {
        let screen = rect(-1920.0, 0.0, 1920.0, 1080.0);
        let card = card_frame(rect(-1500.0, 300.0, 715.0, 600.0), CARD, screen);
        assert!(contains(screen, card.origin));
    }
}
