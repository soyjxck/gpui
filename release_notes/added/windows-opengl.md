gpui_platform: Applications built with `windows-wgpu` can use
`GPUI_WINDOWS_RENDERER=gl` or `opengl` to request OpenGL in opaque Windows
windows. The renderer supports software GL drivers and uses grayscale text
on devices without dual-source blending. If initialization fails, GPUI
retries with Direct3D 11.
