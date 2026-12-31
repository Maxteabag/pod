# Desktop theme engine

The Rust desktop offers 66 bundled presets. Open **Settings → Appearance → Theme** or
search for **reading theme** in **Ctrl+K**. The picker shows the active choice,
a sample of each palette, its typeface and a description. Search also matches
material, density, stream and type categories. Enter applies the selection to
the running window. Left and right step through presets from Settings.

## Follow Omarchy on Linux

Choose **Omarchy** in the theme picker to follow the desktop. Its preview
names the current palette. The selection stays `omarchy` across restarts and
desktop theme changes. Theme Studio takes a separate, static copy.

The Linux app reads `omarchy/current/theme/colors.toml` under the state home
(Quattro) or config home (Omarchy 3), including the standard
`~/.local/state` and `~/.config` locations. It requires a readable foreground
and background, accepting semantic names, short aliases and ANSI colors.
Mode comes from `mode`, `theme_type`, the `light.mode` marker or the background.
The app adapts tones in OKLCH and checks each result with the same compiler
as Studio. It can adjust the accent and status colors to keep them readable
and distinguishable. An incompatible saved color override stays on disk
and is skipped while it fails validation.

The app watches `current/` and its active theme with inotify. It needs no
hook, background polling or wallpaper access. A missing or invalid palette
hides the choice at startup. During a switch the last verified palette
stays visible until a valid replacement arrives. The Linux headless check
`omarchy` exercises the picker and two directory swaps in a private profile.

## Animated presets

Animated presets draw a moving horizon in empty chats and a quieter version
behind the composer in an active chat. Choose Liquid Prism, Aurora Prism,
Solar Prism, Crimson Prism, Arctic Prism, Silk Aurora, Liquid Mesh, Orbital
Rings, Starfield Horizon, Ember Halftone, Night Halftone or Cobalt Pool for
dark glass. Riso Halftone, Compass Field and Sunlit Muscat use light surfaces.
Rose Thread draws fine green and pink contours. Storm Smoke draws layered
clouds at half resolution. Dune Grain sweeps terracotta, moss and midnight
across grained paper, with a slow glint along the arc. The arc shows
in full below the words of an empty chat. Everywhere else it steps back, so
names, times and settings on the page stay readable.
Each has a Light variant in the same picker.
All three use a 30 fps ceiling on GPU and software. Reduce Motion holds a single frame. The animation pauses while the window
is hidden. A local copy of a preset inherits its colors and geometry only.

## Textured glass

Tidal Reed and Jade Reed bend two pools of light through vertical ribs.
Honey Veil and Rose Veil soften the light along concentric arcs. Iris Cut
and Polar Cut use slanted crystal facets. Each has a Light companion.
These backgrounds stay still behind the transcript. The folds change where
the renderer samples the verified gradient, so even the thinnest reflections
stay within the same contrast bounds. Fine noise softens colour banding.

## Install local presets

Put a UTF-8 `.json` file in the `themes` folder beside the desktop's default
`settings.json`. Restart the desktop after adding, replacing or removing
files. The default folders are

