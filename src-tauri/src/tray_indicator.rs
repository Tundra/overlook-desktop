//! What the menu-bar icon says about the search index: a line of text for the
//! menu and tooltip, and a progress ring drawn over the icon while work is under way.

use crate::embed::supervisor::{IndexState, IndexStatus};
use crate::embed::throttle::PauseReason;

/// Share of the icon's shorter side.
const RING_OUTER: f32 = 0.5;
const RING_INNER: f32 = 0.43;
/// The part of the ring still to do stays visible, so 0% does not look idle.
const TRACK_ALPHA: f32 = 0.35;

/// Whole percent of `part` in `whole`, rounded down.
fn percent(part: u64, whole: u64) -> u8 {
    if whole == 0 {
        return 0;
    }
    u8::try_from((u128::from(part) * 100 / u128::from(whole)).min(100)).unwrap_or(100)
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// How full to draw the ring, or `None` when the plain icon should show.
pub fn ring_percent(status: &IndexStatus) -> Option<u8> {
    match status.state {
        IndexState::Indexing => Some(percent(count(status.embedded), count(status.chunks))),
        IndexState::Downloading => Some(percent(
            status.downloaded_bytes.unwrap_or(0),
            status.total_bytes.unwrap_or(0),
        )),
        IndexState::Idle | IndexState::Paused | IndexState::Unavailable => None,
    }
}

pub fn status_line(status: &IndexStatus) -> String {
    match status.state {
        IndexState::Indexing => format!(
            "Indexing messages ({}%)",
            percent(count(status.embedded), count(status.chunks))
        ),
        IndexState::Downloading => format!(
            "Downloading search model ({}%)",
            percent(
                status.downloaded_bytes.unwrap_or(0),
                status.total_bytes.unwrap_or(0)
            )
        ),
        IndexState::Paused => match status.pause_reason {
            Some(PauseReason::Battery) => "Indexing paused on battery".into(),
            Some(PauseReason::LowPower) => "Indexing paused in Low Power Mode".into(),
            Some(PauseReason::Thermal) => "Indexing paused while your Mac cools down".into(),
            None => "Indexing paused".into(),
        },
        IndexState::Unavailable => "Search index unavailable".into(),
        IndexState::Idle if status.chunks > 0 && status.embedded >= status.chunks => {
            "Search index up to date".into()
        }
        IndexState::Idle if status.chunks > 0 => "Waiting to index".into(),
        IndexState::Idle => "No messages indexed yet".into(),
    }
}

pub fn ai_pause_label(paused: bool) -> &'static str {
    if paused {
        "Resume AI Access"
    } else {
        "Pause AI Access"
    }
}

pub fn tooltip(line: &str, ai_paused: bool) -> String {
    if ai_paused {
        format!("Overlook: AI access paused. {line}")
    } else {
        format!("Overlook: {line}")
    }
}

