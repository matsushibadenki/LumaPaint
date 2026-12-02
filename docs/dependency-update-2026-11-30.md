# Dependency update — 2026-11-30

| Dependency | Before | After |
| --- | --- | --- |
| Tauri (Rust) | 2.12.7 | 2.13.0 |
| tauri-build | 2.7.6 | 2.8.0 |
| @tauri-apps/api | 2.12.5 | 2.13.0 |
| @tauri-apps/cli | 2.12.6 | 2.13.0 |
| @types/react | 19.3.0 | 19.3.3 |
| Vite | 8.3.6 | 8.4.0 |
| Rolldown / native bindings | 1.2.16 | 1.3.4 |
| i_overlay | 9.2.0 | 9.2.1 |
| crc32fast | 1.5.5 | 1.5.6 |
| sha2 | 0.11.1 | 0.11.2 |
| ZIP | 9.8.1 | 9.9.0 |

The initial working tree was clean at HEAD a6ca46e. Reviewed the supplied AGENTS instructions, previous reports, roadmap, manifests, vendor patch notes, CI and release workflows. No project AGENTS.md was found. Application and vendor source code was preserved; Rust still owns Document/State/Renderer, wgpu retains bulk pixels, and Tauri windows exchange commands/state. English, Japanese and Simplified Chinese remain supported. No application API migration was required.

[Official registry audit](dependency-validation-2026-11-30/registry.json) covers 83 dependency names including the newly audited anyhow and unicode-linebreak. [Release evidence](dependency-validation-2026-11-30/releases.json), [Cargo delta](dependency-validation-2026-11-30/cargo-delta.json), [Cargo metadata](dependency-validation-2026-11-30/cargo-metadata.json), [npm delta](dependency-validation-2026-11-30/npm-delta.json), [direct sources](dependency-validation-2026-11-30/direct-sources.json) and [available change notes](dependency-validation-2026-11-30/direct-notes.json) are retained.

Cargo added 85 package/version/source pairs and removed 108. Official version metadata reports no yanked versions; the final Cargo/npm locks contain no prerelease suffixes. npm and pnpm match on all 83 package/version pairs. The license inventory covers 639 Cargo and 83 npm packages with no missing metadata. ZIP's bundled LICENSE remains byte-identical to upstream 9.9.0. Vendor notices and custom patches remain intact.

