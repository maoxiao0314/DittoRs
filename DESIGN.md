# Design

## Source of truth

Active · 2026-12-23 · Windows 11 desktop. Use the [keyboard guide](README.md#find-and-paste), [architecture](docs/ARCHITECTURE.md), [app icon](assets/dittors.svg), [Windows checks](docs/WINDOWS_PITFALLS.md) and [captured screens](assets/screenshots/) when changing the popup.

## Brand

A quiet, precise tool that belongs beside a Windows editor. Use the blue of the clipboard mark sparingly. Avoid decorative gradients, heavy outlines and repetitive boxed labels. Protect the user's clipboard when demonstrating the app.

## Product goals

Find the right clip at a glance, inspect it when needed and paste without losing focus. Keep opening, Escape and keyboard selection immediate. Preserve the existing keyboard map and the single-window workflow.

## Personas and jobs

Frequent keyboard users recall text by fragment and source. Developers check code and colors. People moving from Ditto use groups and aliases. All three need to know which clip will paste.

## Information architecture

Search and global tools share the first row. Scope and contextual actions sit above results. A preview opens alongside history. The footer shows state and available keys. Settings, queue, group commands and the locked vault use the same window.

## Design principles

Give content the strongest contrast. Put related metadata together. Keep selection distinct from hover. Reserve motion for changes in state and keep the target under the pointer stationary.

## Visual language

Use neutral porcelain and charcoal surfaces, a blue accent, one-pixel separators and soft 6–12 px corners. Use Segoe UI Variable with Microsoft YaHei UI fallback, and monospace for code and keys. Work in 4 px increments. Use small line icons on tinted grounds to identify content. Use the Windows compositor for the outer frame and reserve local shadows for raised controls and overlays.

## Components

[Theme tokens](crates/clip-app/src/design.rs) own type, surfaces and contrast. The [popup](crates/clip-app/src/quick_paste.rs) owns selection. Use a clear search affordance, quiet toolbar icons, concise section headings, a restrained selection stripe and compact shortcut caps. Settings use segmented choices and labeled switches.

## Accessibility

Aim for 4.5 to 1 text contrast and 3 to 1 for focus cues. Keep keyboard navigation, visible focus, named controls and touch-friendly hit areas. Respect reduced motion. Never gate input on an animation.

## Responsive behavior

Check 100%, 125% and 150% scale. Keep the primary text readable by dropping redundant hints first. Truncate long user content with access to full details. Allow wrapping and scrolling in settings and previews. Keep the popup inside the monitor work area.

## Interaction states

Keep controls stable during search and preview loading. Never show the previous clip as the current selection. Empty views explain the next action. Transient notices do not take focus. Show errors in context and clear sensitive content immediately on lock.

## Content voice

Use short action verbs, sentence case and paired English and Simplified Chinese messages. Preserve the original clipboard payload, file paths, query syntax and executable names.

## Implementation constraints

Use GPUI Kit with a virtualized list and native Windows integration. Background workers own storage, image processing and OCR. Finish animations in a bounded interval and leave idle windows asleep. Verify the [synthetic profile](docs/TESTING.md#bilingual-screenshots) in both themes and languages.

## Open questions

No blocking decisions. Revisit density with feedback from people using compact displays.
