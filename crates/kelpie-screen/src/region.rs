//! The part of the picture that is encoded while the phone is zoomed in. The whole picture is never more than 1080 lines on the wire, and less
//! on a slow link, so zooming it on the phone only makes its pixels bigger. Instead the phone says what it shows (`sc_view`) and that part
//! alone is encoded, at the source's own resolution: fewer pixels, so more bits for each, and text as sharp as on the computer's screen.
//!
//! The part encoded is a little larger than the part shown, its sides in steps, and stays where it is while what is shown is still inside: a
//! small slide needs nothing new, a longer one only moves the part (the same encoder goes on), and only a real change of zoom makes an encoder.

use crate::geom::Rect;

/// The sides of a part are multiples of this, so that a slightly different zoom does not make a new encoder.
const STEP: i32 = 128;
/// The smallest part: hardware encoders refuse very small pictures, also at the ladder's lowest rung (a third).
const MIN: (i32, i32) = (640, 384);
/// The room around what is shown, on each side, in percent of it.
const MARGIN_PERCENT: i32 = 10;
/// A part this large (percent of the picture's area) is not worth it: the whole picture goes.
const WHOLE_PERCENT: i64 = 70;
/// How often a part may change.
pub const VIEW_GAP_MS: u64 = 250;

fn side(shown: i32, min: i32, src: i32) -> i32 {
    let with_room = shown + shown * MARGIN_PERCENT * 2 / 100;
    ((with_room + STEP - 1) / STEP * STEP).max(min).min(src)
}

/// The part to encode for a phone that shows `shown` of a `src` picture (even sides), `now` being the one encoded; None: the whole picture.
pub fn part(shown: Rect, src: (u32, u32), now: Option<Rect>) -> Option<Rect> {
    let bounds = Rect::new(0, 0, src.0 as i32, src.1 as i32);
    let shown = shown.intersect(bounds)?;
    let (w, h) = (side(shown.w, MIN.0, bounds.w), side(shown.h, MIN.1, bounds.h));
    if i64::from(w) * i64::from(h) * 100 >= i64::from(bounds.w) * i64::from(bounds.h) * WHOLE_PERCENT {
        return None;
    }
    if let Some(n) = now.filter(|n| (n.w, n.h) == (w, h) && n.intersect(shown) == Some(shown)) {
        return Some(n);
    }
    // Around the middle of what is shown, inside the picture, on even pixels (a chroma sample is two pixels wide).
    let at = |start: i32, len: i32, part: i32, all: i32| (start + len / 2 - part / 2).clamp(0, all - part) & !1;
    Some(Rect::new(at(shown.x, shown.w, w, bounds.w), at(shown.y, shown.h, h, bounds.h), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: (u32, u32) = (2560, 1440);

    #[test]
    fn a_zoomed_phone_gets_the_part_it_shows_with_room_around_it() {
        let shown = Rect::new(400, 300, 640, 900);
        let p = part(shown, SRC, None).expect("a part");
        assert_eq!((p.w, p.h), (768, 1152));
        assert_eq!(p.intersect(shown), Some(shown));
        assert_eq!((p.x % 2, p.y % 2), (0, 0));
        // At an edge of the picture it stays inside, and still holds what is shown.
        let corner = Rect::new(1920, 540, 640, 900);
        let p = part(corner, SRC, None).expect("a part");
        assert_eq!((p.right(), p.bottom()), (2560, 1440));
        assert_eq!(p.intersect(corner), Some(corner));
        // Never smaller than an encoder takes.
        let p = part(Rect::new(100, 100, 50, 50), SRC, None).expect("a part");
        assert_eq!((p.w, p.h), MIN);
    }

    #[test]
    fn the_whole_picture_goes_when_nearly_all_of_it_is_shown_or_nothing_is() {
        assert_eq!(part(Rect::new(0, 0, 2560, 1440), SRC, None), None);
        assert_eq!(part(Rect::new(100, 100, 2200, 1200), SRC, None), None);
        assert_eq!(part(Rect::new(3000, 0, 100, 100), SRC, None), None, "outside the picture");
        assert_eq!(part(Rect::new(0, 0, 200, 200), (600, 400), None), None, "a small window is sent whole");
    }

    #[test]
    fn a_small_slide_keeps_the_part_and_a_longer_one_moves_it_at_the_same_size() {
        let a = part(Rect::new(400, 300, 640, 900), SRC, None);
        assert_eq!(part(Rect::new(420, 320, 640, 900), SRC, a), a);
        assert_eq!(part(Rect::new(420, 320, 636, 896), SRC, a), a, "nor does a hair of zoom");
        let b = part(Rect::new(900, 320, 640, 900), SRC, a);
        assert_ne!(b, a);
        assert_eq!(b.map(|r| (r.w, r.h)), a.map(|r| (r.w, r.h)));
    }
}
