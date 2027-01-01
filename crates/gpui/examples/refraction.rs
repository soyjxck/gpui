//! Click the middle lens to join or separate three surfaces with a spring.
use gpui::{
    Animation, AnimationExt as _, App, Bounds, Context, GlassShape, LiquidGlass, Refraction,
    SpringAnimation, SpringConfig, Window, WindowBounds, WindowOptions, canvas, div, hsla, point,
    prelude::*, px, rgb, rgba, size,
};
use std::{f32::consts::TAU, time::Duration};

struct RefractionExample {
    joined: bool,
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

        let lenses = div().absolute().w(px(530.)).h(px(112.)).with_spring(
            "join",
            SpringAnimation::new(SpringConfig::PRESS).to(if self.joined { 1_f32 } else { 0. }),
            |layer, t| {
                layer.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let capsule = |x: f32, width: f32| GlassShape {
                                bounds: Bounds::new(
                                    bounds.origin + point(px(x), px(0.)),
                                    size(px(width), px(112.)),
                                ),
                                corner_radii: px(56.).into(),
                            };
                            let gap = 34. - 28. * t;
                            let shapes = [
                                capsule(43. - gap, 112.),
                                capsule(155., 220.),
                                capsule(375. + gap, 112.),
                            ];
                            window.paint_liquid_glass(
                                &shapes,
                                LiquidGlass {
                                    refraction: Refraction {
                                        displacement: 24.,
                                        rim_width: 34.,
                                        blur_radius: 4.5,
                                        dispersion: 0.22,
                                    },
                                    blend_radius: 42.,
                                    highlight: 0.96,
                                    light_angle: -2.4 + 1.6 * t,
                                },
                            );
                        },
                    )
                    .size_full(),
                )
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
            .child(lenses)
            .child(
                div()
                    .id("lens")
                    .absolute()
                    .w(px(220.))
                    .h(px(112.))
                    .rounded_full()
                    .bg(rgba(0x10152360))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(gpui::white())
                    .child(if self.joined {
                        "Separate lenses"
                    } else {
                        "Join lenses"
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.joined = !this.joined;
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
            |_, cx| cx.new(|_| RefractionExample { joined: false }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
