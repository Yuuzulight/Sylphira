# 0005: Proprietary runtimes and unlicensed art stay out of the repo

**Status:** accepted, 2026-12-04

## Context

Live2D's Cubism Core is proprietary, can't be redistributed without a
Publication License, and avatar systems that load user models need Live2D's
prior approval. The Spine runtimes need every end user to hold an editor
licence. Most avatar art online has its own terms.

## Decision

- Never commit Cubism Core, Spine runtimes or any other proprietary binary.
  Formats that need one load a copy the user supplies.
- Never commit avatar art without a clear licence. Tests and benchmarks
  generate their own pictures.
- Spine isn't planned while its licence works this way.
- Before any public release that loads `.moc3` files, apply to Live2D for the
  Expandable Application licence.

## Consequences

- `.gitignore` blocks the usual Cubism Core file names as a safety net.
- Live2D support will always need one setup step from the user.
