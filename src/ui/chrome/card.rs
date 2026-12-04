#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;

#[allow(clippy::struct_excessive_bools)]
pub(super) struct CardPaint<'a> {
    pub(super) title: &'a str,
    #[allow(dead_code)]
    pub(super) tab: Tab,
    pub(super) notice: Option<&'a Notice>,
    pub(super) badge: bool,
    pub(super) cover: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    pub(super) progress: f32,
    pub(super) position_secs: u32,
    pub(super) duration_secs: u32,
    pub(super) track_hot: bool,
    pub(super) album_line: Option<String>,
    pub(super) modes: media::ModeCaps,
    pub(super) sessions: Vec<media::MediaSession>,
    pub(super) seekable: bool,
    pub(super) sessions_open: bool,
    pub(super) opacity: f32,
    pub(super) clicks: &'a CardClicks,
    pub(super) perf: PerfHistory,
    pub(super) page_slide: f32,
    pub(super) arrow_hot: Option<bool>,
    pub(super) page_prev: Click,
    pub(super) page_next: Click,
}

pub(super) fn card_body(paint: CardPaint<'_>) -> gpui_kit::Div {
    if let Some(notice) = paint.notice {
        return notice_page(notice, paint.badge, paint.opacity);
    }
    expanded_body(paint)
}

pub(super) fn notice_page(notice: &Notice, badge: bool, opacity: f32) -> gpui_kit::Div {
    div()
        .absolute()
        .size_full()
        .flex()
        .flex_col()
        .p(px(20.0))
        .opacity(opacity)
        .child(div().text_size(px(13.0)).child(notice.app.clone()))
        .child(div().mt(px(12.0)).text_size(px(16.0)).child(notice.title.clone()))
        .child(div().mt(px(8.0)).text_size(px(14.0)).child(notice.body.clone()))
        .when(badge, |page| page.child(div().mt(px(8.0)).child("还有一条")))
}

pub(super) fn expanded_body(paint: CardPaint<'_>) -> gpui_kit::Div {
    let CardPaint {
        title, tab: _, cover, progress, position_secs, duration_secs, track_hot, album_line, modes,
        sessions, seekable, sessions_open, opacity, clicks, perf, page_slide, arrow_hot, page_prev, page_next, ..
    } = paint;
    let media = media_page(MediaPaint {
        title,
        cover,
        progress,
        position_secs,
        duration_secs,
        track_hot,
        album_line,
        modes,
        sessions,
        seekable,
        sessions_open,
        clicks,
    });
    let slide = page_slide.clamp(0.0, 1.0);
    let travel = island::CARD_WIDTH;
    div()
        .absolute()
        .size_full()
        .overflow_hidden()
        .opacity(opacity)
        .child(perf_page::page_arrow(false, arrow_hot == Some(false), page_prev))
        .child(perf_page::page_arrow(true, arrow_hot == Some(true), page_next))
        .child(
            div()
                .absolute()
                .top(px(28.0))
                .left(px(-slide * travel))
                .w(px(travel))
                .h_full()
                .p(px(20.0))
                .opacity(1.0 - slide)
                .child(media),
        )
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px((1.0 - slide) * travel))
                .w(px(travel))
                .h_full()
                .opacity(slide)
                .child(perf_page::perf_page(&perf, millis_now())),
        )
}

