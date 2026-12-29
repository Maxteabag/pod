---
name: pod-desktop-themes
description: Author and install local Rust desktop themes or edit a Theme Studio document. Check colors, geometry, type and motion.
---

# Pod desktop themes

The Rust desktop supports local themes without a Host contract or server
setting. Check the installed desktop version's `desktop-rs/docs/theme-engine.md`
for folder support. Older builds with **Theme Studio** can still import one
document. Other clients do not load these files.

On Linux builds that list **Omarchy** in Settings → Appearance → Theme,
select `omarchy` to follow the active desktop palette live. The picker shows
the current theme name. Check for a readable `omarchy/current/theme/colors.toml`
under the state home (Quattro) or config home (Omarchy 3). The app watches
changes itself. Leave the desktop, hooks and Studio slot alone. Studio makes
a static copy. Other platforms omit this choice.

For an animated chat backdrop, select a bundled preset in Settings →
Appearance → Theme on a desktop build that lists it. The Prism family,
Silk Aurora, Liquid Mesh, Orbital Rings, Starfield Horizon, Ember Halftone,
Night Halftone and Cobalt Pool use dark glass. Riso Halftone, Compass Field
and Sunlit Muscat are light. Reduce Motion keeps the backdrop still. The
shader belongs to the bundled id and cannot be added to a local document.

To add presets without replacing the Studio slot, put a UTF-8 `.json` file
in the desktop app config directory's `themes/` folder. On Linux the default
is `~/.config/MaxTeaBag/ClarpSlint/themes/` under the usual XDG config root.
Use one complete object or an array. Give light and dark variants distinct
ids and labels, with `light` set to true or false. The desktop reads files
in filename order and arrays in source order. The first valid id wins.
Bundled ids, `omarchy` and `custom` are reserved. After restarting the desktop, check
Settings → Appearance → Theme or Ctrl+K for each entry. Diagnostics go to
the desktop log. Settings exports include ids and personal overrides.
Copy the preset files separately when moving to another machine.

Start from one complete object in `desktop-rs/core/src/personalities.json`
in a matching desktop checkout, or from a copy opened in Studio. Preserve
the field names, change the identity, then design the surfaces, typography
and grammar together. Use the schema and limits in
`desktop-rs/docs/theme-engine.md`. Theme Studio takes exactly one object
in JSON or TOML. Supply opaque sRGB hex or [lightness, chroma, hue] in OKLCH.
Only the scrim accepts alpha. The outer radius equals inner radius plus inset.
Passive counts derive neutral colors from sunken, raised and mutedText.
Only attention feeds use the accent pair. No count fields are accepted.

On desktop versions with the expressive grammar, set optional fields inside
`grammar`. Use `panelChrome` of `borderless`, `hairline` or `framed`
with `stroke` 0, 1 or 2 respectively. The `tactile` stream adds a recessed
readout. Choose `composerStyle` from floating, docked and sheet, and
`sidebarStyle` from floating, ruled and slot. The bundled display faces are
sans, serif, grotesque and mono. The optional `backdropGradient` takes a
`kind` of linear or radial and three opaque hex colors in `stops`.
`texture` can be none, paper-grain, dot-grid, linen, fine-noise or
ambient-glow. Keep `surfaceOpacity` within 0.70–1.0. Check the Studio
readout for worst-case contrast. Older files can omit these fields.
The binary prints the included font notices with `--font-licenses`.

The editor validates a draft before applying it. Report the diagnostic and
adjust the source if validation fails. A preview is not a saved change.
Applying replaces the local custom slot. The button states when it will also
clear that slot's color and font overrides. Preserve unrelated preferences.
For a requested portable theme, supply the standalone document via pod-files.
Do not publish a desktop theme as a dashboard, a Host setting or a full
settings export.

The Rust desktop also has Settings → Appearance → Window opacity
(`appearance/windowOpacity`, default 100%). Drag the slider or choose a preset. A theme’s
reading limit can raise the applied percentage. Personal color overrides
keep the window opaque. Blur depends on the window system and compositor.
The theme’s own `surfaceOpacity` changes panel fills separately.
Settings → Keyboard → Show keyboard hints (`appearance/shortcutsVisible`)
controls the shortcut bar and, in Keyboard mode, the inline key labels.
Ctrl+Shift+K changes the same preference. The defaults are on for Keyboard
mode and off for Standard. Overrides apply to both modes. Reset or choosing
the current mode’s default restores the automatic behavior.
