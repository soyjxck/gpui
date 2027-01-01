gpui_renderer_wgpu: Fix a panic when shaping text without any font runs. The
text now draws nothing, as on Windows.
