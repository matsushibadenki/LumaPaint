# Native rendering and font integration notices

This directory is included in the application bundle. Skia is Copyright (c) 2011
Google Inc. and distributed under the BSD license in Skia-BSD.txt. Rust bindings
are distributed under the MIT license in rust-skia-MIT.txt.

The remaining files reproduce notices for Skia's image codecs, font and text
dependencies. They are copied from the source revision referenced by
skia-bindings 0.153.3. Some optional components may be removed by the linker.
For libjpeg-turbo, this software is based in part on the work of the Independent
JPEG Group. FreeType is used under the FreeType License (FTL), not the alternative
GPL license. Wuffs is used under its Apache-2.0 option.

These notices cover the added Skia integration, not a complete inventory of all
existing LumaPaint dependencies. Review the dependency/license inventory when
preparing a public release or changing Skia features/version.

Sources:
- https://github.com/google/skia/
- https://github.com/rust-skia/rust-skia/tree/0.153.3
- https://github.com/rust-skia/skia-binaries/releases/tag/0.153.3

## Dependency inventory (2026-12-21)

`cargo-license-inventory.json` inventories 624 locked Cargo packages across
platforms/features, including packages that may not be linked into this build.
No package lacks both a license expression and a license file in Cargo metadata.
`npm-license-inventory.json` records all 84 locked npm packages and their license
expressions from package-lock.json; none lacks license metadata.
Regenerate with:

```sh
python3 scripts/dependency-license-inventory.py --output third-party-notices/cargo-license-inventory.json
```

The PDF writer/parser and independent polygon engine license files are included
alongside the Skia notices. Metadata collection is reproducible; it is not a
legal determination or proof that every notice needed by a release is complete.
Intel, Windows and Linux binary dependencies still need validation on their
actual target systems.

Additional fixed source notices:
- iOverlay 9.1.0: https://github.com/iShape-Rust/iOverlay/tree/117637e3a65804973da2bfd7c59f42773f4dcc0d
- iKeySort 0.12.0: https://github.com/iShape-Rust/iKeySort/tree/688424e09b7758d04e62e350160d164c7384f54b
- simplecss 0.2.2: locked crates.io source, local changes documented in vendor/simplecss/LUMAPAINT-PATCHES.md

- ttf-parser 0.25.1: the embedded PDF glyph-outline reader uses this parser directly; MIT and Apache-2.0 source notices are bundled.

## PDF PostScript font reader

freetype-rs 0.38.0 and freetype-sys 0.23.0 are statically bundled for the PDF
font reader, independently of Skia. Their MIT notices are included here. The
bundled native FreeType uses the FTL option; its own FTL and libpng notice are
included as pdf-freetype-FTL.TXT and pdf-freetype-libpng-LICENSE.
Portions of this software are copyright © 2026 The FreeType Project
(www.freetype.org). All rights reserved.

The local freetype-sys build fixes are documented in
vendor/freetype-sys/LUMAPAINT-PATCHES.md; original native source licenses remain
in that directory. Windows zlib headers and linkage come from libz-sys metadata.

The PDF reader bundles FreeType 2.15.0 and libpng 1.6.59 as of 2026-10-19.
Upstream sources and archive SHA-256 values are recorded in
`vendor/freetype-sys/LUMAPAINT-PATCHES.md`. These versions do not replace
Skia’s independently managed codec/font dependencies.

## Timeline motion assets (2026-10-12)

Bundled Roboto Flex and Noto Sans JP variable fonts use SIL OFL 1.1.
Unmodified binaries are loaded only into the Rust process. Their copyright
and license notices are in RobotoFlex-OFL.txt and NotoSansJP-OFL.txt;
variable-fonts-attribution.md records the pinned upstream source.

Kanji stroke paths derive from KanjiVG (Ulrich Apel and contributors),
CC BY-SA 3.0. KanjiVG-attribution.md describes the source revision and
normalization; KanjiVG-CC-BY-SA-3.0.txt includes the license. Stroke-path
data and adaptations retain that license; the application source is separate.
Generated stroke SVG includes attribution metadata.

## SVG/PDF stable refresh (2026-10-26)

usvg/resvg are updated to 0.49.0 and lopdf to 0.46.0. The usvg vendor tree
retains upstream MIT/Apache-2.0 notices and the documented LumaPaint patches.
svg2pdf remains 0.13.0 with its existing notices and a compatibility adapter
for the shared 0.49 SVG tree. No new license metadata is missing from the
625-package Cargo inventory. See docs/dependency-update-2026-10-26.md.

The moxcms 0.8.1 (BSD/Apache alternatives) and zip 9.5.0 (MIT) source notices are included as `moxcms-LICENSE`, `moxcms-LICENSE-APACHE`, and `zip-LICENSE`.

### Local resvg viewport fix (2026-11-04)

resvg 0.49.0 is now vendored under `vendor/resvg` (Apache-2.0 OR MIT, unchanged version). The offscreen-layer coordinate correction is documented in `vendor/resvg/LUMAPAINT-PATCHES.md`; the existing filter allocation limits are retained.

### Stable dependency audit (2026-11-09)

The rfd, svgtypes and flate2 upstream notice originals are included. The lopdf and ZIP notices were rechecked against 0.47.0 and 9.5.0. Vendored source patches and Skia native notices are unchanged. See `docs/dependency-update-2026-11-09.md`.

OSAKit shim license originals and the upstream objc2 licensing statement (`objc2-LICENSE.md`, commit `7b1abfd750a2cacaea71d6a56ecfb83cb7de560b`) cover the newly resolved OSAKit wrappers.

### Stable dependency audit (2026-11-30)

The ZIP notice was rechecked against 9.9.0 and is byte-identical. Cargo and npm
license inventories reflect the final stable graph (639 and 83 packages).
Existing vendor/native source notices and patches are retained. See
`docs/dependency-update-2026-11-30.md`.

### Stable GPU/PDF refresh (2026-12-07)

Updated the Cargo inventory for wgpu 31.0.1 and lopdf 0.48.0, and included the
upstream wgpu MIT/Apache notice originals. The lopdf source LICENSE remains
byte-identical to the included notice. Vendor and Skia native patches/notices
are unchanged. See `docs/dependency-update-2026-12-07.md`.

### Stable dependency audit (2026-12-14)

Cargo and npm inventories cover 623 and 83 resolved packages. Added the upstream
unicode-segmentation MIT/Apache/copyright originals and refreshed the moxcms
notices against 0.8.2. Vendored Anime.js 5.0.1 is distributed separately from the
83 npm lock entries; its MIT notice is byte-identical to the previous version.
Vendor/native patches and other notices are retained. See
`docs/dependency-update-2026-12-14.md`.

### Stable dependency audit (2026-12-21)

Cargo and npm inventories cover 624 and 84 resolved packages. The official
ZIP 9.10.0 source license and the Anime.js 5.1.0 UMD distribution's MIT license
match the existing notices byte for byte. Anime.js is vendored separately from
the npm lock. The native FreeType, libpng and Skia notices are unchanged.
See `docs/dependency-update-2026-12-21.md`.