- Linux — `~/.config/MaxTeaBag/ClarpSlint/themes/`
- macOS — `~/Library/Application Support/com.maxteabag.Clarp.desktop/themes/`
- Windows — `%LOCALAPPDATA%\Pod\Desktop\themes\`

If `XDG_CONFIG_HOME` is set, it replaces `~/.config` on Linux or the
desktop's app config directory on macOS and Windows.

Each file holds one complete theme object or an array of objects in display
order. For a light and dark pair, give each its own id and label, such as
`slate-light` and `slate-dark`, and set `light` to `true` and `false`
respectively. Both appear in the same picker. Selecting one also switches
the native widget color scheme.

Files load in filename order after the bundled presets. The compiler checks
each entry. The first valid definition of an id wins. Bundled ids,
`omarchy` and `custom` are reserved. The desktop logs unreadable files, malformed JSON and
rejected entries. Other valid entries remain available.

The desktop remembers the selected id and any personal overrides. To use
the same selection on another computer, copy the theme files separately.
If the selected id is missing at startup, the desktop uses Obsidian Frost Dark. Opening a preset in Theme Studio edits a copy.
Applying it replaces the Studio slot and leaves the original file intact.

## Edit one theme

**Theme Studio** in Settings or Ctrl+K starts with a copy. Paste one JSON
object or a TOML document, or open a local file. The sample and measurements
update as the source changes. An invalid draft remains editable. Apply commits
one custom slot and selects it. Cancel discards a draft. The slot keeps a
stable internal id of `custom` even if the source came from a preset.

The document and selection travel together in a locked settings update. A
concurrent replacement prompts for a fresh decision. When the slot has font
or color overrides, the action explicitly offers to clear those overrides.
Other presets retain their overrides. An unwritable settings file leaves the
editor open. In memory-only sessions the choice lasts for that process.
Export settings includes the custom document with its selection.

Use any single object in [personalities.json](../core/src/personalities.json)
as a complete example. In TOML, write the top-level values first and the
grammar under `[grammar]`. Spellings and case are significant. The schema
requires the following groups.

- Identity uses `id` (lowercase ASCII, digits and hyphens), `label` and `detail`.
- Reading uses an ordered `fontFamilies` array, `fontPixelSize` from 15 to 18,
  a pixel `measure` and a boolean `light`. The nominal measure is 55–95
  characters at an estimated advance of 0.5 em or 0.6 em for a mono face.
  The installed family and actual glyph widths depend on the machine.
- Opaque color values accept `#RRGGBB` or an OKLCH array with lightness
  0–1, nonnegative chroma and hue in degrees. The scrim also accepts
  `#AARRGGBB`. An out-of-gamut triple fails before conversion. The compiler
  measures the final 8-bit display values.
- Surfaces use `window`, `background`, `sunken`, `raised`, `control`, `hover`,
  `bubble`, `dangerSurface`, `border`, `rule`, `shadow` and `scrim`.
- Content uses `text`, `chromeText`, `mutedText`, `faintText`, `secondary`,
  `link`, `accent`, `accentText`, `focus`, `danger`, `success`, `warning`,
  `selection` and `selectedText`.
- The top-level `radius` must equal `grammar.inner + grammar.inset`.
  Geometry uses even inner radii 0–16, even insets 0–8, a stroke of 0, 1 or 2
  and even targets 32–48. The header must also fit the largest tested type.
- Material is `flat`, `lifted`, `recessed` or `glass`. Rhythm is `compact`,
  `regular` or `airy`. Stream is `editorial`, `bubble`, `log` or `tactile`. Chrome is
  `sans`, `mono` or `serif`. Avatar is `round`, `soft` or `tile`. All five
  field names are lowercase.
- Type uses `weight` 500–800, `tracking` −0.5–1, `ratio` 1.125–1.333,
  `leading` 1.35–1.6 and `uiLeading` 1.2–1.4. Duration is an integer
  `duration` in milliseconds from 80 to 400, with `damping` 0.8–1.2.

## Expressive materials

These optional settings live inside `grammar`. Old files keep working without
a schema version or migration. Use a complete object from the catalog as a
starting point. An object containing just these settings is incomplete.

- `panelChrome` defaults to `borderless`, `hairline` or `framed` for stroke
  0, 1 or 2 respectively. If specified, both fields must agree. Borderless
  themes require a directed OKLab lightness step of at least 0.035 between
  sunken, canvas, raised and control. Bubble and tactile streams also
  check the outgoing card against the canvas. Adjacent contrast must stay at or below
  1.5:1, including the extremes of the wash, grain and glass.
- `composerStyle` selects `floating`, `docked` or `sheet`. `sidebarStyle`
  selects `floating`, `ruled` or `slot`. Both default to `floating`.
  The dock can span the pane while the editable surface still follows the
  transcript lane. The composer uses an even inset at least four pixels
  larger than its stroke. Its corner radius follows that actual inset.
- `displayFace` selects `sans` (Figtree), `serif` (Lora),
  `grotesque` (Space Grotesk), `mono` (IBM Plex Mono) or `paper-mono` (Paper Mono). It defaults to
  the chrome family category. Keep `fontFamilies` for body text. The
  desktop embeds these five families plus Nunito and Atkinson Hyperlegible Next.
  Every built-in starts with an embedded face. Older selections still
  appear in fallback order. File themes and personal font choices can
  continue to prefer system faces.
  Unsupported scripts, emoji and missing glyphs can still trigger system
  fallback. Use `clarp-slint --font-licenses` to read the included notices.
