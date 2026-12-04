# Proposed backlog

Drafts for GitHub issues. None are opened yet; I'll open them once the repo is
public.

1. **Choose a licence.** Options: MIT OR Apache-2.0 (Rust norm, matches the
   dependencies), Apache-2.0 alone (matches Mana), MPL-2.0 (file-level
   copyleft), GPL/AGPL (strong copyleft, blocks closed hosts).
2. **C ABI crate** (`sylphira-ffi`): open, capabilities, set state, set
   lip-sync, frame pointer/size, free. Header generated, not hand-written.
3. **Use `SpriteAvatar` in Mana's native launcher** for the PNG fallback,
   with before/after RAM and CPU numbers.
4. **Arbiter deadline:** `Arbiter::next_deadline() -> Option<f64>` so hosts
   call `resolve` once at the right time instead of polling.
5. **Crop pictures to content** and report the memory saved in the benchmark.
6. **RSS probe in the benchmark** (Windows and Linux).
7. **Animated sprites** (GIF/APNG/WebP) plus the "next frame due" trait method.
8. **PNGTuber-Plus import:** document its save format, then decide.
9. **Live2D research spike:** bring-your-own Core loading in Rust, `.moc3`
   validation, licence application draft.
10. **CI MSRV job:** confirm 1.88 really builds (configured, not yet run).
11. **cargo-deny:** licence and advisory checks in CI once the licence is set.
12. **Untrusted-file fuzzing** for the PNG loader and later model importers.
