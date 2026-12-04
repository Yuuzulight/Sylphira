# Proposed backlog

Drafts for GitHub issues. None are opened yet; I'll open them once the repo is
public.

1. **C ABI crate** (`sylphira-ffi`): open, capabilities, set state, set
   lip-sync, frame pointer/size, free. Header generated, not hand-written.
2. **Use `SpriteAvatar` in Mana's native launcher** for the PNG fallback,
   with before/after RAM and CPU numbers.
3. **Arbiter deadline:** `Arbiter::next_deadline() -> Option<f64>` so hosts
   call `resolve` once at the right time instead of polling.
4. **Crop pictures to content** and report the memory saved in the benchmark.
5. **RSS probe in the benchmark** (Windows and Linux).
6. **Animated sprites** (GIF/APNG/WebP) plus the "next frame due" trait method.
7. **PNGTuber-Plus import:** document its save format, then decide.
8. **Live2D research spike:** bring-your-own Core loading in Rust, `.moc3`
   validation, licence application draft.
9. **CI MSRV job:** confirm 1.88 really builds (configured, not yet run).
10. **cargo-deny:** check every dependency's licence against MIT OR
    Apache-2.0, plus security advisories.
11. **Untrusted-file fuzzing** for the PNG loader and later model importers.