- `texture` defaults to `none`. Choose `paper-grain`, `dot-grid`, `linen`,
  `fine-noise` or `ambient-glow` to add depth. Each sample is within 1.05:1
  contrast of its local base. The sidebar uses its own sunken base.
- `surfaceOpacity` is between 0.70 and 1.0, default 1.0. This changes the
  fill, keeping text and icons opaque. The compiler checks source-over
  bounds including byte rounding. A manual change to the underlying
  palette disables decorative layers to keep the chosen colors visible.
- `backdropGradient` is optional. Use `linear`, `radial`, `reeded`, `frosted` or `faceted` with exactly
  three opaque sRGB stops. The radial light starts near the upper left.
  This example comes from Obsidian Frost Dark.

```json
{
  "kind": "radial",
  "stops": ["#042c38", "#14223e", "#2a1843"]
}
```

Both renderer and validator use a 513-entry sRGB ramp. The middle stop is
entry 256. Checking all entries catches a contrast dip between acceptable
stops. The luminance span across the ramp must stay within 0.10. Texture
bounds, opacity, WCAG and absolute APCA Lc are checked before a preset
enters the catalog. The renderer retains one native-resolution image for
each of the canvas and sidebar. A resize, scale change or material edit
replaces the affected image. Scrolling moves the rows over that static layer.
There is no live backdrop blur. The separate specular edge carries no text.

## Build and runtime

The core build script loads both catalogs with `beauty-compiler`. Validation
rejects missing or unknown fields, duplicate or reserved catalog ids, and
violations of the color and geometry checks. Generated Rust provides a typed
`Grammar` and byte-exact `Paint` for each id. The normalized catalog retains
the existing reading-theme metadata API. The app and component lab build
scripts generate the Slint defaults and length scales in their own OUT_DIR.
No generated file is written into the source checkout.

The runtime feeds Paint into Palette and Grammar into Design. Look carries
the user's scale and layout preferences. The same row layout measures and
draws a transcript. Its cache key includes theme geometry. Portrait cache keys
include the silhouette. The Studio validator is the same Rust function the
build calls. The Slint syntax audit is a build-only dependency.

To add a feature, compose `Surface`, `Panel`, `Row`, `Chip`, `Button`, `Badge`,
`Composer`, `MessageBubble` and `SectionHeader` from `ui/primitives.slint`.
Use their state and tone properties. Keep input handling, accessible names,
focus and callbacks in the feature. Choose spacing from `Space`, fixed
extents from `Grid` in `@beauty/tokens.slint`, fonts from `ChromeText` or
`ChatText`, and motion from `Look` or `Design`. Keep preset ids out of
feature components. Every file under `slint-app/ui`, including unreferenced
components, passes through the Slint parser. Nonzero raw length literals,
literal colors, direct color constructors and unapproved animation timings
fail the build. Media mattes and optical stroke widths live in the generator.

## Chrome layout

The syntax audit checks fixed dimensions and the bindings shared between
components. Use `Design.clearance` around bordered composer actions. The
outer radius includes that padding so the inner controls stay concentric.
Center shorter items in horizontal rows with `cross-axis-alignment: center`
or an explicit centered position. Keep `AvatarArt.ring-outset` inside a
clipped row after density adjustments. Busy names and unseen Stories take
the primary accent. Replies and the Standard composer use
`Look.reading-lane` at the current zoom.

Text without a leading button keeps at least 12 logical pixels inside
the nearest painted input border. Use `Design.input-inset` for a fixed
field or the recessed composer. In an empty pane or a split where the
actions move below the draft, count any outer padding once. The hint
and the first typed line share their horizontal position and font metrics.
For a single-line field, `Look.field-shift` uses the hint’s letter shapes to
set a stable baseline for both text and caret. It preserves the renderer’s
baseline for unsupported faces and scripts. Multiline text starts at the top.

The targeted `slint-app/tests/check.sh composer-placeholders` check uses
the headless E2E binary. It measures the empty composer in every preset,
three stacked layouts and a field with a fixed hairline in a borderless
theme. It also samples the actual letters in the PNGs and checks that
their midpoint is within one logical pixel of the centerline.

