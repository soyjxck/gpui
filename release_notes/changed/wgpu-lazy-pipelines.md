gpui_renderer_wgpu: Compile render pipelines on first use and skip redundant draws of opaque rectangles. The first frame using a new effect may now incur its pipeline compilation cost.
