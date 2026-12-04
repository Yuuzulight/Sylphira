# 0002: The host owns the screen; avatars hand back frames

**Status:** accepted, 2026-12-04

## Context

Every host already has a way to put pixels on screen: Mana's launcher uses a
per-pixel-alpha layered window, the desktop app a webview, a streaming tool a
video source. An engine that opens its own window would fight all of them.

## Decision

Picture avatars return a borrowed `Frame`: premultiplied BGRA, 8 bits per
channel, `stride = width * 4`. The engine never creates a window, swapchain or
GPU device for them. Future GPU formats will render into a host-provided target
or hand back a texture; that API waits for the first GPU format.

## Consequences

- Windows layered windows take the frame without conversion.
- A host that wants RGBA or straight alpha converts once on its side.
- Sharing one frame between two views (Mana mirrors the avatar into the chat
  window) is free: both borrow the same pixels.
