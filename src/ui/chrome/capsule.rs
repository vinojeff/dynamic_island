#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;

/// The 4px edge. A 1px hairline sits on its lower rim so it stays visible on a dark wallpaper.
pub(super) fn thumb(image: std::sync::Arc<gpui_kit::RenderImage>) -> gpui_kit::Img {
    gpui_kit::img(gpui_kit::ImageSource::Render(image))
        .size(gpui_kit::px(40.0))
        .rounded(gpui_kit::px(8.0))
        .object_fit(gpui_kit::ObjectFit::Cover)
}

pub(super) struct CapsuleEnds {
    pub(super) hot: Option<bool>,
    pub(super) previous: Click,
    pub(super) next: Click,
}

pub(super) fn compact_row(
    playing: bool,
    title: &str,
    tab: Tab,
    cover: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    opacity: f32,
    ends: CapsuleEnds,
    window: &Window,
) -> gpui_kit::Div {
    let status = match (tab, cover) {
        (Tab::Media, Some(image)) => thumb(image).into_any_element(),
        (Tab::Media, None) => bars(playing).into_any_element(),
        (Tab::Perf, _) => perf_page::clock_face(millis_now()).into_any_element(),
    };
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .pl(px(28.0))
        .pr(px(28.0))
        .opacity(opacity)
        .child(capsule_arrow(false, ends.hot == Some(false), ends.previous))
        .child(capsule_arrow(true, ends.hot == Some(true), ends.next))
        .child(status)
        .child(marquee(title, window))
}

/// Text size of the capsule line.
const TEXT_PX: f32 = 13.0;

/// Pixels of travel per second. A longer line takes longer; the speed does
/// not change with the mix of Latin and CJK.
const SCROLL_PX_PER_SEC: f32 = 39.0;

/// Pixels of the capsule line that stay on screen. The shell is the 220px
/// pill minus the two 28px gutters, the clock (five digits at this text size),
/// and the 12px gap before the line.
const VISIBLE_PX: f32 = 220.0 - 28.0 - 28.0 - TEXT_PX * 5.0 - 12.0;

/// One line of text. A line that fits is solid. A longer line is shaped once
/// and slides left; each glyph fades from the position that shaping gave it.
///
/// The animation lives on this shell, not on the glyphs. A performance sample
/// rewrites the line every second. An id on the inner element is then a new
/// element, and GPUI drops the fade with the old one. The period is the
/// shaped width at [`SCROLL_PX_PER_SEC`], not a fixed em estimate.
pub(super) fn marquee(title: &str, window: &Window) -> gpui_kit::AnyElement {
    let shaped = shape_line(title, window);
    let shell = div().ml(px(12.0)).flex_1().h(px(20.0)).overflow_hidden().relative();
    if shaped.width <= VISIBLE_PX {
        return shell.child(solid_line(title)).into_any_element();
    }
    let seconds = (shaped.width / SCROLL_PX_PER_SEC).max(0.1);
    let line = shaped;
    shell
        .with_animation(
            "marquee",
            Animation::new(Duration::from_secs_f32(seconds)).repeat(),
            move |shell, delta| shell.child(faded_line(&line, delta * line.width)),
        )
        .into_any_element()
}

pub(super) fn solid_line(title: &str) -> gpui_kit::Div {
    div().text_size(px(TEXT_PX)).text_color(rgb(theme::INK)).child(title.to_owned())
}

/// One shaping of the whole line. Glyph positions come from the font, so
/// kerning stays in the advances and `%` / `GB` are not boxed at `0.55em`.
pub(super) struct ShapedLine {
    glyphs: Vec<PlacedGlyph>,
    width: f32,
}

pub(super) struct PlacedGlyph {
    font: gpui_kit::FontId,
    glyph: gpui_kit::GlyphId,
    x: f32,
    advance: f32,
}

