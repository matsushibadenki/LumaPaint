# iPad

The iPad workspace opens one local artwork. Draw with a finger or Pencil, switch
between Brush and Eraser, change brush size and color, and undo or redo during
the session. LumaPaint saves completed edits as a native document in the app
container and restores the artwork on launch. The toolbar supports English,
Japanese, and Simplified Chinese.

## Apple Pencil

Pencil pressure changes stroke width and can also change opacity. As you lay
the Pencil down, its altitude widens the elliptical tip and its azimuth sets
the direction. The brush and eraser both use these responses. Open the Pencil
button in the toolbar to toggle pressure-based opacity, tilt, or Pencil-only
drawing. Pencil-only mode prevents finger and trackpad input from marking the
canvas. The settings persist across launches.

The WebView uses coalesced pointer samples where available, with an inclination
fallback for older WebKit. Pressure and tip shape are retained per stroke for
redraw, Undo/Redo, and autosave. Documents using tilted strokes require a
LumaPaint build that understands the optional tilt data.

The Tauri WebView sends canvas geometry and batches of pointer samples. Rust
owns the document and history. The shared wgpu renderer presents to a
`CAMetalLayer` attached to the WebView, with the canvas bounds supplied by the
safe-area layout. Pixel buffers stay in Rust and Metal.

## Build for Simulator

Use Xcode, an iPad simulator runtime, XcodeGen, and the Rust toolchain managed by
rustup. Tauri generates `src-tauri/gen/apple` locally.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
npm ci
node scripts/init-ipad.mjs
npm run tauri -- ios build --debug --target aarch64-sim --no-sign --ci --archive-only
```

Install the generated app on a booted iPad simulator. Physical device builds
require an Apple development team. See the [Tauri iOS prerequisites](https://v2.tauri.app/start/prerequisites/#ios).

## Verification

On an iPad mini (A20 Pro) simulator running iPadOS 27.3, UI tests compared
canvas pixels after drawing, erasing, Undo/Redo, and relaunching the app.
The landscape check confirmed the toolbar layout and restored artwork.
The Pencil input update was checked on the same simulator model. Pencil-only
mode blocked finger drawing, persisted after relaunch, and allowed finger
drawing again when switched off. A Metal regression test checked both directions
of the tilted tip against CPU tile output. A core regression test also checked
stationary pressure changes and the tilt data through Undo/Redo and reloading.
These checks used the locked wgpu 30.0.2. A local update to wgpu 31.0.1
failed during Metal initialization in the simulator when probing indirect
command buffers. Physical Apple Pencil pressure, angle, and palm rejection
await device testing.

Files integration, multiple documents, layers, and dedicated Pencil gestures
are subsequent work. The desktop editor is available on its existing platforms.
