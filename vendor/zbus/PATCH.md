# Temporary zbus 5 security backport

GPUI's Linux portal and accessibility stack still require zbus 5. This
directory contains the library from the [zbus 5.19.0 crate](https://crates.io/crates/zbus/5.19.0)
(SHA-256 `5db4be7c075cb421e4b7ee645541604239bd243ba7c357511f4ff3a74b555907`).
The upstream MIT license and version are unchanged. The normalized manifest
omits the example, test and benchmark targets and development dependencies.

The [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724.html)
backport adapts [upstream PR 2251](https://github.com/z-galaxy/zbus/pull/2251)
to the 5.x field decoder. In `src/message/`, `field_code.rs` and `fields.rs`
consume unknown fields while rejecting code zero. In `header.rs` the 5.x
decoder retains only known flag bits. Run
`cargo test --locked -p clip-linux --test dbus_header` on Linux.

Cargo-deny does not match path sources against registry advisories. The weekly
script tests flag new zbus advisories from its local RustSec database for review.
Remove the patch, vendored library and temporary tests when GPUI's dependency
tree uses zbus 6.9+ or an [upstream 5.x fix](https://github.com/z-galaxy/zbus/issues/2264)
is available. Recheck `cargo tree -i zbus@5` and `cargo deny --locked check`.