Use `TooltipArea` for hover text. Each window that hosts these controls
draws one `TooltipOverlay` as its last child, above the pane clips.
Repeated choices in popup menus need a bounded scroll viewport. The model
picker is limited to 55% of the window or 340 logical pixels, whichever
is smaller. Error notices cover a whole header row without moving the
reader's place in the transcript.
The compiler checks statically known offsets, padding and row heights.
For dimensions that depend on the rendered window, run
`slint-app/tests/check.sh chrome` and `slint-app/tests/check.sh avatars`
on the build machine with the E2E binary. The checks inspect the actual
control boxes and rendered ring pixels across the sidebar layouts.

## Short labels and ink measurements

The build reads vertical glyph extents from each embedded font. For a
single-line `ControlLabel`, the baseline and the highest and lowest ink
in the word determine its vertical offset. This keeps the full word
centered even when it includes a descender. The offset stays within the
available space. The renderer handles unsupported characters, combining
marks and font families outside the compiled Latin tables normally.

The component lab uses fixed calibration faces and records their names
alongside its measurements. The full desktop captures exercise the actual
theme families. The lab retains the three horizontal slices for inspection
and measures complete icons, labels and keys. In a stacked card the title
and key share a line, the key frames its digit, the divider spans the
content width and the body balances the title. Missing ink fails the
check. Vertical margin difference and band drift must each stay within
1.25 logical pixels, and left/right margin difference within 2.5.

## Counts and alerts

The chat header shows the artifact count. The navigation rail keeps the grid icon clear. A total defaults to
`Palette.count-surface` and `Palette.count-text`. The compiler takes the rail
and raised lightnesses, caps their difference at 0.08 in OKLab and removes
chroma. It also removes chroma from the theme’s muted ink. The resulting
surface must stay within 1.5:1 of the sunken rail. Digits need at least
4.5:1 and absolute APCA Lc 60 against that surface. The same rule applies
in Studio. No additional document fields are needed. When a personal
override makes the original digits illegible on a preset, the adapter
chooses the closest readable neutral surface without changing the saved
override. Clearing the override restores the compiled pair.

Only the attention and intentions-attention feeds use `Palette.alert-surface`
and `Palette.alert-text`, the verified accent pair. Selection changes the
rail indicator independently. The component lab’s `nav-rail` story places
the Artifacts count directly above the bell for comparison.

## What is measured

- Body and chrome require WCAG 7:1 and absolute APCA Lc 75. Secondary and
  signal colors require 4.5:1 and Lc 60. Focus requires 3:1 and Lc 45 on
  interactive surfaces, plus 3:1 against the border. The selection fill must
  differ from surrounding surfaces by at least 0.04 OKLab lightness and 8
  CIEDE2000 units. No legacy preset is exempt.
- Adjacent sunken, window, raised and control layers need a directed lightness
  step of at least 0.018. The direction reverses for light themes. Chromatic
  status hues need 30° of separation. Five signal pairs need ΔE00 ≥ 12 under
  normal vision and three simulated color-vision deficiencies. For saturated
  amber primaries (OKLCH chroma ≥ 0.12, hue 48°–90°), use coral danger
  (5°–43°) and green success (120°–166°), each with chroma ≥ 0.04.
- The sidebar proof checks header line and target space at the worst width
  and scale endpoints. The renderer checks actual instances at 100% and 125%
  chrome size and chat zoom. Preset guarantees apply before deliberate personal
  font or color overrides. Studio rejects invalid color combinations.
- Plain prose uses font metrics to scale its line height. Rich styled text
  retains the toolkit's shaping and line metrics. The glass treatment uses a
  tinted translucent gradient. The geometry tests cover named regions and
  measured visible rows. Arbitrary text, translations and every possible
  combination of manual settings are outside that evidence.

## Reproduce on the build machine

From `desktop-rs`, use the remote build wrapper for Rust and Slint. The
prebuilt E2E binary is required by the render driver. On that same build
machine, `tools/visual-matrix OUT` drives seven real screens for every preset
and all three sidebar modes at both scales. It uses a private D-Bus and a
fake Host. Organization data is synthetic. The matrix records frame numbers,
logical boxes, pixel ranges, file hashes and exit statuses. Supply
`CLARP_VISUAL_REVISION` with the source revision for the report.

The core `theme_proofs` example emits JSON. With that output and the matrix,
`tools/theme-showcase OUT/manifest.json proofs.json report.html` verifies
the captures and builds the offline comparison with FFmpeg. Add
`--studio DIR` for the screenshots from the separate `theme-studio` check.

## Inspect the interactive controls

