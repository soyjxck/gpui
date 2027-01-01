//! NativeActivity smoke test. Package libandroid_smoke.so with the Java host
//! in gpui_mobile/src/android/java. See gpui_mobile/README.md.
#![cfg(target_os = "android")]

use gpui::{Context, LiquidGlass, Window, WindowOptions, div, prelude::*, px, rgb};
use gpui_platform::android::{AndroidApp, init_logger, jni};

struct GlassCounter(usize);

impl Render for GlassCounter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x162534))
            .text_color(rgb(0xffffff))
            .child(
                div()
                    .id("tap-counter")
                    .px_6()
                    .py_3()
                    .rounded(px(22.))
                    .liquid_glass(LiquidGlass::default())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.0 += 1;
                        cx.notify();
                    }))
                    .child(format!("Taps: {}", self.0)),
            )
    }
}

// SAFETY: android-activity calls the single Rust entry point in this cdylib.
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    init_logger();
    jni::install_panic_hook();
    gpui_platform::android_application(&app).run(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| GlassCounter(0))
        })
        .detach_and_log_err(cx);
    });
}
