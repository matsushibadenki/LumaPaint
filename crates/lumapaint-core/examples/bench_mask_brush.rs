//! Measure mask editing independently of input delivery, rendering, and file I/O.
//! Pass the 3600x3200 four-layer QA document. An optional directory receives
//! the lossless mask after each stroke for comparing different implementations.
use lumapaint_core::{document::Brush, layer_mask::LayerMask, performance, tiles::RasterDab};
use lumapaint_core::{
    selection::{Selection, SelectionShape},
    selection_raster::SelectionRaster,
};
use serde::Deserialize;
use std::{collections::BTreeMap, env, fs, path::PathBuf, time::Instant};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    width: u32,
    height: u32,
    layer_effects: BTreeMap<String, lumapaint_core::layer_effects::LayerEffects>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let doc: Fixture =
        serde_json::from_slice(&fs::read(args.next().ok_or("Expected a QA document")?)?)?;
    let output = args.next().map(PathBuf::from);
    let mut mask: LayerMask = doc
        .layer_effects
        .into_values()
        .find_map(|fx| fx.mask)
        .ok_or("Expected a mask")?;
    if (doc.width, doc.height) != (3600, 3200) {
        return Err("Expected a 3600 x 3200 document".into());
    }
    if let Some(path) = &output {
        fs::create_dir_all(path)?;
    }
    // All six strokes cross both vertical boundaries. The gray ramp is 16 px wide.
    let selection = match env::var("LUMAPAINT_BENCH_SELECTION").as_deref() {
        Ok("rectangle") => Some(Selection::new(
            SelectionShape::Rectangle,
            [1440., 1560., 480., 1120.],
        )),
        Ok("feather") => Some(Selection::from_raster(SelectionRaster::from_coverage(
            [480, 1120],
            [1., 0., 0., 1., 1440., 1560.],
            |x, y| {
                let edge = x.min(479 - x).min(y.min(1119 - y));
                ((edge.min(16) * 255 + 8) / 16) as u8
            },
        )?)?),
        Err(env::VarError::NotPresent) => None,
        _ => return Err("Expected LUMAPAINT_BENCH_SELECTION=rectangle or feather".into()),
    };
    let brush = Brush {
        size: 128.,
        color: [0; 3],
        ..Brush::default()
    };
    for stroke in 0..6 {
        // One-pixel spacing and optical weight for a full-pressure hard tip.
        let dabs: Vec<_> = (0..600)
            .map(|step| RasterDab {
                x: 1380.5 + step as f32,
                y: 1650.25 + 190. * stroke as f32,
                radius: 64.,
                hardness: 1.,
                weight: 1. / 64.,
                texture: 0.,
                tilt: [0.; 2],
                texture_scale: 1.,
                material: Default::default(),
            })
            .collect();
        let start = Instant::now();
        mask.paint_brush_dabs((doc.width, doc.height), &dabs, brush, selection.as_ref())?;
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let stages = performance::take().cpu_nanoseconds;
        println!(
            "stroke={} total_ms={ms:.3} stages_ns={stages:?}",
            stroke + 1
        );
        if let Some(path) = &output {
            fs::write(
                path.join(format!("mask-{stroke}.json")),
                serde_json::to_vec(&mask)?,
            )?;
        }
    }
    Ok(())
}
