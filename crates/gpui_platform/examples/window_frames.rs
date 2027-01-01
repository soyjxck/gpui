//! Visible native window cadence probe. Run one process at a time.
use gpui::{App, Bounds, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};
use std::time::Instant;

struct Probe {
    start: Instant,
    previous: Instant,
    frame: usize,
    count: usize,
    samples: Vec<u128>,
    verify: bool,
    transparent: bool,
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let span = self.count + 30;
        let phase = self.frame / span;
        let index = self.frame % span;
        let name = ["ui", "text", "glass"][phase.min(2)];
        if self.frame == 0 {
            let gpu = window.gpu_specs().expect("no adapter");
            println!("{gpu:?} scale={}", window.scale_factor());
            let expected = std::env::var("EXPECT_API").ok();
            let matches = match expected.as_deref() {
                Some("warp") => gpu.is_software_emulated && gpu.driver_name.starts_with("d3d11:"),
                Some(api) => {
                    !gpu.is_software_emulated && gpu.driver_name.starts_with(&format!("{api}:"))
                }
                None => !gpu.is_software_emulated,
            };
            if !matches {
                eprintln!("Unexpected renderer: {gpu:?}");
                std::process::exit(2);
            }
        }
        if self.frame == 1 {
            println!(
                "second_render_us={}",
                now.duration_since(self.start).as_micros()
            );
        }
        if phase < 3 {
            if self.verify && index == 25 {
                println!("capture {name}");
            }
            if self.verify && phase == 2 && index == 65 {
                println!("capture changed");
            }
            if index >= 30 {
                self.samples
                    .push(now.duration_since(self.previous).as_micros());
            }
            if index + 1 == span {
                assert_eq!(self.samples.len(), self.count);
                self.samples.sort_unstable();
                let p = |n: usize| self.samples[(self.count * n / 100usize).min(self.count - 1)];
                println!(
                    "{name} n={} us p50={} p95={} p99={} max={} total={}",
                    self.count,
                    p(50),
                    p(95),
                    p(99),
                    p(100),
                    self.samples.iter().sum::<u128>()
                );
                self.samples.clear();
            }
            self.frame += 1;
            self.previous = now;
            window.request_animation_frame();
        } else if self.frame == 3 * span {
            self.frame += 1;
            println!("idle");
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        }
        let rows = if phase == 0 { 14 } else { 48 };
        let content = (0..rows).map(|i| {
            let y = if phase == 0 { i * 40 } else { i * 18 };
            let row = i + index / 6;
            let label = if phase == 0 {
                format!("Track {row}    •    Now playing")
            } else {
                format!("{row:05}  The quick brown fox jumps over the lazy dog. 0123456789   |   Café   東京   Sample text for scrolling.")
            };
            div().absolute().top(px(y as f32 - (index % 6 * 3) as f32))
                .left_4().w_full().rounded_md()
                .bg(rgb(if row.is_multiple_of(2) { 0x234178 } else { 0x172949 }))
                .child(label)
        });
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .when(!self.transparent, |el| el.bg(rgb(0x132035)))
            .text_color(rgb(0xe0e8ff))
            .children(content)
            // A stripe behind the glass changes color while the panel stays fixed.
            // Only its refracted image can reach the otherwise black left rim.
            .when(self.verify && phase == 2, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(20.))
                        .top(px(180.))
                        .w(px(44.))
                        .h(px(80.))
                        .bg(rgb(0x000000)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(36.))
                        .top(px(180.))
                        .w(px(12.))
                        .h(px(80.))
                        .bg(rgb(if index < 48 { 0xff0000 } else { 0x00ff00 })),
                )
            })
            .when(phase == 2, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(32.))
                        .top(px(128.))
                        .w(px(700.))
                        .h(px(260.))
                        .rounded_xl()
                        .liquid_glass(gpui::LiquidGlass::default()),
                )
            })
    }
}

fn main() {
    let start = Instant::now();
    let count = std::env::var("FRAMES").map_or(300, |v| v.parse::<usize>().unwrap());
    let transparent = std::env::var_os("PROBE_TRANSPARENT").is_some();
    assert!(count > 0);
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        cx.open_window(
            WindowOptions {
                window_background: if transparent {
                    gpui::WindowBackgroundAppearance::Transparent
                } else {
                    gpui::WindowBackgroundAppearance::Opaque
                },
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|_| Probe {
                    start,
                    previous: start,
                    frame: 0,
                    count,
                    samples: Vec::with_capacity(count),
                    verify: std::env::var_os("VERIFY_PIXELS").is_some(),
                    transparent,
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
