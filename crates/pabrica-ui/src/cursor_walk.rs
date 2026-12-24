//! Steps the keyboard cursor through a list in a test: it must show, whole, after every key (K8).

use gpui::{Bounds, ScaledPixels, VisualTestContext, px, size};

/// The narrow window the user works in, and a normal one.
const SIZES: [(f32, f32); 2] = [(1100., 700.), (1600., 900.)];

fn draw(cx: &mut VisualTestContext) {
    // More than once, as a list scrolls on the frame after the one that laid it out.
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

/// Where the full cursor is drawn, or what is wrong with it. It is a fill, an accent frame
/// round a text box, or the letter under the caret of a reading pane.
pub fn cursor(cx: &mut VisualTestContext) -> Result<Bounds<ScaledPixels>, String> {
    let (fill, edge) = cx.update(|_, cx| crate::theme::cursor_colors(true, cx));
    let (block, _) = cx.update(|_, cx| crate::detail::caret::block_colors(true, cx));
    let quads = cx.update(|window, _| window.painted_quads());
    let mut found: Vec<_> = (quads.iter())
        .filter(|q| {
            q.background == fill.into()
                // Not a tooltip, which has the same colours.
                || (q.background == block.into() && q.bounds.size.width < ScaledPixels::from(80.))
                || (q.border_color == edge && q.border_widths.top > ScaledPixels::from(3.))
        })
        .collect();
    found.dedup_by_key(|q| q.bounds);
    match found.as_slice() {
        [] => Err("no cursor is drawn".into()),
        [q] => {
            let seen = q.bounds.intersect(&q.content_mask.bounds).size.height;
            // A card taller than the list can only show in part.
            let most = q.bounds.size.height.min(q.content_mask.bounds.size.height);
            match seen + ScaledPixels::from(1.0) >= most {
                true => Ok(q.bounds),
                false => Err(format!("{seen:?} of {most:?} shows: {:?}", q.bounds)),
            }
        }
        many => Err(format!(
            "{} cursors are drawn: {:?}",
            many.len(),
            many.iter()
                .map(|q| (q.bounds, q.background.as_solid()))
                .collect::<Vec<_>>()
        )),
    }
}

/// Presses `down` to the end of the list and `up` to its start, at each window size.
#[track_caller]
pub fn walk(what: &str, down: &'static str, up: &'static str, cx: &mut VisualTestContext) {
    for (w, h) in SIZES {
        cx.simulate_resize(size(px(w), px(h)));
        draw(cx);
        let mut wrong = Vec::new();
        for key in [down, up] {
            let (mut last, mut still, mut moved) = (None, 0, 0);
            for i in 0..200 {
                cx.simulate_keystrokes(key);
                draw(cx);
                let at = cursor(cx);
                if let Err(e) = &at {
                    wrong.push(format!("{key} {i}: {e}"));
                }
                (still, moved) = match last.as_ref() == Some(&at) {
                    true => (still + 1, moved),
                    false => (0, moved + 1),
                };
                last = Some(at);
                // At the end, or a long run at the edge of a list that scrolls under it.
                if still > 60 {
                    break;
                }
            }
            let first = wrong.first();
            assert!(
                moved > 1,
                "{what} at {w}: {key} does not move the cursor: {first:?}"
            );
        }
        assert!(wrong.is_empty(), "{what} at {w} px: {}", wrong.join("\n"));
    }
}
