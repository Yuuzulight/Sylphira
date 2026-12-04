# Security

Avatar files come from strangers on the internet, so Sylphira treats every one
as hostile.

What's in place today:

- Pictures larger than 4096 px on either side are rejected before decoding.
- PNG decoding uses the `png` crate's memory limits.
- Avatar folders are read only by fixed file names (`idle.png`, `sad.png`, ...).
  Nothing inside a file can make the engine open another path.
- Bad input returns an error, never a panic. The PNG decoder is fuzzed
  (`fuzz/`, see [CONTRIBUTING.md](CONTRIBUTING.md)) and CI runs it on every
  change.

Model archives (Live2D zips, VRM) will need the same checks Mana already does:
size caps, path traversal rejection, and refusing native binaries inside
archives, and each importer gets its own fuzz target when it lands.

## Reporting a problem

The project isn't public yet. A private reporting channel will be set up
before it is, and this section will say where.
