#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;

/// Capsule contents while the wheel overlay is up: icon, percent, thin bar.
pub(super) fn volume_overlay<M>(volume: VolumeState, mute: M) -> gpui_kit::Div
where
    M: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    let fill = if volume.muted {
        theme::track(0.45)
    } else {
        theme::fill(0.90)
    };
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .px(px(14.0))
        .gap(px(10.0))
        .child(
            div()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, mute)
                .child(speaker(volume.icon())),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .child(format!("{}%", volume.percent())),
                )
                .child(thin_meter(volume.level, fill)),
        )
}

/// Capsule contents while a Bluetooth headset just became the output.
pub(super) fn bt_notice_row<M>(volume: VolumeState, mute: M) -> gpui_kit::Div
where
    M: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    let fill = if volume.muted {
        theme::track(0.45)
    } else {
        theme::fill(0.90)
    };
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .px(px(14.0))
        .gap(px(10.0))
        .child(
            div()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, mute)
                .child(headphones()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(13.0))
                        .child("蓝牙耳机")
                        .child(format!("{}%", volume.percent())),
                )
                .child(thin_meter(volume.level, fill)),
        )
}

pub(super) fn thin_meter(level: f32, fill: gpui_kit::Hsla) -> gpui_kit::Div {
    let level = level.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(3.0))
        .rounded(px(2.0))
        .bg(theme::track(0.16))
        .child(
            div()
                .w(gpui_kit::relative(level))
                .h_full()
                .rounded(px(2.0))
                .bg(fill),
        )
}

pub(super) fn headphones() -> gpui_kit::Div {
    div()
        .w(px(18.0))
        .h(px(16.0))
        .relative()
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(2.0))
                .w(px(14.0))
                .h(px(2.0))
                .rounded(px(1.0))
                .bg(rgb(theme::INK)),
        )
        .child(
            div()
                .absolute()
                .top(px(1.0))
                .left(px(1.0))
                .w(px(2.0))
                .h(px(9.0))
                .rounded(px(1.0))
                .bg(rgb(theme::INK)),
        )
        .child(
            div()
                .absolute()
                .top(px(1.0))
                .right(px(1.0))
                .w(px(2.0))
                .h(px(9.0))
                .rounded(px(1.0))
                .bg(rgb(theme::INK)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .w(px(4.0))
                .h(px(7.0))
                .rounded(px(2.0))
                .bg(rgb(theme::INK)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .right(px(0.0))
                .w(px(4.0))
                .h(px(7.0))
                .rounded(px(2.0))
                .bg(rgb(theme::INK)),
        )
}

pub(super) fn speaker(icon: volume_api::VolumeIcon) -> gpui_kit::Div {
    let waves = match icon {
        volume_api::VolumeIcon::Muted => 0,
        volume_api::VolumeIcon::Low => 1,
        volume_api::VolumeIcon::High => 2,
    };
    div()
        .w(px(18.0))
        .h(px(16.0))
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(div().w(px(4.0)).h(px(8.0)).rounded(px(1.0)).bg(rgb(theme::INK)))
        .child(div().w(px(3.0)).h(px(12.0)).rounded(px(1.0)).bg(rgb(theme::INK)))
        .when(waves >= 1, |row| row.child(div().w(px(2.0)).h(px(8.0)).rounded(px(1.0)).bg(theme::fill(0.70))))
        .when(waves >= 2, |row| row.child(div().w(px(2.0)).h(px(12.0)).rounded(px(1.0)).bg(theme::fill(0.70))))
        .when(icon == volume_api::VolumeIcon::Muted, |row| {
            row.child(div().w(px(2.0)).h(px(12.0)).bg(rgb(0x00c0_3a2b)))
        })
}

