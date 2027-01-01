gpui_platform: Enable `windows-wgpu` and set `GPUI_WINDOWS_RENDERER` to
`vulkan` or `dx12` to try hardware rendering in opaque Windows windows.
Direct3D 11 remains the default and handles composition and fallback.
On Windows, `Window::gpu_specs().driver_name` now starts with the active API.