The desktop checks option widths in two places. The Slint audit rejects
a growing horizontal choice list with no measured rows or scroll range.
It also checks that the input to the picker grid includes the label
measurement and two horizontal insets. The headless driver shapes the
actual glyphs, including the selected weight. Every ordinary effort needs
at least 8 logical pixels per side, 6 additional pixels of height and a
gap to its neighbours. The keyboard walk visits the last wrapped row,
checks its viewport and verifies the exact choice sent to a fake Host.

The focused regressions in `beauty-compiler/tests/desktop_geometry.rs`
exercise good and broken geometry independently of the generated tokens.
With `slint-audit` enabled they also change a binding in each real Slint
source and require the diagnostic for that particular defect.

On the Linux build host, run `slint-app/tests/check.sh NAME OUT` with a
fresh output directory for each scene and the prebuilt E2E binary.

- `gallery-values-fit` pins Hacker to 180% interface text at 480 × 480.
  It checks the query after narrowing to 320 pixels, Home, End, deletion
  and a pointer edit. The existing `gallery-values` walk then checks both
  transcription engine names at 480 and 400 pixels. It keeps the third
  result visible through a wide return and a 400 × 300 window, then uses
  Up, Down and minus to select the shorter value.
- `gallery-key-help` captures the start and end of contextual help in
  the composer and transcript. It checks reassigned and missing shortcuts,
  double presses, paging and focus restoration with isolated settings.
- `gallery-binding-names` checks for duplicate shortcut names in the
  selected language. It compares similar actions in the sidebar, profile
  and backend picker, cancels both profile option prompts, and shows
  floating playback, pane movement, chat zoom and interface size.
- `gallery-bindings` opens the key bindings editor with Ctrl+Alt+comma.
  It filters with /, clears an empty result, then finds Next agent.
  It declines a Ctrl+J conflict, opens the profile JSON with Tab and
  returns to chat without changing the binding. Each capture logs the
  filter value and the bounds of the dialog, heading and reset button.
- `gallery-options` checks eight Effort choices and sends the last one to
  the fake Host. It also tries to pack the measured strings on one line.
- `settings-scope` selects both tabs by click and number key in the desktop layout. It checks the actual inset, effective radii and
  painted curves of the frame and selected tab.
- `gallery-launch-choices` holds a same-Host catalog refresh while the
  Model popup previews a cached choice. The new catalog reuses its label
  and position for a different ID. Return and Space must leave the
  original selection alone. The check verifies the model in the request
  after Start is explicitly confirmed against the test Host.
- `gallery-connection` checks six states in the shortcut bar and dialog.
  With `CLARP_HEADLESS_SIZE=290x800 CLARP_LANGUAGE=es CLARP_CHECK_SCALE=180`
  and `CLARP_CHECK_THEME=cyber-terminal`, the retry prompt needs two lines.
  The check scrolls to the saved Host, pairing and work sign-in actions,
  checks each translated caption and removes a temporary saved Host.
- `gallery-connection-scope` switches both Settings tabs at 290 px. It
  checks caption fit, the Host status dot, the independent update badge
  and the visible connection action during an outage, retry and recovery.
  Use `CLARP_CHECK_THEME=cyber-terminal CLARP_CHECK_SCALE=180` and run
  with `CLARP_LANGUAGE=en` and `CLARP_LANGUAGE=es` for long labels.
- `conversation-view` opens a single step with the pointer and a longer
  reply's work with W. It checks that the wrench and its hit target share
  the same pill as Copy. The frame check follows the outer curves and
  edges and looks for a stray horizontal stroke at each band join.

Exercise these scenes with `CLARP_CHECK_THEME=obsidian-frost-dark` and
`CLARP_CHECK_THEME=swiss-editorial` at `CLARP_HEADLESS_SIZE=1280x800` and
`1280x800@1.25`. The suffix scales device pixels independently of type.

The `sidebar` check follows a busy agent with unread news through motion,
Reduce Motion and completion. The arc and idle dot use one slot. The
`branch-siblings` check reads the actual preview in each expanded chat
row and keeps its origin in the accessibility description.

