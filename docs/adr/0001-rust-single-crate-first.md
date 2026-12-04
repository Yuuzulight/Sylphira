# 0001: Rust, one crate until a format needs its own

**Status:** accepted, 2026-12-04

## Context

The engine has to run inside very different hosts (a Tauri app, a C# launcher,
maybe a stream tool), with no runtime of its own and predictable memory. Mana's
desktop backend is already Rust.

## Decision

Write it in Rust, as a Cargo workspace with **one** crate, `sylphira`. A new
crate appears only when a format brings something the others shouldn't pay
for: a GPU stack (wgpu), foreign code (a Cubism Core loader), or a C ABI for
non-Rust hosts.

## Consequences

- Picture-only hosts link one small crate with one dependency (`png`).
- No empty placeholder crates. The workspace exists so splitting later is a
  one-line change, not a migration.
- Every crate is `publish = false` until I decide to put it on crates.io.
