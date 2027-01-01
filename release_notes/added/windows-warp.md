gpui_platform: Set `GPUI_WINDOWS_RENDERER=warp` to force Direct3D 11 software
rendering on Windows. By default D3D11 tries hardware adapters first and falls
back to WARP if none can create a compatible device.
