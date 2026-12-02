//! Measure SVG worker preparation in a fresh process with a native document.
//! full/compact measure CPU-only preparation. deferred/streamed also upload
//! dense layers using the same queue and wait for GPU completion.
use lumapaint_core::document::Document;
use lumapaint_formats::native::NativeDocumentCodec;
use lumapaint_renderer::frame_cache::{FrameRasterCache, PreparedDisplayLayer, SvgWorkerUploader};
use std::{env, fs, time::Instant};

fn main() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let path = args.next().ok_or("Expected a .lumapaint document")?;
    let mode = args.next().ok_or("Expected a transfer mode")?;
    let mode = mode.to_str().ok_or("Invalid transfer mode")?;
    let gpu = match mode {
        "full" | "compact" => None,
        "deferred" | "streamed" => {
            let adapter =
                pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))
                    .map_err(|e| e.to_string())?;
            let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
                .map_err(|e| e.to_string())?;
            Some((SvgWorkerUploader::new(&device, &queue), device))
        }
        _ => return Err("Expected full, compact, deferred or streamed".into()),
    };
    let doc = Document::decode(&fs::read(path).map_err(|e| e.to_string())?)?;
    let (w, h) = doc.dimensions();
    let mut cache = FrameRasterCache::default();
    let mut pending = Vec::new();
    let start = Instant::now();
    for layer in doc.artwork_svg_layers().filter(|layer| layer.visible) {
        let mut prepared = if doc.has_layer_effects(&layer.id) {
            PreparedDisplayLayer::Full(cache.prepare_layer(layer, w, h)?)
        } else {
            cache.prepare_display_layer(layer, w, h)?
        };
        if mode != "full" {
            prepared = prepared.compact_for_transfer();
        }
        if let Some((uploader, _)) = &gpu {
            if !matches!(prepared, PreparedDisplayLayer::Full(_))
                || prepared.pixel_bytes() <= 32 * 1024 * 1024
            {
                return Err("GPU comparison requires large, full-height raster layers".into());
            }
            if mode == "streamed" {
                prepared = uploader.upload_dense(prepared)?;
            }
        }
        pending.push(prepared);
    }
    let bytes: usize = pending.iter().map(PreparedDisplayLayer::pixel_bytes).sum();
    if let Some((uploader, device)) = gpu {
        if mode == "deferred" {
            pending = pending
                .into_iter()
                .map(|layer| uploader.upload_dense(layer))
                .collect::<Result<_, _>>()?;
        }
        assert!(pending
            .iter()
            .all(|layer| matches!(layer, PreparedDisplayLayer::Texture(_))));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
    }
    println!(
        "layers={} payload_bytes={bytes} preparation_ms={:.3}",
        pending.len(),
        start.elapsed().as_secs_f64() * 1000.
    );
    Ok(())
}
