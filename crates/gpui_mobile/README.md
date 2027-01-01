# GPUI Mobile in the Hibiki fork

This workspace includes the platform library from [GPUI Mobile by Balamurali
Pandranki and contributors](https://github.com/itsbalamurali/gpui-mobile/tree/247d46235e3f5b09db8ef69c216d5ce3b354ce4e).
The import includes `src`, the manifest and the three upstream license files.
The demo app, media, platform projects and release workflows stay upstream.
See [Apache 2.0](LICENSE-APACHE), [GPL](LICENSE-GPL) and [AGPL](LICENSE-AGPL)
for the license options offered by the authors.

The adapter builds as an rlib. Each app supplies the final library and its
entry point. Both adapters use the workspace's `gpui` and `gpui_renderer_wgpu`.
The desktop and default iOS builds of `gpui_platform` omit this dependency.
The Android dependency disables the optional service packages. Apps can
depend directly on `gpui-mobile` with `default-features = false` and enable
individual features such as `media_session` as needed.

## Android

Use [the tap counter](../gpui_platform/examples/android_smoke.rs) as a small
NativeActivity host. Pass the AndroidApp to `gpui_platform::android_application`
once each time Android calls `android_main`. A recreated activity gets a new
native thread and event loop. Use the platform registered for that activity
and release any handles to the previous one. Embedded SurfaceView hosts have
their own registration in [host.rs](src/android/host.rs).

With the Rust target installed and the NDK C compiler, archiver and Cargo linker
configured for arm64 Android API 26, run from the workspace root.

```sh
cargo build --locked --target aarch64-linux-android -p gpui_platform --example android_smoke
host=crates/gpui_platform/examples/android
mkdir -p "$host/src/main/jniLibs/arm64-v8a"
cp "${CARGO_TARGET_DIR:-target}/aarch64-linux-android/debug/examples/libandroid_smoke.so" "$host/src/main/jniLibs/arm64-v8a/"
gradle -p "$host" assembleDebug
```

The [sample host](../gpui_platform/examples/android) uses Android SDK 36,
Gradle 9.3.1 and JDK 21. To adapt an existing Android app, follow these steps.

- Copy `target/aarch64-linux-android/debug/examples/libandroid_smoke.so`
  into the Android app's `src/main/jniLibs/arm64-v8a/`.
- Include [the Java sources](src/android/java) in the app's main source set and
  add the Gradle dependency `androidx.core:core-splashscreen:1.0.1`.
- Use `dev.gpui.mobile.GpuiActivity` as the exported launcher activity. Within
  that activity set `<meta-data android:name="android.app.lib_name" android:value="android_smoke" />`.
  Use the splash screen theme with a post-splash theme for the activity.
- Register the non-exported picker activities only when using their services.
  For system file opening, declare the non-exported `dev.gpui.mobile.GpuiOpener`
  provider with authority `${applicationId}.gpui.opener` and URI grants enabled.

Build the app with Gradle, launch it and check that tapping the glass panel
increments the counter. A Rust target check alone cannot exercise the Java
bridge, surface lifecycle or Vulkan driver.

## iOS

`gpui_platform::application()` uses [native UIKit and Metal](../gpui_platform_ios).
Its display link pauses when the scene is idle. Exercise this path with the
[iOS example](../gpui_platform_ios/examples/ios.rs).

To evaluate the alternative wgpu path, use `gpui-mobile` from a separate
staticlib host. On the main thread, register the app with
`gpui_mobile::ios::ffi::set_app_callback` before `gpui_ios_run_demo`. Get the
window with `gpui_ios_get_window`, install `gpui_ios_set_frame_waker` and
drive `gpui_ios_request_frame` from CADisplayLink. Pause when it returns false
and resume on wake. See [the host interface](src/ios/ffi.rs) for pointer
lifetimes, input, resizing and lifecycle events. Use one host per app.

## Checks

```sh
cargo test --locked -p gpui-mobile
cargo test --locked -p gpui-mobile --no-default-features
cargo check --locked --target aarch64-apple-ios -p gpui_platform -p gpui-mobile --features runtime_shaders
cargo check --locked --target aarch64-linux-android -p gpui_platform -p gpui-mobile
```

Host tests cover shared Rust code. Cross-check the target modules with the
respective SDKs and test the final app on hardware before comparing frame times.
