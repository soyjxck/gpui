# Windows window renderers

Use `gpui_platform::application()` as usual. Keep `gpui` and `gpui_platform` on
the same revision of this fork. Set `GPUI_WINDOWS_RENDERER` before launch.

## Direct3D 11 and software rendering

With the default Windows features, an unset value or `d3d11` tries hardware
adapters in DXGI order. If none can create a compatible D3D11 device, GPUI
uses Windows Advanced Rasterization Platform (WARP) on the CPU. To force
software rendering even when hardware is available, run this in PowerShell.

```powershell
$env:GPUI_WINDOWS_RENDERER = 'warp'
cargo run --release
Remove-Item Env:GPUI_WINDOWS_RENDERER
```

`warp` works with or without `windows-wgpu`, including transparent windows.
It bypasses hardware selection and keeps using WARP after device loss.
If WARP itself cannot initialize, device creation returns an error.
The setting applies to windows. Offscreen D3D11 rendering still tries
hardware first.

## Vulkan, Direct3D 12 and OpenGL

With GPUI checked out next to your application, enable the feature on the
platform dependency.

```toml
[dependencies]
gpui = { path = "../gpui/crates/gpui" }
gpui_platform = { path = "../gpui/crates/gpui_platform", features = ["windows-wgpu"] }
```

Set the process environment before creating the application.

```powershell
$env:GPUI_WINDOWS_RENDERER = 'vulkan' # or 'dx12', 'gl', 'd3d11'
cargo run --release
```

Vulkan, DX12 and OpenGL require the feature. Without it, those requests use
D3D11. Unknown values also use D3D11. Each wgpu request selects one backend and
uses the system DirectWrite settings. Vulkan and DX12 require a hardware
adapter with dual-source blending. OpenGL (`gl` or `opengl`) uses the
installed WGL driver, which may render in software. If dual-source blending
is unavailable, text uses grayscale antialiasing. GPUI creates the OpenGL
pipelines at startup so that a GLSL compile or link error can trigger the
same fallback as an unavailable driver. The first opaque window creates
the device. Later opaque windows share it. If creating the native renderer
fails, GPUI retries with D3D11 on a fresh HWND. Check your `log` output for
the reason. Other window creation errors propagate to the caller. Inspect
each window, including secondary windows.

```rust
if let Some(gpu) = window.gpu_specs() {
    println!("{} {} {} software={}", gpu.driver_name, gpu.device_name,
        gpu.driver_info, gpu.is_software_emulated);
}
```

The driver name starts with `vulkan:`, `dx12:`, `gl:` or `d3d11:`. Both hardware
D3D11 and WARP report `d3d11:`. For WARP require `is_software_emulated == true`.
The device name typically reads `Microsoft Basic Render Driver`. For hardware
tests require the requested prefix and reject `is_software_emulated`.

Use an opaque window for Vulkan, DX12 and OpenGL. In-scene liquid glass works on
opaque windows. For desktop transparency, blur or Mica, set `window_background`
when opening the window. GPUI keeps those windows on the D3D11 composition
path. Switching an existing wgpu HWND to non-opaque at runtime logs a warning
and leaves it opaque. Reopen it or use D3D11 for applications that switch.
Headless rendering remains on the existing path. Once a native window is
open, a lost device is retried on the selected API. The vsync worker checks
idle windows too. Recovery preserves the atlas object and forces the scene
to be repainted. If the driver stays unavailable, the window cannot present
until recovery succeeds. Restart with `d3d11` to change APIs.

## Reproduce the measurements

Use a Windows desktop, Python 3 and the repository's release profile. Run
one workload at a time and leave the display and power settings unchanged.

```powershell
cargo tree -p gpui_platform --features bench-support,windows-wgpu -e normal,build,dev,features | Select-String 'test-support'
cargo build --release -p gpui_platform --example window_frames --features bench-support,windows-wgpu
python script/windows-frames.py --frames 1 d3d11 vulkan dx12
python script/windows-frames.py --frames 60 --verify d3d11 vulkan dx12 gl
python script/windows-frames.py --frames 60 --transparent --verify vulkan dx12 gl
python script/windows-frames.py --repeat 3 --gpu d3d11 vulkan dx12
```

Check software rendering separately. The probe requires software D3D11
for `warp` and rejects software adapters for all hardware runs.

```powershell
python script/windows-frames.py --frames 60 --verify warp
python script/windows-frames.py --frames 60 --transparent --verify warp
$env:GPUI_WINDOWS_RENDERER = 'warp'
cargo test -p gpui_platform_windows --lib warp_window -- --ignored
cargo test -p gpui_platform_windows --features windows-wgpu,test-support --lib warp_window -- --ignored
Remove-Item Env:GPUI_WINDOWS_RENDERER
cargo test -p gpui_renderer_d3d11 --lib warp
```

The D3D11 tests simulate empty and software-only adapter lists, verify the
device against the real WARP adapter and invalidate a session to exercise
recovery without resetting the system display driver.

The feature check should print nothing. Keep the probe visible and in focus.
Verification uses `PrintWindow` to check row colors and text before and
after minimize, restore and resize. It checks that a stripe changing from red
to green appears in the glass rim outside the stripe's actual bounds. The
transparent check requires D3D11 and samples the desktop through an unpainted
margin over two backing colors. Leave that area unobstructed. Run these checks
separately from timing. Each process has a 90-second watchdog.
Use `--baseline` only for a pre-selection D3D11 executable built with the same
example and `bench-support`. Pass its path with `--exe`.

The 960 × 640 logical window cycles through 14 UI rows, 48 scrolling text
rows and the same text under a 700 × 260 liquid glass panel. After 30 warmup
frames per phase, the probe measures 300 consecutive render-start intervals
in microseconds. These include compositor pacing and scheduling. They cannot
identify individual dropped presents. Startup runs from process launch until
the parent reads the first render's adapter line. `GetProcessTimes` counts
all threads through the start of idle, then two seconds of idle plus shutdown.
`idle_cpu_ms` samples one second starting 250 ms into this period. Windows can
round small CPU deltas to zero. The default inactive window limit is 30 fps,
so record any focus changes.
`--gpu` reads Windows GPU Engine running times for this PID during idle.
Divide the raw 100 ns ticks by 10,000 for milliseconds. Engine times may
overlap. For independent display timing, start PresentMon before the probe
in another PowerShell session. Use a unique session name and match CSV rows
to the probe's printed PID. This example covers one 300-frame-per-phase run.

```powershell
PresentMon.exe --session_name gpui-window --process_name window_frames.exe --no_track_input --no_console_stats --timed 45 --terminate_after_timed --output_file target/presents.csv
```

Read `MsBetweenDisplayChange` for display intervals, `MsUntilDisplayed` for
present-to-display latency and `MsGPUBusy` for GPU busy time. Attribute the
backend from GPUI's adapter line. The driver may also use DXGI to present
Vulkan frames. See [Albedo measurements](ALBEDO.md) for the comparison.

Run the hardware recovery tests independently of benchmarks.

```powershell
foreach ($api in 'vulkan','dx12','gl') {
    $env:GPUI_WINDOWS_RENDERER = $api
    cargo test -p gpui_platform_windows --features windows-wgpu,test-support --lib native_window_ -- --ignored --test-threads=1
    if ($LASTEXITCODE) { throw "Failed on $api" }
}
```

These tests inject a surface initialization failure to verify D3D11 fallback
and a device-lost flag to rebuild the surface and device. They check atlas
identity, read back a scene and wake an idle window in a mixed renderer
session. They do not reset the display driver.
