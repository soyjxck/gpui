# Windows renderer measurements on Albedo

Keep D3D11 as the default. Vulkan and DX12 are opt-in for opaque windows.
All three presented on the NVIDIA adapter. The wgpu paths cost more to
initialize and neither showed a consistent frame cadence advantage.

## Setup

The machine ran Windows 11 Pro 10.0.26300 on an i9-13900K with a GeForce
RTX 4090. Windows reported driver 32.0.16.2147, Vulkan reported 621.47.
The desktop was 3840 × 2160 at 120 Hz with 125% scaling. These are visible
Win32 runs of the public GPUI application path. All probes rejected software
adapters. The release builds used Rust 1.100.0, the workspace lockfile and
the default release profile. The benchmark feature tree had no `test-support`.

Use the [probe instructions](RENDERERS.md#reproduce-the-measurements).
Run one probe at a time. Each process opens one 960 × 640 logical window,
warms each phase for 30 frames and measures 300 consecutive intervals per
phase. The UI phase has 14 rows. The text phase scrolls 48 rows including
Latin and Japanese text. The glass phase adds a 700 × 260 live refracting
panel over the same scrolling content. Timing runs disable pixel capture.

## Startup experiment

The first implementation created D3D11 before opening any wgpu windows.
The new one waits until a window actually needs D3D11. For this comparison
build the same example on `41935c07` and `bf63225f` with
`--features bench-support,windows-wgpu`. Save the executables separately.
Run `python script/windows-frames.py --exe <path> --frames 1 vulkan dx12`
for each build, reversing build order on every other pair. The API order
was reversed for pairs 3 and 4. Each launch starts a new process. Driver
and OS caches were left intact.

| API | Eager launch, ms | On demand, ms | Change in median | Second render, ms |
| --- | ---: | ---: | ---: | ---: |
| Vulkan | 388.6 (369–663) | 385.2 (346–403) | −0.9% | 375.5 → 367.0 |
| DX12 | 363.7 (302–405) | 309.6 (283–380) | −14.9% | 345.6 → 295.8 |

Launch is the parent-observed time to the first render's GPU log line.
The second render is measured inside the process from entry to `main`.
Values are medians of six launches per build with launch ranges in
parentheses. The DX12 reduction also appeared at the second render. Vulkan
varied more than its median change. These small samples do not establish a
general speedup across drivers.

## Frame cadence, presentation and cost

The original D3D11 baseline is `dde808e1` with the `window_frames` example
and its Cargo example declaration from `41935c07` added for measurement.
Build it with
`bench-support` alone and use `--baseline --exe <path>`. The candidate is
`62762b24` with `bench-support,windows-wgpu`. The verification-only stripe and
transparency checks are off during timing. The initial three D3D11 runs
before backend work were around 8.62 ms per render interval. The numbers
below come from a separate comparison of the saved baseline and the
candidate, run one at a time.

[All 16 runs](albedo-runs.csv) include per-phase maxima, elapsed times,
startup, CPU and Windows GPU Engine samples and PresentMon results. The
order was baseline / D3D11 / Vulkan / DX12, the reverse, Vulkan / baseline /
DX12 / D3D11, then DX12 / baseline / Vulkan / D3D11. Every run completed all
900 measured intervals. The desktop was shared with other applications
and builds. Foreground ownership was not controlled.

| Build and API | Measured seconds in run order | Largest render interval, ms |
| --- | --- | ---: |
| Original D3D11 | 23.951, 24.049, 7.758, 7.758 | 38.81 |
| D3D11 | 7.756, 7.758, 7.758, 7.757 | 11.01 |
| Vulkan | 7.778, 7.769, 24.632, 26.522 | 56.11 |
| DX12 | 29.999, 7.781, 26.938, 7.758 | 53.28 |

Six runs spent at least one phase near 33.33 ms per frame, consistent with
the application's inactive pacing limit. The cause was not isolated. The
tables below compare only the other ten runs, selected after measurement
by a total below ten seconds. This separates the two observed pacing regimes
and understates the worst tails. Throttling and presentation safeguards stayed
enabled. Each cell reports the median of the corresponding per-run statistics.

| API | Runs | UI p50 / p95 / p99, ms | Text p50 / p95 / p99, ms | Glass p50 / p95 / p99, ms |
| --- | ---: | --- | --- | --- |
| Original D3D11 | 2 | 8.62 / 8.77 / 8.98 | 8.62 / 8.79 / 9.12 | 8.62 / 8.80 / 8.97 |
| D3D11 | 4 | 8.62 / 8.70 / 8.98 | 8.62 / 8.70 / 9.21 | 8.62 / 8.78 / 9.26 |
| Vulkan | 2 | 8.62 / 8.92 / 9.16 | 8.62 / 8.80 / 9.46 | 8.62 / 8.85 / 9.11 |
| DX12 | 2 | 8.62 / 8.93 / 10.19 | 8.62 / 8.98 / 9.62 | 8.62 / 8.82 / 9.01 |

| API | Process CPU, ms | GPU busy p50 / p99, ms | Display interval p50 / p99, ms | Present to display p50 / p99, ms |
| --- | ---: | --- | --- | --- |
| Original D3D11 | 4,289 | 0.270 / 0.656 | 8.33 / 16.69 | 13.12 / 17.98 |
| D3D11 | 4,461 | 0.262 / 0.604 | 8.33 / 16.69 | 13.18 / 18.38 |
| Vulkan | 2,922 | 0.511 / 0.751 | 8.48 / 13.38 | 2.80 / 15.40 |
| DX12 | 4,117 | 0.315 / 0.689 | 8.47 / 12.93 | 10.00 / 22.05 |

CPU includes launch and warmups through the idle marker. The quiet second
measured zero CPU ticks in 14 runs and 15.62 ms in two. CPU accounting is
too coarse to resolve smaller idle differences. Including shutdown, median
idle CPU in the faster runs was 39 ms for D3D11, 70 ms for Vulkan and 31 ms
for DX12. The cumulative GPU Engine counter varied greatly between APIs.
The GPU figures in the table use PresentMon's per-present busy time.

PresentMon 2.6.1 (CapFrameX build) tracked each process and one swap chain
per run. Display and GPU statistics cover the process trace including
warmup, omitting unavailable values per column. Percentiles use sorted
sample index `floor(n * p / 100)` capped at the last entry. D3D11 used
composed flip. Most wgpu presents used hardware-composed independent flip.
In the faster runs 979–986 presents per trace had display timestamps.
Original D3D11 run 1 had only 366 of 967 and an anomalous 1.23 s p99
display interval. Missing timestamps cannot establish a dropped-frame
count. These traces do not measure input-to-photon latency.

Vulkan used about 35% less process CPU than the candidate's D3D11 in the
faster group, with nearly twice the median GPU busy time. DX12 had a higher
UI p99 and a higher p99 present-to-display delay. Candidate D3D11 used
about 4% more CPU than original D3D11 in this group, with overlapping
ranges and slightly worse text and glass tails. The small sample, different
flip modes and background activity limit attribution.

## Output and failure checks

The visible client area changed from 1198 × 761 to 982 × 653 after
minimize, restore and resize. Each API still showed foreground glyphs and
alternating rows. In device BGR, the refracted rim changed from `0e0eff`
to `0eff0e` while the adjacent control stayed black. Both requests for a
transparent window selected D3D11. The unpainted margin changed from
`696969` to `ffffff` with the backing window. These samples check content
and composition without establishing pixel parity for every font or DPI.

Unset and invalid preferences used D3D11. A child process launched with
`VK_DRIVER_FILES` pointing to a nonexistent manifest fell back to D3D11.
Forcing DX12 in the probe while opening a transparent window exited with
code 2 on the mismatch. The hardware tests also exercise injected surface
failure and shared-device loss. They compare the rendered glyphs byte for
byte across recovery in a mixed D3D11 and wgpu session. No physical driver
reset, multi-GPU laptop, other GPU vendor, HDR setup or non-Windows build
was tested.

With each of the three renderer preferences, the native suite passed 17
cases and the visual capture test passed. The five native tests reserved for
a dedicated window-manager desktop stayed disabled. The Windows library
suite passed 141 cases, with the three hardware tests run separately for
Vulkan and DX12. The disposable-desktop clipboard test remained disabled.
The shared renderer and text suites passed 17 and 45 cases respectively.

```powershell
cargo test -p gpui_platform_windows --features windows-wgpu,test-support --lib -- --test-threads=1
cargo test -p gpui_platform --features windows-wgpu,test-support --test renderer --test text_system
foreach ($api in 'd3d11','vulkan','dx12') {
    $env:GPUI_WINDOWS_RENDERER = $api
    cargo test -p gpui_platform --features windows-wgpu,test-support --test native --test visual
    if ($LASTEXITCODE) { throw "Failed on $api" }
}
```