- [Tauri 2.13](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0) stays within the required 2.x series. It adds Android lifecycle options and Linux asset-media support. [tauri-build 2.8](https://github.com/tauri-apps/tauri/releases/tag/tauri-build-v2.8.0) links Windows resources into test targets and raises MSRV to Rust 1.92; local Rust 1.99.1 satisfies it, and CI tracks stable. [CLI 2.13](https://github.com/tauri-apps/tauri/releases/tag/tauri-cli-v2.13.0) adds Linux packaging options. No new media/Android configuration was enabled. [JS API changes](https://github.com/tauri-apps/tauri/blob/dev/packages/api/CHANGELOG.md) were reviewed; existing calls compile unchanged.
- [Vite 8.4](https://github.com/vitejs/vite/releases/tag/v8.4.0) adds hook-error context and server/plugin options. Its supported Rolldown range now includes 1.3.4. That WASI binding removed the emnapi beta dependencies seen in 1.2.19/1.3.3, so the previous Vite hold is resolved without overriding upstream constraints. The exact 8.3.6 pin was replaced by ^8.4.0; lockfiles retain the verified 8.4.0 graph.
- [ZIP 9.9](https://github.com/zip-rs/zip2/releases/tag/v9.9.0) adds optional jiff 1.x conversions; existing deflate-only features are unchanged. [sha2 0.11.2](https://github.com/RustCrypto/hashes/blob/master/sha2/CHANGELOG.md) fixes backend selection and improves x86 SHA-512. [i_overlay 9.2.1](https://crates.io/crates/i_overlay/9.2.1) and [CRC 1.5.6](https://crates.io/crates/crc32fast/1.5.6) stay in their existing major series; standalone upstream changelog/release URLs returned 404, so no release-note claim is inferred for those two.
- 🔴 [Later] source-map-js 1.3.0 was published at 2026-11-29T22:53:22Z, less than 24 hours before this run. npm selected it but pnpm retained 1.2.4. Testing an identical lock entry in an isolated directory exposed ERR_PNPM_MINIMUM_RELEASE_AGE_VIOLATION. Restored only that npm entry to 1.2.4 and regenerated pnpm; did not relax the policy. Final frozen pnpm install passes. Revisit after the configured release-age window, with normal policy checks.
- 🔴 [Later] Skia 0.158.0 is still upstream-marked prerelease, so retain 0.153.3. usvg/resvg 0.50 remains the same deferred candidate requiring the custom CSS/text/bounds migration documented November 16; retain patched 0.49 and svg2pdf 0.13. moxcms 0.9.2 remains unchanged from the candidate that exceeded the P3 reference tolerance; retain 0.8.1 and reconsider after an upstream change passes that regression. FreeType 2.15.0 and libpng 1.6.59 remain the current official releases. Native Skia/private zlib pins remain upstream-managed. Indirect constraints such as PostCSS→nanoid 3.x are not forced across major versions.

- 🟢 [Done] npm ci, frontend build, architecture boundaries, measurements/color modes, document layout and three-language dictionary checks passed. Final npm/pnpm versions match on 83 pairs, with no prereleases. Frozen pnpm install in a separate directory passed supply-chain policies. The initial failed release-age verification is retained alongside the successful final log.
- 🟢 [Done] Rust fmt and workspace/all-target Clippy passed. Workspace tests: 1,380 passed, zero failed, 100 ignored; all workspace doctests passed in the same run. `cargo update --dry-run` resolves zero further compatible updates; six constrained newer versions were not forced.


- 🟢 [Done] Blocks runtime: 1 passed. Shared Metal: 5 passed. Explicit GPU suite on Apple M4/Metal: 43 passed, 2 failed. Both failures match the previously reproduced baseline: pen-lift crossing profile and DryBrush rotation (739,240: 255 vs 203). The one-stroke and six-pass PNG hashes exactly match November 23; the six-pass image was visually inspected. Existing tolerances were not changed; these two failures remain unresolved, not passing tests. The ordinary suite also passed the portable polygon filled-area contract and portable/Skia curve-membership comparison.
- [Rust log](dependency-validation-2026-11-30/rust.log), [frontend log](dependency-validation-2026-11-30/front-final.log), [GPU log](dependency-validation-2026-11-30/gpu.log), [Metal log](dependency-validation-2026-11-30/metal.log), [final pnpm policy/install log](dependency-validation-2026-11-30/pnpm-verify-final.log).

- 🟢 [Done] macOS debug app build passed with `npm run tauri build -- --debug --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}'`, producing a 233.93 MiB bundle. The updater-artifact override was command-local; release configuration and public keys were unchanged. [Build log](dependency-validation-2026-11-30/tauri.log).
- 🟢 [Done] Launched the exact newly built bundle path. At 1200×800, Japanese menus, toolbars, layer panel and the A4 canvas displayed correctly; status reported Metal / Apple M4. Created `Dependency QA 2026-11-30`, drew one diagonal brush stroke, and visually confirmed Undo removes it and Redo restores it (counts 1→0→1). Closed only the generated test document with its discard dialog; the final state reported no open documents. Existing recovery copies were neither restored nor deleted, and no artwork file was edited. This was a smoke test, not comprehensive GUI validation.
- ⭕️ [Pending] Signed updater packaging, release-mode bundle, Windows/Linux and full GUI coverage (English/Simplified Chinese visual checks, docking/floating, SVG/font interactions, multiple screens) remain unverified. Existing multilingual UI code was unchanged and dictionary checks passed. The user-deferred real-app latency comparison remains deferred; no such timing is claimed.