/// A copy of the RGBA8 `icon` with a white ring, filled clockwise from the top to `percent`.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn with_ring(icon: &[u8], width: u32, height: u32, percent: u8) -> Vec<u8> {
    let mut pixels = icon.to_vec();
    let side = width.min(height) as f32;
    let (outer, inner) = (side * RING_OUTER, side * RING_INNER);
    let (center_x, center_y) = (width as f32 / 2.0, height as f32 / 2.0);
    let done = f32::from(percent.min(100)) / 100.0;

    for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        let x = (index as u32 % width) as f32 + 0.5 - center_x;
        let y = (index as u32 / width) as f32 + 0.5 - center_y;
        let radius = x.hypot(y);
        // One-pixel soft edges on both sides of the band.
        let coverage =
            (radius - inner + 0.5).clamp(0.0, 1.0) * (outer - radius + 0.5).clamp(0.0, 1.0);
        if coverage <= 0.0 {
            continue;
        }
        let turn = x.atan2(-y).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
        let alpha = coverage * if turn < done { 1.0 } else { TRACK_ALPHA };
        for channel in pixel.iter_mut() {
            let value = f32::from(*channel);
            *channel = (value + (255.0 - value) * alpha).round() as u8;
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: u32 = 64;

    fn status(state: IndexState, embedded: i64, chunks: i64) -> IndexStatus {
        IndexStatus {
            state,
            chunks,
            embedded,
            ..IndexStatus::default()
        }
    }

    fn blue() -> Vec<u8> {
        [0, 90, 200, 255].repeat((SIZE * SIZE) as usize)
    }

    fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
        let at = ((y * SIZE + x) * 4) as usize;
        pixels[at..at + 4].try_into().expect("pixel")
    }

    #[test]
    fn the_ring_shows_only_while_work_is_under_way() {
        assert_eq!(
            ring_percent(&status(IndexState::Indexing, 375, 12_589)),
            Some(2)
        );
        assert_eq!(ring_percent(&status(IndexState::Indexing, 0, 0)), Some(0));
        assert_eq!(ring_percent(&status(IndexState::Indexing, 9, 8)), Some(100));
        let downloading = IndexStatus {
            state: IndexState::Downloading,
            downloaded_bytes: Some(155),
            total_bytes: Some(310),
            ..IndexStatus::default()
        };
        assert_eq!(ring_percent(&downloading), Some(50));
        for state in [
            IndexState::Idle,
            IndexState::Paused,
            IndexState::Unavailable,
        ] {
            assert_eq!(ring_percent(&status(state, 1, 2)), None);
        }
    }

    #[test]
    fn the_line_names_what_the_index_is_doing() {
        let line = |state, embedded, chunks| status_line(&status(state, embedded, chunks));
        assert_eq!(
            line(IndexState::Indexing, 375, 12_589),
            "Indexing messages (2%)"
        );
        assert_eq!(line(IndexState::Idle, 8, 8), "Search index up to date");
        assert_eq!(line(IndexState::Idle, 3, 8), "Waiting to index");
        assert_eq!(line(IndexState::Idle, 0, 0), "No messages indexed yet");
        assert_eq!(
            line(IndexState::Unavailable, 0, 8),
            "Search index unavailable"
        );
        let paused = IndexStatus {
            pause_reason: Some(PauseReason::LowPower),
            ..status(IndexState::Paused, 3, 8)
        };
        assert_eq!(status_line(&paused), "Indexing paused in Low Power Mode");
    }

    #[test]
    fn the_tray_says_when_ai_access_is_paused() {
        assert_eq!(ai_pause_label(false), "Pause AI Access");
        assert_eq!(ai_pause_label(true), "Resume AI Access");
        assert_eq!(
            tooltip("Search index up to date", false),
            "Overlook: Search index up to date"
        );
        assert_eq!(
            tooltip("Search index up to date", true),
            "Overlook: AI access paused. Search index up to date"
        );
    }

    #[test]
    fn the_ring_fills_clockwise_from_the_top() {
        let quarter = with_ring(&blue(), SIZE, SIZE, 25);
        // Halfway across the band, along a diagonal.
        let step = SIZE / 3;
        let (middle, near, far) = (SIZE / 2, SIZE / 2 - step - 1, SIZE / 2 + step);
        let white = [255, 255, 255, 255];

        // Up and to the right is done; down and to the left is still track.
        assert_eq!(pixel(&quarter, far, near), white);
        let track = pixel(&quarter, near, far);
        assert!(track[0] > 0 && track[0] < 255, "track is {track:?}");

        assert_eq!(pixel(&quarter, middle, middle), [0, 90, 200, 255]);
        assert_eq!(pixel(&quarter, 0, 0), [0, 90, 200, 255]);
    }

    #[test]
    fn a_full_ring_has_no_track_left() {
        let full = with_ring(&blue(), SIZE, SIZE, 100);
        let band = SIZE * 46 / 100;
        for (x, y) in [
            (SIZE / 2 + band, SIZE / 2),
            (SIZE / 2 - band - 1, SIZE / 2),
            (SIZE / 2, SIZE / 2 + band),
            (SIZE / 2, SIZE / 2 - band - 1),
        ] {
            assert_eq!(pixel(&full, x, y), [255, 255, 255, 255]);
        }
    }
}
