# Upgrade grafton-ndi

## From 3.0 to 3.1

No source changes are required. Rust 1.88 remains supported. If your
manifest specifies `grafton-ndi = "3.0"`, run `cargo update -p grafton-ndi`
to refresh the application lockfile. If your code uses the new JPEG
methods, declare `version = "3.1"` with the `image-encoding` feature so
Cargo always selects a version that provides them.

JPEG output keeps the same defaults. To preserve color on thin lines at
quality 1–89, use `ImageOptions::jpeg_average_chroma(true)`. See the
[image encoding guide](../image-encoding.md#formats) for the encoding cost.

## From 2.x and earlier

[Migrate from 2.x to 3.0](2.0-to-3.0.md) covers API edits, behavior
changes and deployment from the 2.1.0 release.

Older guides are preserved at an immutable historical revision. They describe
their named versions; they are not instructions for the current API. For an
earlier application, follow the relevant historical upgrades before the 3.0
guide.

| Upgrade | Historical instructions |
| --- | --- |
| 1.x → 2.0 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/1.x-to-2.0.md) |
| 0.8 → 0.9 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.8-to-0.9.md) |
| 0.7 → 0.8 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.7-to-0.8.md) |
| 0.6 → 0.7 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.6-to-0.7.md) |
| 0.5 → 0.6 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.5-to-0.6.md) |
| 0.4 → 0.5 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.4-to-0.5.md) |
| 0.3 → 0.4 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.3-to-0.4.md) |
| 0.2 → 0.3 | [Archived guide](https://github.com/GrantSparks/grafton-ndi/blob/953a4f1b8b18f6f80bc54e702711af72340a2f7d/docs/migration/0.2-to-0.3.md) |
