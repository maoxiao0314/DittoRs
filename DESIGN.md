# Design

## Source of truth

Windows 10 22H2 and 11 (x64 and ARM64) · Linux x86_64 (X11 and Wayland) · macOS 13+ (Apple Silicon and Intel). Use the [keyboard guide](README.md#find-and-paste), [architecture](docs/ARCHITECTURE.md), [app icon](assets/dittors.svg), [Windows checks](docs/WINDOWS_PITFALLS.md) and [captured screens](assets/screenshots/) when changing the popup.

## Brand

A quiet, precise tool that belongs beside the active editor. Use the blue of the clipboard mark sparingly. Avoid decorative gradients, heavy outlines and repetitive boxed labels. Protect the user's clipboard when demonstrating the app.

## Product goals

Find the right clip at a glance, inspect it when needed and paste without losing focus. Keep opening, Escape and keyboard selection immediate. Preserve the existing keyboard map and the single-window workflow.

## Personas and jobs

Frequent keyboard users recall text by fragment and source. Developers check code and colors. People moving from Ditto use groups and aliases. All three need to know which clip will paste.

## Information architecture

The 56 px search row holds the input and global tools. The 40 px scope row shows All, Text, Image, Files, Links and Code at the top level. A group uses this row for breadcrumbs and keeps the type controls on the filter strip. Reserve 36 px for the strip only when needed. A single common type lights its button. Uncommon and multiple types stay individually removable. Preserve quoted text and other terms when switching type.

Keep the list and inspector side by side. The inspector takes at most 360 px or 44% of the popup. Leave 16 px below its scrolling content. Show only actions that apply to the selected content. Settings, editing and the vault replace history within the same window. The 32 px footer drops the least important hints first.

Below 520 px of base width or 360 px of height, use a 48 px search row, 32 px scope row, 28 px optional filter strip and 28 px footer. The minimum 336 × 256 popup fits four 36 px single-line results without an active filter strip. Keep the time visible until hover. Move secondary tools into the actions menu and surface a nonempty queue in the header. Leave 8 px below the inspector and put the image above its actions. Toggling the inspector preserves the base size.

In single-column mode, anchor the floating preview to the row center with a 6 px gap. Choose a side before measuring content so the card stays on that side while browsing. Keep it in the work area, clear of history. Measure short text in the display font, preserve code indentation and let longer content scroll. Keep images free of permanent labels, with dimensions on hover. For a very wide image that would shrink below a line of text, show readable OCR once and keep the original in the side pane. Use a picture icon when a square crop would hide almost the entire image. Pair each swatch with its HEX, RGB and HSL values. An initial pause of 180 ms filters passing movements. Once the card is open, allow 42 ms to change rows and 350 ms to cross into the preview without changing the paste selection.

## Design principles

Give content the strongest contrast. Put related metadata together. Keep selection distinct from hover. Reserve motion for changes in state and keep the target under the pointer stationary.

## Visual language

Use neutral porcelain and charcoal surfaces, a blue accent, one-pixel separators and soft 6–12 px corners. Choose local UI fonts with CJK fallback. Use tabular numbers and monospace for code and keys. Work in 4 px increments. Use small line icons on tinted grounds to identify content. Let the desktop compositor own the frame and reserve local shadows for raised controls and overlays.

| Token | Light | Dark |
| --- | --- | --- |
| History and search | `#FDFDFE` | `#212225` |
| Recessed inspector and footer | `#F4F6F9` | `#1A1B1E` |
| Raised content and menus | `#FFFFFF` | `#2B2D31` |
| Divider | 9% foreground | 9% foreground |
| Focus and selection accent | `#205BB0` | `#9AC5FF` |

## Components

[Theme tokens](crates/clip-app/src/design.rs) own type, surfaces and contrast. The [popup](crates/clip-app/src/quick_paste.rs) owns selection. Use a clear search affordance, quiet toolbar icons, concise section headings, a restrained selection stripe and compact shortcut caps. Settings use segmented choices and labeled switches. Keep General, Shortcuts, Paste, Privacy, Data and About in that order. Place rule testing in Privacy, import and backups in Data, and diagnostics and updates in About.

History rows are 52 px or 40 px tall. Reserve a 32 px or 28 px square for the icon, thumbnail or swatch before any image is ready. Indicate transparency on a subtle checkerboard. Use a quiet blue background behind matched text. Keep the selection stripe visible when the pointer moves. Replace the number hint with row actions on hover. A delete confirmation always names one target. Color values can be copied as HEX, RGB or HSL with alpha preserved.

The [local input controls](crates/clip-app/src/ui/input.rs) share caret, selection and IME behavior. Escape first cancels composition. Keep the platform IME selection synchronized with the visible caret. Pointer movement over a scrollbar must not select the row underneath. Clearing search on hide also clears its undo history. Preserve horizontal alignment across all visible editor lines. See the [English shortcuts](assets/screenshots/shortcuts-en-dark.png) and [Chinese privacy settings](assets/screenshots/privacy-dark.png) for a wide popup at 150%.

## Accessibility

Aim for 4.5 to 1 text contrast and 3 to 1 for focus cues. Keep keyboard navigation, visible focus, named controls and touch-friendly hit areas. The selection stripe, row controls, thumbnail, inspector and settings content ease out over 105 ms. An isolated wheel notch glides for 110 ms. A second notch within 72 ms or a larger wheel delta applies the accumulated distance immediately. Reversing discards the old target. Leave pixel scrolling to GPUI. During a burst, keep existing thumbnails visible and resume decoding for the current viewport after 72 ms of quiet. Honor the Windows animation setting on each open. Reduced motion draws the final state directly. Never gate input on an animation.

## Window edges

On Windows 11, paint the base surface to the edge and let DWM clip the 8 px corners and draw the outside line. An extra GPUI stroke or inset would leave a second contour. Keep Windows 10 square. Use native resizing on macOS and the Linux window manager or compositor. Keep the edge clear of scrollbars, buttons and field hit areas. Check all four edges and four corners on every full-window page.

Use the [150% corner crops](assets/screenshots/corners-150.png) to compare the earlier frame (top) with the v0.11.0 frame (bottom). Check all four corners in both themes against light and dark backdrops. Magnify without interpolation to spot a second contour, a colored fringe or a square patch outside the rounded edge.

## Responsive behavior

Check 100%, 125% and 150% scale. Keep the primary text readable by dropping redundant hints first. Truncate long user content with access to full details. Allow wrapping and scrolling in settings and previews. Keep the popup inside the monitor work area.

## Interaction states

Keep controls stable during search and preview loading. Never show the previous clip as the current selection. Empty views explain the next action. Transient notices do not take focus. Show errors in context and clear sensitive content immediately on lock.

## Content voice

Use short action verbs, sentence case and paired English and Simplified Chinese messages. Preserve the original clipboard payload, file paths, query syntax and executable names.

## Implementation constraints

DittoRs owns the [input controls](crates/clip-app/src/ui/input.rs), icons and theme tokens. Use GPUI through GPUI Kit for rendering, the virtualized list and event dispatch. Background workers own storage, image processing and OCR. Finish animations in a bounded interval and leave idle windows asleep. Verify the [synthetic profile](docs/TESTING.md#bilingual-screenshots) in both themes and languages.

## Render and resource ownership

- [Six GPUI entities](crates/clip-app/src/quick_paste/regions.rs) read one popup model through weak handles. Cache search, scope, history, inspector and footer independently. The secondary entity renders the current settings, editor or vault without caching private forms. A hover invalidates the list, a preview reply invalidates the inspector and a wheel glide leaves footer shaping alone.
- The default process keeps the popup ready. In [background mode](crates/clip-app/src/daemon_mode/service.rs) the owner can restart the renderer. Keep the worker alive for a pending paste, pinned image or unfinished edit. Recheck the foreground target before automatic paste. Keep focus and selection predictable after an idle restart.
- [Search](crates/clip-app/src/quick_paste/search.rs) invalidates old reads immediately. Wait 30 ms on a first edit and 45 ms for edits less than 100 ms apart. Clearing, explicit filters and keyboard navigation flush the wait. Keep the last page drawn until the next first page arrives. Bind background-refresh actions to visible IDs. A new query resolves pending navigation against its own results.
- Keep at most five 96-row pages, including the first and selected pages. Index selection order by ID. Build UTF-8 match spans alongside page reads on the worker. The list paints only visible summaries and never loads a blob.
- [Thumbnails](crates/clip-app/src/media/thumbnails.rs) share a 24 MiB decoded-pixel LRU, capped at 512 entries. Key by image ID and edge (64 px for rows, 720 px for previews). Recheck content hashes on preview reads. Allow three row requests at a time and prioritize interactive work between decodes.
- Admit only reduced, image-only results. Exclude vault items, known sensitive data, original pixels and mixed payloads. Keep unscaled small row images only while visible. Invalidate on deletion or OCR changes. Hiding the popup or locking the vault immediately clears entries and outstanding tickets. Release GPUI textures with `drop_image` on eviction, clearing and closing a pin. A privacy rule change revokes both row and preview work before the same item may be requested again. Late completions must release their textures. The budget excludes live originals, decoder scratch space and driver allocations.
