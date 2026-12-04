# 0003: Picture avatars never touch the GPU

**Status:** accepted, 2026-12-04

## Context

A static or PNGTuber-style avatar needs no drawing at all after load: every
change is "show a different picture". Opening a GPU device for that costs
driver memory and wakes the GPU for nothing, which matters most when the user
is gaming next to their companion.

## Decision

`StaticAvatar` and `SpriteAvatar` decode their PNGs once into finished frames
and switch between them by index. No GPU device, no per-frame drawing, no
copies.

## Consequences

- Measured: 1.8–3.1 ns per input, zero work while still (see performance.md).
- Memory is the cost instead: 4 bytes per pixel per picture, kept decoded.
  Cropping and shared bases are the planned fixes.
- Formats with meshes (Live2D, Inochi2D, VRM) get their own decision when they
  arrive. Live2D may well stay on the CPU, as Mana's launcher shows it can.
