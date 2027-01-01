//! Click the panel to toggle live sampling while the bars keep moving.
use gpui::{
    Animation, AnimationExt as _, App, Bounds, Context, Refraction, Window, WindowBounds,
    WindowOptions, div, hsla, prelude::*, px, rgb, rgba, size,
};
use std::{f32::consts::TAU, time::Duration};

struct RefractionExample {
    enabled: bool,
}

impl Render for RefractionExample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bars = div().flex().items_center().gap_2().with_animation(
            "wave",
            Animation::new(Duration::from_secs(4)).repeat(),
            |row, phase| {
                row.children((0..40).map(|i| {
                    let t = i as f32 / 40.;
                    let wave = ((t * 2. - phase) * TAU).sin();
                    div()
                        .w(px(10.))
                        .h(px(166. + 108. * wave))
                        .rounded_full()
                        .bg(hsla(0.53 + t * 0.5, 0.86, 0.64, 1.))
                }))
            },
        );

        div()
            .size_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x101523))
            .child(bars)
            .child(
                div()
                    .id("lens")
                    .absolute()
                    .w(px(326.))
                    .h(px(100.))
                    .rounded(px(36.))
                    .when(self.enabled, |panel| {
                        panel.backdrop_refraction(Refraction {
                            displacement: 19.,
                            rim_width: 31.,
                            blur_radius: 1.5,
                            dispersion: 0.18,
                        })
                    })
                    .bg(rgba(0x10152388))
                    .border_1()
                    .border_color(rgba(0xffffff80))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(gpui::white())
                    .child(if self.enabled {
                        "Turn refraction off"
                    } else {
                        "Turn refraction on"
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.enabled = !this.enabled;
                        cx.notify();
                    })),
            )
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(800.), px(400.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| RefractionExample { enabled: true }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
