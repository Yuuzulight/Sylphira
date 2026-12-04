# 0004: Redraw on change, no engine timer

**Status:** accepted, 2026-12-04

## Context

Mana's launcher redraws on a timer (every 15–46 ms) whenever the avatar is
visible, even when nothing on it moves.

## Decision

`set_state` and `set_lip_sync` return `true` only when the visible picture
changed. The engine has no timer and no thread. Animated formats will add a
"when do you next need a frame?" query instead of a fixed tick, so the host can
sleep until then.

## Consequences

- A still avatar costs no CPU at all.
- The `Arbiter`'s hold times still need a call to `resolve` after they expire.
  The host either polls slowly or schedules one call at the deadline; exposing
  that deadline is a small follow-up.