On the Linux build machine, use the same prebuilt `clarp-slint` binary
with the `e2e` feature as for the visual matrix. Run `tools/ui-gallery OUT`
from `desktop-rs` with a new directory for each run. The fixture expects
the checkout's `static/avatars` folder alongside `desktop-rs`. Select a
smaller case with `--theme cyber-terminal --walk queuebar`. Repeat either
option to include more cases. `--jobs 3` runs three isolated windows at
once. Set `CLARP_CHECK_PROFILE=release` for a prebuilt release binary.

The default gallery starts seventeen walks on five presets in a 1280 × 800 window.
Each starts its own fixture, private bus and scratch profile. The gallery
includes the composer, right-click and keyboard menus, new chat and model
selectors, profiles, Updates, organization, dashboards, artifacts,
Quick Summon, voice and Stories. The data is synthetic. A few checks set
the bridge model directly, including the organization owner and the
posterless Story. They verify the rendered interface, with no sign-in or
media service required. The queue walk deliberately switches the chrome
from 100% to 150% in a 30% split, or to 180% when requested with
`--percent 180`. This option changes the initial chrome and chat zoom
independently of the device scale. The `values` walk steps
between two transcription modes with the same prefix. It verifies their
full labels and the selection request on an isolated fixture. It uses no
audio. The `sheets` walk navigates keyboard help to its last action and
back, checks all six skill filters and selects the final one. The
`findbar` walk measures both text insets inside a narrow chat bubble,
independently of the gutter used to highlight the active result. In log
themes the mark sits on the same side as the scrollbar. The walk hovers
the track and checks that the thumb widens without covering the mark on
either the reply or the prompt. The text width is unchanged when a match
appears. The space for the rail grows from 4px to 10px as the reading
lane approaches 150px. The lane uses spare room on the left first,
keeping the clock and the leading edge of the tint inside the pane.

Run `slint-app/tests/check.sh gallery-pair-width OUT` for the Hacker
Pair byline. With a 16px scrollbar, a 229px pane becomes a 230px pane
as the log prompt starts adding space around its chevron. The check
widens that pane in steps through 262px. It verifies the same word still
fits on one line and the sender, clock and Copy button stay separate.
The Copy tooltip must clear both the message and the button.

The `dashboard` walk checks fourteen metrics with and without deltas, scrolls
to the last status badge, and presses Tab through the actual buttons. Return
selects the last tab and sends one action to the fixture. The window then
narrows to 660 × 800 for the two Artifacts filter captures. The walk checks
the agent name, shortcut labels, and selected chips after digit shortcuts
and replacement of the filter model. To start with a narrow dashboard and
large type, run `slint-app/tests/check.sh gallery-dashboard OUT` directly.
It defaults to Cyber Terminal at 180% in an 850 × 800 logical window with
a 1.25 device scale, which also exercises fractional focus bounds.

The `scroll-models`, `scroll-keys` and `scroll-jobs` walks move to both
ends of overflowing lists with the wheel and pointer. Each checks the
painted thumb against its track, the rounded frame and the gap from nearby
click targets. The jobs walk clicks inside the last Stop target and cancels
the confirmation. The model walk selects the last of nine choices. The
`scroll-chat` walk compares the expanded thumb at both ends with the
available drag distance. Set `CLARP_TEST_SCROLL_WIDTH` to a value from 1
through 16 to check a specific thumb width in logical pixels.

For a narrow canvas at large type, run
`tools/ui-gallery OUT --theme cyber-terminal --walk panebar --percent 180`.
The check opens More on a local draft and verifies the shaped audio label,
the editor and the controls beneath it in the same frame. The layout
mutations for these checks are in `beauty-compiler/tests/scroll_edges.rs`.

The `workspace-chrome` check resizes a real split to 88 and 92 logical
pixels. It checks the first letter against the painted glass frame, the
warning, both header actions and both stacked composer keys. At that size
even a short word can exceed the preferred bubble width. The layout reserves
three em plus two insets where space allows, keeping Copy inside the pane.
The saved percentage still applies once it offers that much room. The check
exercises both 30% and 55% with a 24-hour timestamp. It also measures the
full AM/PM string with the renderer. A long clock can move below a short
outgoing bubble. In other streams it can use the inline Copy column once
the footer clears the button. Both remain part of the measured message.
A hover and click check reaches Copy and verifies the isolated clipboard.
Run `slint-app/tests/check.sh workspace-chrome OUT` on the test machine.
Every run exercises log clocks at 14px with a 2px paragraph gap and 15px
with no gap, plus bubble widths of 55% and 30%. The check uses the selected
theme for the cases its stream supports, temporarily selecting Hacker for
log or Lemon Pop for bubbles when needed. It verifies the live stream,
restores the original settings after each pair and checks the palette again.
Set `CLARP_CHECK_THEME` to exercise a specific preset in the same walk.

