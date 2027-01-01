gpui: Fix panics for frame rates so low that one frame is too long for the
clock, in `Animation::with_max_fps`, `TimedTransformation::with_max_fps` and
`refresh_interval_from_hz`.
