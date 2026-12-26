# iPad

The iPad workspace opens one local artwork. Draw with a finger or Pencil, switch
between Brush and Eraser, change brush size and color, and undo or redo during
the session. LumaPaint saves completed edits as a native document in the app
container and restores the artwork on launch. The toolbar supports English,
Japanese, and Simplified Chinese.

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
These checks used the locked wgpu 30.0.2. A local update to wgpu 31.0.1
failed during Metal initialization in the simulator when probing indirect
command buffers. Apple Pencil pressure and palm rejection await device testing.

Files integration, multiple documents, layers, and dedicated Pencil gestures
are subsequent work. The desktop editor is available on its existing platforms.