Run `slint-app/tests/check.sh work-rollover OUT` to scroll a running turn
offscreen just before it reaches one hour. The check compares the stored
height and scrollbar prefix across the tick, returns to the same row and
clicks its O shortcut. Use `work-rollover-long` for the nine-to-ten-hour
transition in a 76px split. The 58px work header must show the seconds,
and both the prompt and reply must fit their full 12-hour timestamps.
Inside expanded work, Copy must clear the first line of commentary and
the timestamps must stay inside the rounded outline.
Set `CLARP_CHECK_CODE_FONT` to repeat that check with another installed face.

The `modules-ui` check scrolls to a required module. It shapes the title,
status, policy and cost independently of the accessible name. Compact cards
stack all four labels when the badges would consume the name. Wide ones
preserve the inset badge corners. For the hook duration and both usage
metrics, the check compares the rightmost ink on the last line with the
shaped width of the final amount and its unit. The duration and estimate
keep their plain accessible labels. When the sidebar and rail would leave
less than 420 logical pixels for Settings, the sidebar temporarily gives
the page its space. The check resizes to 580 and 520 pixels, verifies both
janitor titles and the Host, Refresh and Install controls, and checks that
the sidebar returns at its original width. It also measures the editor
caption gap and the clearance needed by an expanded scrollbar. In Settings,
Ctrl+B confirms the sidebar choice for Chats and keeps keyboard focus in
the form. If the sidebar had focus, its search field hands off to Settings
search and its chat list hands off to the Settings list. The `settings`
check types into the search field after toggling the sidebar off and back on.

Search for `home` with the chat list open. A long export path or keyboard
reference moves below the name and scope badge when it cannot fit beside
them. The row grows with the wrapped value. The `settings` check compares
each visible name with its unwrapped width and verifies the position of
the scope, description, value and action chevron inside their own row
at 760 and 1280 logical pixels. It repeats the compact check at 150% text
size and requires the short Ctrl+B value to remain inline.

The Settings list tints the current action while it has keyboard focus.
Resizing keeps that action visible. A deliberate scroll preserves the
reader’s position until keyboard navigation resumes. The check samples
the painted selection, shrinks the viewport past the entire Import row
and verifies the offsets after paging and wheeling. It observes the
Export action from both Enter and a click on the path without writing a
file. Use `CLARP_CHECK_THEME` to select a preset for the scope and search
checks.

Inspect the PNGs alongside `manifest.json`. The manifest records the
binary hash, each captured image hash and failures. A missing capture,
wrong image size, failed app check or changed binary fails the driver.
The checks include named controls, individual menu arcs, action insets,
typed and highlighted search text, and clickable rows in compact panes.
They do not establish that every translation, custom font or window size
fits. When adding a surface, capture a populated example and a constrained
one, include its expected frame names in `tools/ui-gallery`, and check the
actual text, bounds and resulting action. A clipped label can still have
a complete accessibility name.

## Dense layout checks

Use the same Linux build host for both passes. Build the desktop with
`e2e` and the `beauty-compiler` examples `eyes` and `inspect_theme`
through the remote wrapper. `tools/font-audit target/debug/clarp-slint`
checks the binary against every original face and the license file.

Run `tools/visual-ratchet OUT` on the build host. Select a case with
`--theme teenage-tactile --layout compact --scale 1`. The window is
1360 × 850 logical pixels at 2× device scale. `--installed FILE` adds
one JSON document or array to the private test profile. The check keeps
the real workspace, multiline composer, hovered control, long picker,
item geometry and original pixel crops. A failed case keeps its evidence
and fails the run. Audit an archived case again with the `eyes` example
and the case directory as its argument. Use the original failed frames
in the comparison, even when the error is fixed.

For steady-state cost, build an optimized E2E executable and run
`tools/theme-budget OUT obsidian-frost-dark` on the build host. Idle is
a percentage of one logical CPU. Input, renderer and wall-clock figures
describe software rendering in the foreground fixture. They do not
measure a physical monitor or certify a different graphics driver.