pub(super) fn shape_line(title: &str, window: &Window) -> ShapedLine {
    let font = Font {
        family: SharedString::from(".SystemUIFont"),
        features: gpui_kit::FontFeatures::default(),
        fallbacks: Some(gpui_kit::FontFallbacks::from_fonts(vec!["Inter".to_owned()])),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    };
    let layout = window.text_system().layout_line(
        title,
        px(TEXT_PX),
        &[TextRun {
            len: title.len(),
            font,
            color: theme::fill(1.0),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let width = f32::from(layout.width);
    let mut glyphs = Vec::new();
    for run in &layout.runs {
        for glyph in &run.glyphs {
            glyphs.push(PlacedGlyph {
                font: run.font_id,
                glyph: glyph.id,
                x: f32::from(glyph.position.x),
                advance: 0.0,
            });
        }
    }
    for index in 0..glyphs.len() {
        let next = glyphs.get(index + 1).map_or(width, |glyph| glyph.x);
        let current = glyphs.get(index).map_or(0.0, |glyph| glyph.x);
        if let Some(glyph) = glyphs.get_mut(index) {
            glyph.advance = (next - current).max(0.0);
        }
    }
    ShapedLine { glyphs, width }
}

/// The same shaping, scrolled. Alpha uses `position.x` minus the pixels
/// already traveled, then the center of that glyph's own advance.
pub(super) fn faded_line(line: &ShapedLine, offset_px: f32) -> gpui_kit::Div {
    let positions: Vec<f32> = line.glyphs.iter().map(|glyph| glyph.x).collect();
    let advances: Vec<f32> = line.glyphs.iter().map(|glyph| glyph.advance).collect();
    let alphas = island::marquee_alphas(&positions, &advances, offset_px, VISIBLE_PX);
    let placed: Vec<PaintedGlyph> = line
        .glyphs
        .iter()
        .zip(alphas)
        .map(|(glyph, alpha)| PaintedGlyph {
            font: glyph.font,
            glyph: glyph.glyph,
            x: glyph.x - offset_px,
            alpha,
        })
        .collect();
    div().size_full().child(glyph_canvas(placed))
}

/// The placed glyphs as a full-bleed canvas. `size_full` is load-bearing: a
/// canvas with no size lays out at height 0 in a plain div, and the paint
/// clip then hides every glyph (probe: `marquee_layout_probe::the_marquee_canvas_fills_its_shell`).
#[must_use]
pub(super) fn glyph_canvas(placed: Vec<PaintedGlyph>) -> gpui_kit::Canvas<Vec<PaintedGlyph>> {
    gpui_kit::canvas(
        move |_bounds, _window, _app| placed,
        move |bounds, placed, window, _app| paint_glyphs(bounds, &placed, window),
    )
    .size_full()
}

pub(super) struct PaintedGlyph {
    font: gpui_kit::FontId,
    glyph: gpui_kit::GlyphId,
    x: f32,
    alpha: f32,
}

pub(super) fn paint_glyphs(bounds: Bounds<Pixels>, glyphs: &[PaintedGlyph], window: &mut Window) {
    // Same vertical slot as the solid text element: a 20px line box holding a
    // 13px face. The shaper's ascent is the font metric, not that slot, and
    // using it pushed the glyphs below the clip.
    let baseline = f32::from(bounds.origin.y) + f32::midpoint(20.0, TEXT_PX);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for glyph in glyphs {
            let origin = Point { x: px(f32::from(bounds.origin.x) + glyph.x), y: px(baseline) };
            let color = theme::fill(glyph.alpha);
            let _painted = window.paint_glyph(origin, glyph.font, glyph.glyph, px(TEXT_PX), color);
        }
    });
}

/// Capsule chevron, vertically centered. Faint until the pointer is over it.
pub(super) fn capsule_arrow(forward: bool, hot: bool, listener: Click) -> gpui_kit::Div {
    div()
        .absolute()
        .top(px(16.0))
        .w(px(24.0))
        .h(px(24.0))
        .when(forward, |arrow| arrow.right(px(4.0)))
        .when(!forward, |arrow| arrow.left(px(4.0)))
        .flex()
        .items_center()
        .justify_center()
        .opacity(if hot { 0.9 } else { 0.16 })
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, window, app| listener(event, window, app))
        .child(div().text_size(px(14.0)).child(if forward { ">" } else { "<" }))
}

#[cfg(test)]
mod marquee_layout_probe {
    use gpui_kit::{IntoElement, ParentElement, Styled, div, point, px, size};

    use std::cell::Cell;
    use std::rc::Rc;

    /// A bare canvas inside a sized div lays out at height 0, and the
    /// glyph paint clips itself to that empty canvas. The regression is a
    /// full-bleed canvas: its bounds must match the wrapper it lives in.
    #[gpui_kit::test]
    pub(super) fn the_marquee_canvas_fills_its_shell(cx: &mut gpui_kit::TestAppContext) {
        let measured = Rc::new(Cell::new((0.0f32, 0.0f32)));
        cx.add_empty_window().draw(
            point(px(0.0), px(0.0)),
            size(px(300.0), px(40.0)),
            |_window, _app| {
                let measured = measured.clone();
                div()
                    .ml(px(12.0))
                    .h(px(20.0))
                    .overflow_hidden()
                    .relative()
                    .child(
                        div()
                            .size_full()
                            .on_children_prepainted(move |children, _window, _app| {
                                if let Some(bounds) = children.last() {
                                    measured.set((
                                        bounds.size.width.into(),
                                        bounds.size.height.into(),
                                    ));
                                }
                            })
                            .child(super::glyph_canvas(Vec::new())),
                    )
                    .into_any_element()
            },
        );
        let (width, height) = measured.get();
        assert!((height - 20.0).abs() < 0.01, "canvas height {height} does not fill the 20px shell");
        assert!(width > 0.0, "canvas width {width} does not fill the shell");
    }
}

