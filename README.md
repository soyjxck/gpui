# GPUI

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/zed-industries/gpui/blob/main/LICENSE-APACHE)
[![Crates.io](https://img.shields.io/crates/v/gpui.svg)](https://crates.io/crates/gpui)
[![Downloads](https://img.shields.io/crates/d/gpui.svg)](https://crates.io/crates/gpui)
[![Docs](https://docs.rs/gpui/badge.svg)](https://docs.rs/gpui)
[![Discord](https://img.shields.io/badge/discord-%23gpui-7389D8.svg?logo=discord&logoColor=ffffff)](https://discord.com/invite/zedindustries)

## What is GPUI?

GPUI is a GPU-accelerated UI framework for Rust from the creators of [Zed](https://zed.dev) and [Delta](https://delta.dev). It runs natively on macOS, Windows, Linux, and FreeBSD, and in the browser via WebAssembly. iOS support is experimental. GPUI is free and open source under Apache-2.0.

This Hibiki fork also includes [GPUI Mobile](crates/gpui_mobile/README.md).
Android uses the workspace wgpu renderer. iOS uses native Metal by default
and can also be hosted through the mobile wgpu adapter.

## Pre-1.0 Status

GPUI is pre-1.0 and evolves actively alongside Zed and Delta, so releases can include breaking API changes.

**Rust version:** GPUI makes no guarantees about a minimum supported Rust version (MSRV) and tracks the latest stable release (`rustup update stable`). [Multithreaded web builds](https://gpui.rs/docs/platforms/web/), the default on web, require nightly Rust.

## Design Goals

* **Fast:** Draws directly on each platform's graphics API (`Metal`, `DirectX 11`, `wgpu`, WebAssembly) at 120fps.
* **Familiar layout & styling:** Flexbox layout alongside spacing, colors, borders, and hover states written as Rust method calls that read like Tailwind classes.
* **Declarative views, explicit state:** Views build element trees from state like React, without a Virtual DOM or hooks: update a plain Rust struct, call `cx.notify()`, and GPUI draws the next frame.
* **Proven in production:** Powers [Zed](https://zed.dev) and [Delta](https://delta.dev) every millisecond across desktop and the web.

## Start a desktop app with this fork

Install the [system dependencies](https://gpui.rs/docs/installation/#system-dependencies)
for your OS. [Download the desktop starter](https://github.com/soyjxck/gpui/releases/download/v0.3.0-hibiki.2/gpui-desktop-starter.zip),
extract it and run `cargo run --locked` in the extracted directory.

For an existing app, use the same [release tag](https://github.com/soyjxck/gpui/releases/tag/v0.3.0-hibiki.2)
for both crates in `Cargo.toml`. This selects the fork with `Styled::liquid_glass`
and `Styled::backdrop_refraction`. The crates.io packages follow upstream GPUI.

```toml
[dependencies]
gpui = { git = "https://github.com/soyjxck/gpui", tag = "v0.3.0-hibiki.2", default-features = false }
gpui_platform = { git = "https://github.com/soyjxck/gpui", tag = "v0.3.0-hibiki.2", default-features = false, features = ["font-kit", "wayland", "x11", "runtime_shaders"] }
```

This example enables macOS font discovery, Linux display backends and runtime
Metal shader compilation. With the Apple Metal tools installed you can remove
`runtime_shaders` to compile shaders at build time. Add `image` to the
`gpui_platform` features if your app needs image decoding. Native Windows
builds use `fxc.exe` from the Windows SDK.

Windows uses Direct3D 11 by default. To try Vulkan or Direct3D 12 on opaque
windows, add `windows-wgpu` to the `gpui_platform` features and set
`GPUI_WINDOWS_RENDERER` to `vulkan` or `dx12` before launch. The starter
exposes the same feature through `cargo run --locked --features windows-wgpu`.
See [Windows renderers](crates/gpui_platform_windows/RENDERERS.md) for
adapter inspection, composition fallback and performance measurements.

Commit your application's `Cargo.lock`. To upgrade, change all GPUI tags
together, including dev dependencies. Check any third-party widgets for a
dependency on another GPUI source and run your platform tests before shipping.

For mobile entry points and host setup, follow the [mobile guide](crates/gpui_mobile/README.md).

## Docs

* **[Get Started Guide](https://gpui.rs/get-started):** Set up your platform toolchain and open your first interactive window.
* **[Documentation](https://gpui.rs/docs/):** Guides on entities, contexts, views and elements, actions, async, accessibility, and testing.
* **[GPUI Rust API Docs (`docs.rs`)](https://docs.rs/gpui):** Searchable reference for every GPUI type, trait, and styling method.
* **[Official Examples](https://github.com/zed-industries/gpui/tree/main/crates/gpui/examples):** Runnable examples covering layout, text input, virtualized lists, custom shaders, menus, and AccessKit (`cargo run -p gpui --example hello_world`).

## Optional Dependency Patches

Some of GPUI's transitive dependencies have bugs that are fixed in forks but not in any release GPUI can use yet. GPUI doesn't apply these fixes itself, because Cargo ignores `[patch]` sections from dependencies. If you need a fix, add the matching entry to your application's root `Cargo.toml`:

```toml
[patch.crates-io]
# Linux: limits idle callbacks to about 10 ms per event-loop dispatch, so a flood
# of them can't starve input and display events. Not in any calloop release.
calloop = { git = "https://github.com/zed-industries/calloop", rev = "3759371fee14c40066d64777e2a36b6ffcc22590" }

# Linux and other EGL users: returns an error instead of panicking when an EGL call
# fails but eglGetError reports EGL_SUCCESS, which some drivers do. Not upstream.
khronos-egl = { git = "https://github.com/zed-industries/khronos-egl", rev = "42214b36347b108fd9630ca6254b96dde59e04fe" }

# Windows with the `screen-capture` feature, GPUI 0.3.0 and earlier only: fixes
# monitor names in the screen capture source list. Upstream fixed this in
# windows-capture 2.x (NiiightmareXD/windows-capture#148), but scap still depends
# on 1.x. Later GPUI versions don't include screen capture.
windows-capture = { git = "https://github.com/zed-industries/windows-capture.git", rev = "f0d6c1b6691db75461b732f6d5ff56eed002eeb9" }

# Web with the `multithreaded` feature, GPUI 0.3.0 and earlier only: silences
# wasm-bindgen's "using deprecated parameters for the initialization function"
# warning that each worker thread logs at startup. Threads work the same without
# it. Later GPUI versions depend on the fork directly.
wasm_thread = { git = "https://github.com/zed-industries/wasm_thread", rev = "0cf96c7708dfb97ccf3da50347e25edcf75d6937" }
```

## Community

Before contributing or participating in community spaces, please read the **[Zed Code of Conduct](https://zed.dev/code-of-conduct)**.

* **[Discord (`#gpui`)](https://discord.com/invite/zedindustries):** Chat with other builders and the Zed team, ask questions, and share screenshots.
* **[GitHub Discussions](https://github.com/zed-industries/gpui/discussions):** Suggest ideas, ask architectural questions, and share projects.
* **[Showcase & Ecosystem (`gpui.rs`)](https://gpui.rs/community):** Explore apps, libraries, and tools built with or for GPUI in [Awesome GPUI](https://zed-industries.github.io/awesome-gpui/) or [add your own project](https://github.com/zed-industries/awesome-gpui/blob/main/CONTRIBUTING.md).

### Contributing

If you'd like to help improve GPUI, read the **[Contributing Guide](https://github.com/zed-industries/gpui/blob/main/CONTRIBUTING.md)**:

* For bug fixes, docs, and examples, [open an issue](https://github.com/zed-industries/gpui/issues) and link your pull request to it.
* For new core features or architectural changes, start a [GitHub Discussion](https://github.com/zed-industries/gpui/discussions) first to align with maintainers.

## Thanks

GPUI is the work of the team at Zed alongside everyone in the community who has contributed code, platform fixes, bug reports, docs, and ecosystem crates.

## License

GPUI is free, open source, and licensed under **[Apache-2.0](https://github.com/zed-industries/gpui/blob/main/LICENSE-APACHE)**.

Bundled fonts have their own licenses in [assets/fonts](https://github.com/zed-industries/gpui/tree/main/assets/fonts). The [SVG example artwork](https://github.com/zed-industries/gpui/blob/main/crates/gpui/examples/svg/dragon.svg) is from [Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Dragon_clip_art.svg) and is licensed under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). The color-channel fixture is adapted from [Lucide Grip](https://lucide.dev/icons/grip); see its [license notice](https://github.com/zed-industries/gpui/blob/main/crates/gpui/examples/image/color.svg.LICENSE).
