//! CPU mask/selection microbenchmark. Excludes UI, document loading and output I/O.
//! cargo run --release --offline -p lumapaint-core --example bench_mask_selection -- 10
//! MASK_BENCH_OUTPUT saves the lossless result of each condition for comparison.
use lumapaint_core::{
    document::Brush,
    layer_mask::{LayerMask, MaskKind},
    natural_media::MaterialSettings,
    performance,
    selection::Selection,
    selection_raster::SelectionRaster,
    tiles::RasterDab,
};
use std::{hint::black_box, time::Instant};

fn main() {
    let samples: usize = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "10".into())
        .parse()
        .unwrap();
    assert!(samples > 0);
    let diameter: f32 = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "32".into())
        .parse()
        .expect("brush diameter must be a number");
    assert!(
        diameter.is_finite() && diameter > 0. && diameter <= 512.,
        "brush diameter must be finite and in (0, 512]"
    );
    eprintln!("brush_diameter_px={diameter}");
    let output = std::env::var_os("MASK_BENCH_OUTPUT");
    let selection = Selection::from_raster(
        SelectionRaster::from_coverage([224, 192], [1., 0., 0., 1., 144., 32.], |x, y| {
            ((x.min(223 - x).min(y.min(191 - y)).min(8) * 255 + 4) / 8) as u8
        })
        .unwrap(),
    )
    .unwrap();
    let original = LayerMask::from_selection(MaskKind::Pixel, None, 512, 256).unwrap();
    let brush = Brush {
        color: [0; 3],
        ..Default::default()
    };
    println!("dabs,tip,clip,sample,us,density_ns");
    for count in [1, 16, 128, 600] {
        for tip in ["plain", "graphite", "textured"] {
            let dabs: Vec<_> = (0..count)
                .map(|i| RasterDab {
                    x: if count == 1 {
                        240.5
                    } else {
                        120.5 + i as f32 * 240. / (count - 1) as f32
                    },
                    y: 128.25,
                    radius: diameter / 2.,
                    hardness: 0.8,
                    weight: 1. / 16.,
                    texture: if tip == "textured" { 1. } else { 0. },
                    tilt: [0.; 2],
                    texture_scale: 1.,
                    material: MaterialSettings {
                        enabled: tip == "graphite",
                        ..Default::default()
                    },
                })
                .collect();
            for clip in ["none", "feather"] {
                let mut expected = None;
                for sample in 0..=samples {
                    let mut mask = original.clone();
                    performance::take();
                    let start = Instant::now();
                    mask.paint_brush_dabs(
                        (512, 256),
                        black_box(&dabs),
                        brush,
                        if clip == "none" {
                            None
                        } else {
                            Some(&selection)
                        },
                    )
                    .unwrap();
                    let us = start.elapsed().as_secs_f64() * 1e6;
                    let stats = performance::take();
                    let bytes = serde_json::to_vec(&mask).unwrap();
                    if let Some(expected) = &expected {
                        assert_eq!(&bytes, expected);
                    } else {
                        if let Some(dir) = &output {
                            std::fs::write(
                                std::path::Path::new(dir)
                                    .join(format!("{count}-{tip}-{clip}.json")),
                                &bytes,
                            )
                            .unwrap();
                        }
                        expected = Some(bytes);
                    }
                    println!(
                        "{count},{tip},{clip},{sample},{us:.3},{}",
                        stats
                            .cpu_nanoseconds
                            .get("mask_brush_density")
                            .copied()
                            .unwrap_or(0)
                    );
                }
            }
        }
    }
}
