# Windows window renderers

Use `gpui_platform::application()` as usual. Enable `windows-wgpu` on your
`gpui_platform` dependency from this fork. Keep `gpui` and `gpui_platform`
on the same revision. Set the process environment before creating the application:

```powershell
$env:GPUI_WINDOWS_RENDERER = 'vulkan' # or 'dx12' or 'd3d11'
cargo run --release
```

Without the feature, or with an unset or unknown value, GPUI uses D3D11.
Selection is a preference. The hardware paths use a single wgpu backend,
DirectWrite settings and dual-source blending. A failed window initialization
retries with D3D11 on a fresh HWND. Check your `log` output for the reason.
Inspect each window, including secondary windows:

```rust
if let Some(gpu) = window.gpu_specs() {
    println!("{} {} {} software={}", gpu.driver_name, gpu.device_name,
        gpu.driver_info, gpu.is_software_emulated);
}
```

The driver name starts with `vulkan:`, `dx12:` or `d3d11:`. The remaining
driver fields depend on the driver. A test requesting Vulkan should require
the Vulkan prefix and reject `is_software_emulated`.

Use an opaque window for Vulkan and DX12. In-scene liquid glass works on
opaque windows. For desktop transparency, blur or Mica, set `window_background`
when opening the window. GPUI keeps those windows on the D3D11 composition
path. Switching an existing wgpu HWND to non-opaque at runtime logs a warning
and leaves it opaque. Reopen it or use D3D11 for applications that switch.
Headless rendering remains on the existing path.

## Reproduce the measurements

Use a Windows desktop, Python 3 and the repository's release profile. Run
one workload at a time and leave the display and power settings unchanged.

```powershell
cargo tree -p gpui_platform --features bench-support,windows-wgpu -e normal,build,dev,features | Select-String 'test-support'
cargo build --release -p gpui_platform --example window_frames --features bench-support,windows-wgpu
python script/windows-frames.py --frames 1 d3d11 vulkan dx12
python script/windows-frames.py --frames 60 --verify d3d11 vulkan dx12
python script/windows-frames.py --frames 60 --transparent --verify vulkan dx12
python script/windows-frames.py --repeat 3 --gpu d3d11 vulkan dx12
```

The feature check should print nothing. Verification uses `PrintWindow` on
the visible probe HWND to check row colors, text and a filtered glass region.
It minimizes, restores and resizes the window. Run this separately from timing.
The transparent check expects D3D11. Each process has a 90-second watchdog.
Use `--baseline` only for a pre-selection D3D11 executable built with the same
example and `bench-support`. Pass its path with `--exe`.

The 960 × 640 logical window cycles through 14 UI rows, 48 scrolling text
rows and the same text under a 700 × 260 liquid glass panel. After 30 warmup
frames per phase, the probe measures 300 consecutive render-start intervals
in microseconds. These include compositor pacing and scheduling. They cannot
identify individual dropped presents. Startup runs from process launch until
the parent reads the first render's adapter line. `GetProcessTimes` counts
all threads through the start of idle, then two seconds of idle plus shutdown.
`--gpu` reads Windows GPU Engine running times for this PID during idle.
Divide the raw 100 ns ticks by 10,000 for milliseconds. Engine times may
overlap. Use a presentation trace for scanout timing.

Run the hardware recovery test independently of benchmarks:

```powershell
foreach ($api in 'vulkan','dx12') {
    $env:GPUI_WINDOWS_RENDERER = $api
    cargo test -p gpui_platform_windows --features windows-wgpu,test-support --lib native_window_ -- --ignored --test-threads=1
}
```

These tests inject a surface initialization failure to verify D3D11 fallback
and a device-lost flag to rebuild the surface and device, check atlas identity,
then read back a scene. They do not reset the display driver.
