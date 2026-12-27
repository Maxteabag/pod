Source is the published i-slint-renderer-skia 1.19.1 crate, SHA256
8cfe63a57dc99c4a502b5cd805458380a98bcd30c80b21260d40597026fea11b.
Keep the original license files. The upstream lockfile, original workspace
manifest and packaging metadata are omitted.

The two hooks in lib.rs and itemrenderer.rs install an optional per-window
effect before children and inside draw_backdrop_blur. Apply the scene
opacity after rendering children so glass samples the unfaded background.
Keep the existing layer, opacity and rounded clip handling. Animated backgrounds need full
damage, including the first frame after removal. The application owns the
shaders. Recheck these hooks and the lockfile whenever upgrading Slint.

late_frame.rs and its use in wgpu_30_surface.rs: on Linux a frame that times
out (the display is off, the window is not composited) is awaited on a thread
of its own. Acquiring blocks for a second, and drawing again after every
timeout kept the UI thread blocked for as long as the display was off. The
surface is configured only after `LateFrame::stop`.
`frame_withheld` in lib.rs tells the application so: a window whose frames do
not come is not shown, and its animations can stop.