After five seconds without input or a change in caret position, the
next native main window frame holds the insertion point steady. Typing,
a pointer press or an input method event resumes the platform blink cycle. Focus stays in the field. This
avoids continuous repaints even if the compositor needs the whole window
for each blink. The headless software renderer uses its own window.

Run `tools/visual-caret OUT` from the desktop workspace on a Linux build
host with the release binary, the X11 opacity check dependencies and
libXdamage. It opens a private 2400 × 1500 desktop, types into the two
Frost themes at full and reduced window opacity and records the visible
and hidden phases. The resting caret must match the visible pixels, the
window must have focus at the end of the sample and use less than 1%
of a core over eight seconds with no observed XDamage events. Typing
again must advance the blinking caret. In translucent windows, the check
also moves the caret by clicking the same field, waits for it to settle
and replaces a selection. XDamage can coalesce changes, so the check
measures idle window activity separately from frame rate.

On Linux, add `--press` to a dense case to hold Send, measure its arrow
before and during the press, then cancel outside the key. The hit area
stays fixed. A tactile face moves 2 logical pixels with motion enabled,
and none under Reduce Motion. Add `--split` to inspect each transcript
against the shared backdrop after a real Split right command. The test
samples inside each pane so the unused gap cannot satisfy the check.

The activity bar shares the available height between its primary and
footer actions. Targets shrink from 40 to 24 logical pixels before the
list scrolls. New chat stays fixed. A visible selection follows a resize,
and scrolling away from it leaves the other actions within reach. A total
above 99 displays as 99+ with the exact number available on hover and to
screen readers. The component lab checks each preset with all modules
present, including the painted gaps, boundaries, clicks and wheel travel.

For native hover and clipping checks, build the `rail_ink` example too.
Run `tools/visual-rail OUT` on a Linux build host with Xvfb, xauth, xdotool,
FFmpeg, D-Bus and the normal X11 runtime libraries. The script creates an
isolated 2× desktop and profile with compact density, large portraits and
the activity bar visible. It compares a resting frame to actual pointer
hovers, counting changed pixels inside the rail and over the sidebar.
It also locates the solid test portrait and counts Story ink on each side.
A working button with a hidden hint or a missing ring edge fails. The dense
matrix also exercises both installed fixture portraits, checking colour
variation at the centre and each separate edge of each Story ring.

To package a reviewed comparison, set `CLARP_VISUAL_REVISION` to the full
source commit before running the dense matrix. Use `tools/expressive-showcase`
with the original case directories, `inspect_theme` measurements, review
notes, an HTML destination and the new `index.json` files. Supply both
native capture folders with `--rail OLD NEW` and each performance run with
`--budget FILE`. The tool verifies capture hashes before embedding anything.
New presets name the earlier design used for comparison. The preview
width controls the size of the full views, and the detail crops keep
their original PNG pixels.

Include `--hints DIR` for the two-pass keyboard fixture, `--opacity DIR` for
the compositor capture and `--keys CASE` for a Tactile case recorded with
`--press`. Keep the keyboard fixture next to its `binary.sha` receipt and
the key case under its `index.json` so the report can check executable
identity before pairing the frames.

## The window and keyboard

The desktop starts in Obsidian Frost Dark. In Settings → Appearance,
drag **Window opacity** from 40% to 100%. Arrows step one point and Delete
restores 95%. The global `appearance/windowOpacity` preference also applies
to the player and preview manager, across presets and personal color changes.
Unsupported renderers stay opaque. The compiler still checks the opaque
palette and calculates a conservative contrast limit over varying backgrounds.
Choosing deeper transparency can reduce readability.

**Show/hide header** in Appearance or Ctrl+K toggles the chat header.
Ctrl+Shift+H changes the same saved preference, `appearance/chatHeader`.
Alt+S and Ctrl+Alt+S split down.

In Settings → Keyboard, turn off **Show keyboard hints** for more chat
space. The shortcut bar and the Chat, Insert and Explorer labels disappear.
While the Explorer has the keyboard, its cursor's row has a ring and the rule
under its header is drawn in `focus`, with the hints on or off.
An empty, unfocused composer also gives up its row. Press i to start typing.
Ctrl+Shift+K changes the same preference. The defaults are on in Keyboard
mode and off in Standard. An override carries between modes until you press
Delete or choose the current mode’s default.
Commands and error messages still appear while needed.
