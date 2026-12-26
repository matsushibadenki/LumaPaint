//! GPU rendering shared across desktop platforms; native view ownership lives in the host.
use lumapaint_core::document::{
    CanvasColor, Document, PaintProjectionState, Point, Selection, SelectionOperation,
    SelectionShape, Stroke, SvgLayer, HEIGHT, WIDTH,
};
use lumapaint_core::graph::{ChangeTarget, ProcessingGraph};
use lumapaint_core::tiles::{
    RasterDab, TileCoord, TileInvalidation, TileUpload, TiledRasterDocument, TILE_SIZE,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
pub mod animation_cels;
mod svg_transfer;
use svg_transfer::{svg_texture_descriptor, upload_svg_rows, SVG_COMPARISON_BUDGET};
pub mod frame_cache;
mod frame_overlay;
pub mod glyph_atlas;
mod glyph_display;
pub mod glyph_draw;
pub mod glyph_run;
mod gpu_metrics;
mod gpu_timing;
pub mod gradient_raster;
pub mod histogram;
mod input_latency;
mod motion_mesh;
#[cfg(feature = "skia")]
mod native_bezier;
mod native_composite;
mod object_cache_state;
pub mod performance;
mod pixel_drag;
pub mod portable_paths;
mod process_memory;
pub mod resample;
mod text_copy_plan;
#[cfg(feature = "skia")]
pub mod text_outlines;
pub mod tiled_rgba;
mod workspace;
pub use frame_overlay::FrameOverlay;
pub mod channel_paint;
pub mod clone_stamp;
pub mod color_sampler;
pub mod extended_tile;
mod paint_cache;
pub mod pixel_paint;
mod root_paint;
pub use wgpu;
use wgpu::util::DeviceExt;

// wgpu 30 clears CAMetalLayer.colorspace for its sRGB surface mode. Explicitly
// tag the encoded output so Core Animation can match it to the current display.
// Reapply after every configure, which can reset the layer's color space.
fn configure_surface_color_management(
    surface: &wgpu::Surface<'_>,
    wide: bool,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::{kCGColorSpaceDisplayP3, kCGColorSpaceSRGB, CGColorSpace};
        // SAFETY: the surface remains alive while its backend guard and layer lock
        // are held; the layer is neither replaced nor destroyed here.
        let metal = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() }
            .ok_or("Unable to access the Metal display surface")?;
        let layer = metal.render_layer().lock();
        // SAFETY: kCGColorSpaceSRGB is a constant provided by Core Graphics.
        let name = unsafe {
            if wide {
                kCGColorSpaceDisplayP3
            } else {
                kCGColorSpaceSRGB
            }
        };
        let space = CGColorSpace::with_name(Some(name))
            .ok_or("Unable to create the display color space")?;
        layer.setColorspace(Some(&space));
        if layer.colorspace().is_none() {
            return Err("Unable to set the Metal display color space".into());
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (surface, wide);
    Ok(())
}

fn render_metrics_enabled() -> bool {
    performance::enabled()
}

#[derive(Default)]
struct VectorDragMetrics {
    object_reuse: usize,
    unit_reuse: usize,
    partial_reuse: usize,
    cache_builds: usize,
    full_previews: usize,
    upload_bytes: usize,
    cache_setup_ms: f64,
    full_prepare_upload_ms: f64,
    committed_journal_objects: usize,
    committed_legacy_objects: usize,
    committed_svg_copy_bytes: usize,
    committed_uniform_bytes: usize,
}

pub const MIN_SCREEN_ZOOM: f32 = 0.0313;
pub const MAX_SCREEN_ZOOM: f32 = 640.0;
pub const MAX_CANVAS_PAN: f32 = 8_388_608.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub zoom: f32,
    pub pasteboard_color: Option<[u8; 3]>,
    pub dark: bool,
    pub pan_x: f32,
    pub pan_y: f32,
    pub document_width: f32,
    pub document_height: f32,
    pub canvas_color: CanvasColor,
}

impl Viewport {
    /// Screen points per document pixel. The internal zoom remains relative to fit.
    pub fn fit_zoom(&self) -> f32 {
        ((self.width as f32 / self.scale - 48.0) / self.document_width)
            .min((self.height as f32 / self.scale - 48.0) / self.document_height)
            .max(0.01)
    }
    pub fn screen_zoom(&self) -> f32 {
        self.fit_zoom() * self.zoom
    }
    pub fn with_screen_zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom / self.fit_zoom();
        self
    }

    fn tile_pixels_per_document_pixel(&self) -> f32 {
        let width = self.width as f32 / self.scale;
        let height = self.height as f32 / self.scale;
        let fit = ((width - 48.0) / self.document_width)
            .min((height - 48.0) / self.document_height)
            .max(0.01);
        fit * self.zoom * self.scale
    }

    /// Choose preview resolution from the effective physical pixel density,
    /// not the display's backing scale alone.
    pub fn recommended_tile_preview_scale(&self) -> u32 {
        if self.tile_pixels_per_document_pixel() >= 1.5
            && self.document_width <= 4096.0
            && self.document_height <= 4096.0
        {
            2
        } else {
            1
        }
    }

    /// The v1 brush and raster tiles have comparable edge widths only near
    /// whole physical pixels per document pixel. Keep other zooms on v1.
    pub fn compatible_tile_preview_scale(&self) -> Option<u32> {
        let density = self.tile_pixels_per_document_pixel();
        let scale = if (0.9..=1.1).contains(&density) {
            1u32
        } else if (1.8..=2.2).contains(&density) {
            2u32
        } else {
            return None;
        };
        let width = self.document_width as u32;
        let height = self.document_height as u32;
        let pixels = width
            .checked_mul(scale)?
            .checked_mul(height.checked_mul(scale)?)?;
        (pixels <= 16_777_216 && width * scale <= 8192 && height * scale <= 8192).then_some(scale)
    }

    pub fn document_point(&self, x: f32, y: f32) -> Point {
        let width = self.width as f32 / self.scale;
        let height = self.height as f32 / self.scale;
        let fit = ((width - 48.0) / self.document_width)
            .min((height - 48.0) / self.document_height)
            .max(0.01);
        Point {
            x: (x - width * 0.5 - self.pan_x) / (fit * self.zoom) + self.document_width * 0.5,
            y: (y - height * 0.5 - self.pan_y) / (fit * self.zoom) + self.document_height * 0.5,
        }
    }
    pub fn zoom_around(mut self, x: f32, y: f32, zoom: f32) -> Self {
        let anchor = self.document_point(x, y);
        let width = self.width as f32 / self.scale;
        let height = self.height as f32 / self.scale;
        let fit = ((width - 48.0) / self.document_width)
            .min((height - 48.0) / self.document_height)
            .max(0.01);
        self.zoom = zoom;
        self.pan_x = (x - width * 0.5 - (anchor.x - self.document_width * 0.5) * fit * zoom)
            .clamp(-MAX_CANVAS_PAN, MAX_CANVAS_PAN);
        self.pan_y = (y - height * 0.5 - (anchor.y - self.document_height * 0.5) * fit * zoom)
            .clamp(-MAX_CANVAS_PAN, MAX_CANVAS_PAN);
        self
    }
    pub fn new(width: f64, height: f64, scale: f64, zoom: f64, dark: bool) -> Result<Self, String> {
        if ![width, height, scale, zoom].iter().all(|v| v.is_finite())
            || width <= 0.0
            || height <= 0.0
            || !(0.5..=8.0).contains(&scale)
            || !(0.000001..=64000.0).contains(&zoom)
        {
            return Err("Invalid viewport dimensions, scale, or zoom".into());
        }
        let width = (width * scale).round().max(1.0);
        let height = (height * scale).round().max(1.0);
        if width > 8192.0 || height > 8192.0 {
            return Err("Viewport exceeds the 8192-pixel preview limit".into());
        }
        Ok(Self {
            width: width as u32,
            height: height as u32,
            scale: scale as f32,
            zoom: zoom as f32,
            pasteboard_color: None,
            dark,
            pan_x: 0.0,
            pan_y: 0.0,
            document_width: WIDTH,
            document_height: HEIGHT,
            canvas_color: CanvasColor::White,
        })
    }

    pub fn with_pan(mut self, x: f32, y: f32) -> Result<Self, String> {
        if !x.is_finite() || !y.is_finite() || x.abs() > MAX_CANVAS_PAN || y.abs() > MAX_CANVAS_PAN
        {
            return Err("Invalid canvas pan offset".into());
        }
        self.pan_x = x;
        self.pan_y = y;
        Ok(self)
    }

    pub fn with_document(
        mut self,
        width: u32,
        height: u32,
        canvas_color: CanvasColor,
    ) -> Result<Self, String> {
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            return Err("Invalid document dimensions".into());
        }
        self.document_width = width as f32;
        self.document_height = height as f32;
        self.canvas_color = canvas_color;
        Ok(self)
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    viewport: [f32; 4],
    appearance: [f32; 4],
    document: [f32; 4],
    pasteboard: [f32; 4],
    paper: [f32; 4],
    paper_color: [f32; 4],
    paper_transform: [f32; 4],
    paper_offset: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Segment {
    center_tilt: [f32; 4],
    color: [f32; 4],
    radius: f32,
    hardness: f32,
    weight: f32,
    texture: f32,
    material: [f32; 4],
    medium_aux: [f32; 4],
    paper: [f32; 4],
    paper_transform: [f32; 4],
    paper_offset: [f32; 4],
    grain_transform: [f32; 4],
    grain_offset: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SelectionGpuRegion {
    paint: [f32; 4],
    bounds: [f32; 4],
    info: [f32; 4],
}

fn create_selection_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Selection regions"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}
fn selection_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    selection: Option<&Selection>,
) -> wgpu::BindGroup {
    selection_bind_group_mode(device, layout, selection, false)
}
fn selection_bind_group_mode(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    selection: Option<&Selection>,
    quick: bool,
) -> wgpu::BindGroup {
    let mut regions = Vec::new();
    if let Some(selection) = selection {
        for region in &selection.regions {
            let op = match region.operation {
                SelectionOperation::Replace => 0.,
                SelectionOperation::Add => 1.,
                SelectionOperation::Subtract => 2.,
                SelectionOperation::Invert => 3.,
                SelectionOperation::Intersect => 5.,
            };
            if matches!(
                region.shape,
                SelectionShape::Polygon | SelectionShape::Stroke
            ) {
                let mut edges = if region.shape == SelectionShape::Polygon {
                    selection_tools::polygon_edges(&region.points)
                } else if region.points.len() == 1 {
                    vec![[region.points[0], region.points[0]]]
                } else {
                    region.points.windows(2).map(|p| [p[0], p[1]]).collect()
                };
                if edges.is_empty() {
                    let outside = lumapaint_core::document::Point {
                        x: -16384.,
                        y: -16384.,
                    };
                    edges.push([outside, outside]);
                }
                let count = edges.len();
                for (i, [a, b]) in edges.into_iter().enumerate() {
                    regions.push(SelectionGpuRegion {
                        paint: region
                            .paint
                            .map_or([0.; 4], |[value, hardness]| [1., value, hardness, 0.]),
                        bounds: [a.x, a.y, b.x, b.y],
                        info: [
                            op,
                            if region.shape == SelectionShape::Polygon {
                                2.
                            } else {
                                3.
                            },
                            region.radius,
                            if i + 1 == count { 1. } else { 0. },
                        ],
                    });
                }
            } else {
                regions.push(SelectionGpuRegion {
                    paint: region
                        .paint
                        .map_or([0.; 4], |[value, hardness]| [1., value, hardness, 0.]),
                    bounds: region.bounds,
                    info: [
                        op,
                        if region.shape == SelectionShape::Ellipse {
                            1.
                        } else {
                            0.
                        },
                        0.,
                        0.,
                    ],
                });
            }
        }
    } else {
        regions.push(SelectionGpuRegion {
            paint: [0.; 4],
            bounds: [0.; 4],
            info: [4., 0., 0., 0.],
        });
    }
    if let Some(mask) = selection.and_then(|s| s.raster.as_ref()) {
        let [a, b, c, d, e, f] =
            lumapaint_core::image_frame::inverse(mask.transform).expect("validated selection mask");
        let end = regions.len() + 2;
        let sparse = u64::from(mask.size[0]) * u64::from(mask.size[1])
            > lumapaint_core::selection_raster::MAX_SELECTION_PIXELS;
        let mut packed = vec![
            SelectionGpuRegion {
                paint: [0.; 4],
                bounds: [mask.size[0] as f32, mask.size[1] as f32, a, b],
                info: [if sparse { 9. } else { 7. }, end as f32, c, d],
            },
            SelectionGpuRegion {
                paint: [0.; 4],
                bounds: [
                    e,
                    f,
                    end as f32,
                    if mask.interpolation
                        == lumapaint_core::selection_raster::SelectionInterpolation::Linear
                    {
                        1.
                    } else {
                        0.
                    },
                ],
                info: [0.; 4],
            },
        ];
        packed.extend(regions);
        if sparse {
            packed[1].info[0] = mask.runs.len() as f32;
            // Four runs occupy one 48-byte record. No dense expansion or float
            // index rounding: start/length/alpha travel as exact u32 bit patterns.
            for chunk in mask.runs.chunks(4) {
                let mut words = [0u32; 12];
                for (index, run) in chunk.iter().enumerate() {
                    words[index * 3..index * 3 + 3].copy_from_slice(run);
                }
                packed.push(SelectionGpuRegion {
                    paint: std::array::from_fn(|i| f32::from_bits(words[i])),
                    bounds: std::array::from_fn(|i| f32::from_bits(words[i + 4])),
                    info: std::array::from_fn(|i| f32::from_bits(words[i + 8])),
                });
            }
        } else {
            for bytes in mask.pixels().chunks(32) {
                let mut words = [0u32; 8];
                for (i, &byte) in bytes.iter().enumerate() {
                    words[i / 4] |= u32::from(byte) << ((i % 4) * 8);
                }
                packed.push(SelectionGpuRegion {
                    paint: [0.; 4],
                    bounds: std::array::from_fn(|i| f32::from_bits(words[i])),
                    info: std::array::from_fn(|i| f32::from_bits(words[i + 4])),
                });
            }
        }
        if quick {
            packed[1].info[3] = 1.;
        }
        regions = packed;
    } else if quick {
        regions.insert(
            0,
            SelectionGpuRegion {
                paint: [0.; 4],
                bounds: [0.; 4],
                info: [8., 0., 0., 0.],
            },
        );
    }
    let buffer = crate::gpu_metrics::create_buffer_init!(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: Some("Selection regions"),
            contents: bytemuck::cast_slice(&regions),
            usage: wgpu::BufferUsages::STORAGE,
        }
    );
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Selection regions"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    })
}

fn linear_color(color: [u8; 3]) -> [f32; 4] {
    let rgb = color.map(|channel| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    [rgb[0], rgb[1], rgb[2], 1.0]
}

// Integrate a radial brush tip along arc length, independent of input event density.
// The carry across polyline vertices is essential: restarting dabs at every
// vertex would reintroduce dark knots. A partial final interval has less weight.
fn segments(stroke: &Stroke, opacity: f32) -> Vec<Segment> {
    let points = smoothed_brush_points(stroke);
    let mut brush = stroke.brush;
    if stroke.eraser {
        brush.simulation = Default::default();
        brush.envelope.enabled = false;
        brush.material.enabled = false;
    }
    dabs_along_path(&points, brush, opacity)
}

/// A matching tile preview already contains every committed stroke. Keep the
/// live stroke separate so the GPU only samples the points under the pointer.
fn strokes_for_frame(
    document: &Document,
    tiled_preview_visible: bool,
    includes_live_stroke: bool,
) -> Vec<&Stroke> {
    if tiled_preview_visible && includes_live_stroke {
        // PaintCache already composited the active stroke (including soft edges).
        // Drawing it again makes background strokes darker and apparently wider.
        return Vec::new();
    }
    if tiled_preview_visible {
        if document.has_active_stroke() {
            document
                .visible_strokes()
                .last()
                .filter(|stroke| !stroke.eraser && !stroke.clear)
                .into_iter()
                .collect()
        } else {
            Vec::new()
        }
    } else {
        document.visible_strokes().collect()
    }
}

/// Use the same curve and arc-length sampler as the current GPU brush for a
/// tile-backed stroke.
pub fn sampled_raster_dabs(stroke: &Stroke) -> Result<Vec<RasterDab>, String> {
    stroke.brush.validate()?;
    if stroke.points.is_empty()
        || stroke.points.len() > 65_536
        || stroke.points.iter().any(|point| {
            !point.x.is_finite()
                || !point.y.is_finite()
                || point.x.abs() >= 100_000.0
                || point.y.abs() >= 100_000.0
        })
        || (!stroke.pressures.is_empty() && stroke.pressures.len() != stroke.points.len())
        || !stroke.valid_tilts()
        || stroke
            .pressures
            .iter()
            .any(|pressure| !pressure.is_finite() || !(0.0..=1.0).contains(pressure))
    {
        return Err("Invalid stroke samples".into());
    }
    let points = smoothed_brush_points(stroke);
    let spacing = stroke_dab_spacing(stroke.brush, &points);
    let length: f64 = points
        .windows(2)
        .map(|pair| f64::from((pair[1].0.x - pair[0].0.x).hypot(pair[1].0.y - pair[0].0.y)))
        .sum();
    if !length.is_finite() || length > f64::from(spacing) * 65_535.0 {
        return Err("Stroke exceeds tile dab limit".into());
    }
    let mut brush = stroke.brush;
    if stroke.eraser {
        brush.simulation = Default::default();
        brush.envelope.enabled = false;
        brush.material.enabled = false;
    }
    let dabs = dabs_along_path(&points, brush, 1.0)
        .into_iter()
        .map(|segment| RasterDab {
            material: brush.material,
            texture: segment.texture,
            texture_scale: 1.0,
            x: segment.center_tilt[0],
            y: segment.center_tilt[1],
            radius: segment.radius,
            tilt: [segment.center_tilt[2], segment.center_tilt[3]],
            hardness: segment.hardness,
            weight: segment.weight,
        })
        .collect::<Vec<_>>();
    if dabs.len() > 65_536 {
        return Err("Stroke exceeds tile dab limit".into());
    }
    Ok(dabs)
}

fn compositing_brush(stroke: &Stroke) -> lumapaint_core::document::Brush {
    let mut brush = stroke.brush;
    if stroke.eraser {
        brush.blend_mode = lumapaint_core::brush_blend::BrushBlendMode::Clear;
    }
    brush
}

pub fn paint_stroke_into_tiles(
    document: &mut TiledRasterDocument,
    layer_id: &str,
    stroke: &Stroke,
) -> Result<Option<TileInvalidation>, String> {
    if stroke.clear {
        return document.clear_selection(
            layer_id,
            stroke
                .selection
                .as_ref()
                .ok_or("Clear stroke requires selection")?,
        );
    }
    document.paint_brush_dabs_clipped_in_tiles(
        layer_id,
        &sampled_raster_dabs(stroke)?,
        compositing_brush(stroke),
        stroke.selection.as_ref(),
        None,
    )
}

/// Rasterize a retained v1 stroke at an integer preview resolution. Sampling
/// stays in document coordinates so dab density and pressure do not change.
pub fn paint_stroke_into_tiles_at_scale(
    document: &mut TiledRasterDocument,
    layer_id: &str,
    stroke: &Stroke,
    scale: u32,
) -> Result<Option<TileInvalidation>, String> {
    if !(1..=2).contains(&scale) {
        return Err("Unsupported tile preview scale".into());
    }
    let factor = scale as f32;
    let mut dabs = sampled_raster_dabs(stroke)?;
    for dab in &mut dabs {
        dab.x *= factor;
        dab.y *= factor;
        dab.radius *= factor;
        dab.texture_scale = factor;
    }
    let selection = stroke.selection.as_ref().map(|selection| {
        let mut scaled = selection.clone();
        if let Some(mask) = &selection.raster {
            scaled.raster = Some(std::sync::Arc::new(
                mask.transformed([factor, 0., 0., factor, 0., 0.])
                    .expect("validated preview scale"),
            ));
        }
        for region in &mut scaled.regions {
            for p in &mut region.points {
                p.x *= factor;
                p.y *= factor;
            }
            region.radius *= factor;
            for value in &mut region.bounds {
                *value *= factor;
            }
        }
        scaled
    });
    if let Some(selection) = &selection {
        selection.validate()?;
    }
    if stroke.clear {
        return document.clear_selection(
            layer_id,
            selection
                .as_ref()
                .ok_or("Clear stroke requires selection")?,
        );
    }
    document.paint_brush_dabs_clipped_in_tiles(
        layer_id,
        &dabs,
        compositing_brush(stroke),
        selection.as_ref(),
        None,
    )
}

/// Conservative tile bounds for one retained stroke. The two-pixel margin
/// matches the raster dab's coverage loop, including edge antialiasing.
pub fn stroke_candidate_tile_coords_at_scale(
    stroke: &Stroke,
    dimensions: (u32, u32),
    scale: u32,
) -> Result<Vec<TileCoord>, String> {
    if !(1..=2).contains(&scale) {
        return Err("Unsupported tile preview scale".into());
    }
    let width = dimensions
        .0
        .checked_mul(scale)
        .ok_or("Tile preview width overflow")?;
    let height = dimensions
        .1
        .checked_mul(scale)
        .ok_or("Tile preview height overflow")?;
    if stroke.clear {
        return Ok((0..height.div_ceil(TILE_SIZE))
            .flat_map(|y| (0..width.div_ceil(TILE_SIZE)).map(move |x| TileCoord { x, y }))
            .collect());
    }
    let factor = scale as f32;
    let mut coords = BTreeSet::new();
    for dab in sampled_raster_dabs(stroke)? {
        if dab.weight == 0.0 {
            continue;
        }
        let x = dab.x * factor;
        let y = dab.y * factor;
        let outer = dab.outer_radius(2.0) * factor;
        let left = (x - outer).floor().max(0.0) as u32;
        let top = (y - outer).floor().max(0.0) as u32;
        let right = (x + outer).ceil().max(0.0).min(width as f32) as u32;
        let bottom = (y + outer).ceil().max(0.0).min(height as f32) as u32;
        if left >= right || top >= bottom {
            continue;
        }
        for tile_y in top / TILE_SIZE..=(bottom - 1) / TILE_SIZE {
            for tile_x in left / TILE_SIZE..=(right - 1) / TILE_SIZE {
                coords.insert(TileCoord {
                    x: tile_x,
                    y: tile_y,
                });
            }
        }
    }
    Ok(coords.into_iter().collect())
}

/// Paint a sampled stroke into a layer mask using an explicit grayscale target.
/// Zero hides the layer and 255 reveals it when the mask is enabled.
pub fn paint_stroke_into_mask(
    document: &mut TiledRasterDocument,
    layer_id: &str,
    stroke: &Stroke,
    value: u8,
) -> Result<Option<TileInvalidation>, String> {
    document.paint_mask_brush_dabs(
        layer_id,
        &sampled_raster_dabs(stroke)?,
        lumapaint_core::document::Brush {
            color: [value; 3],
            ..stroke.brush
        },
        stroke.selection.as_ref(),
    )
}

/// Prepare the composite uploads caused by a source or spatial-mask edit.
///
/// The graph converts layer-local changed coordinates into output coordinates,
/// including the finite support of downstream filters. Comparing only those
/// coordinates keeps mask painting and future graph edits on the incremental
/// upload path without transferring tiles whose composite pixels did not change.
pub fn prepare_graph_changed_uploads(
    document: &TiledRasterDocument,
    before: &TiledRasterDocument,
    invalidation: &TileInvalidation,
    target: ChangeTarget,
) -> Result<Vec<TileUpload>, String> {
    if document.dimensions() != before.dimensions() {
        return Err("Tile document dimensions changed".into());
    }
    let graph = ProcessingGraph::project_raster(document)?;
    let coords = graph.affected_output_tiles(invalidation, target, document.dimensions())?;
    document.prepare_changed_uploads_in_coords(before, &coords)
}

/// Reconstruct the committed v1 paint layer as tiles for migration checks.
/// SVG/vector layers and an active pointer stroke remain on the v1 renderer.
/// This does not alter the source document or its save format.
pub(crate) fn seed_paint_image(
    tiles: &mut TiledRasterDocument,
    id: &str,
    source: &str,
    scale: u32,
) -> Result<Option<TileInvalidation>, String> {
    let (w, h) = tiles.dimensions();
    let mut pixels = vector::rasterize_svg(source, w, h)?.pixels;
    for p in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(p[3]);
        for c in &mut p[..3] {
            *c = (u32::from(*c) * 255 + alpha / 2)
                .checked_div(alpha)
                .unwrap_or(0)
                .min(255) as u8;
        }
    }
    let _ = scale;
    tiles.write_rect(id, [0, 0, w, h], &pixels)
}

pub fn project_committed_paint_layer(source: &Document) -> Result<TiledRasterDocument, String> {
    project_committed_paint_layer_at_scale(source, 1)
}

/// Rebuild a temporary high-resolution preview from retained strokes. The
/// returned tile dimensions are `source.dimensions() * scale`; it is not a
/// replacement for the project's document pixel dimensions or save format.
pub fn project_committed_paint_layer_at_scale(
    source: &Document,
    scale: u32,
) -> Result<TiledRasterDocument, String> {
    if !(1..=2).contains(&scale) {
        return Err("Unsupported tile preview scale".into());
    }
    let (width, height) = source.dimensions();
    let mut projected = TiledRasterDocument::new(
        width
            .checked_mul(scale)
            .ok_or("Tile preview width overflow")?,
        height
            .checked_mul(scale)
            .ok_or("Tile preview height overflow")?,
    )?;
    let snapshot = source.snapshot();
    let paint = snapshot.layers.first().ok_or("Missing v1 paint layer")?;
    projected.add_layer(paint.id.clone(), paint.name.clone())?;
    if let Some(image) = source.paint_source() {
        seed_paint_image(&mut projected, &paint.id, image, scale)?;
        projected.discard_history();
    }
    for stroke in source.committed_paint_strokes() {
        paint_stroke_into_tiles_at_scale(&mut projected, &paint.id, stroke, scale)?;
        projected.discard_history();
    }
    projected.set_layer_mask(
        &paint.id,
        paint.mask_enabled,
        paint.mask_inverted,
        paint.mask_density,
    )?;
    projected.set_layer_appearance(&paint.id, paint.visible, paint.opacity)?;
    projected.set_layer_effects(&paint.id, source.layer_effects(&paint.id))?;
    projected.set_layer_locks(&paint.id, paint.locked, paint.alpha_locked)?;
    projected.discard_history();
    Ok(projected)
}

/// Apply paint-layer settings to a retained projection without replaying its
/// strokes. Only the allocated tiles can change their composite pixels.
pub fn update_projected_paint_appearance(
    projected: &mut TiledRasterDocument,
    state: PaintProjectionState,
) -> Result<Vec<TileUpload>, String> {
    let layer = projected
        .layers()
        .first()
        .ok_or("Missing projected paint layer")?;
    let changed = TileInvalidation {
        layer_id: layer.id.clone(),
        coords: layer.tiles.allocated_coords().collect(),
    };
    let graph = ProcessingGraph::project_raster(projected)?;
    let invalidation = TileInvalidation {
        layer_id: changed.layer_id.clone(),
        coords: graph.affected_output_tiles(
            &changed,
            ChangeTarget::Source,
            projected.dimensions(),
        )?,
    };
    let before = projected.prepare_uploads(&invalidation)?;
    let (visible, opacity, mask_enabled, mask_inverted, mask_density) = state.tile_appearance();
    projected.set_layer_mask(
        &invalidation.layer_id,
        mask_enabled,
        mask_inverted,
        mask_density,
    )?;
    projected.set_layer_appearance(&invalidation.layer_id, visible, opacity)?;
    let (locked, alpha_locked) = state.locks();
    projected.set_layer_locks(&invalidation.layer_id, locked, alpha_locked)?;
    projected.discard_history();
    let after = projected.prepare_uploads(&invalidation)?;
    Ok(after
        .into_iter()
        .zip(before)
        .filter_map(|(next, old)| (next.pixels != old.pixels).then_some(next))
        .collect())
}

/// GPU storage for the tile document's premultiplied RGBA8 composite.
/// The current v1 frame renderer does not sample this texture yet.
pub struct TileTexture {
    texture: wgpu::Texture,
    width: u32,
    height: u32,
}

/// A tile transfer batch whose coordinates, extents and payload lengths were
/// checked before it reached the UI thread.
pub struct ValidatedTileUploads {
    dimensions: (u32, u32),
    tile_count: usize,
    writes: Vec<PreparedTileWrite>,
}

struct PreparedTileWrite {
    origin: [u32; 2],
    extent: [u32; 2],
    bytes_per_row: u32,
    pixels: Vec<u8>,
}

impl ValidatedTileUploads {
    pub fn new(dimensions: (u32, u32), uploads: Vec<TileUpload>) -> Result<Self, String> {
        validate_tile_uploads(dimensions.0, dimensions.1, &uploads)?;
        let tile_count = uploads.len();
        let mut uploads = uploads;
        uploads.sort_unstable_by_key(|upload| (upload.coord.y, upload.coord.x));
        if uploads
            .windows(2)
            .any(|pair| pair[0].coord == pair[1].coord)
        {
            return Err("Duplicate tile upload".into());
        }
        let mut writes = Vec::new();
        let mut pending = Vec::new();
        for upload in uploads {
            if pending.last().is_some_and(|last: &TileUpload| {
                last.coord.y != upload.coord.y
                    || last.coord.x.checked_add(1) != Some(upload.coord.x)
            }) {
                writes.push(prepare_tile_write(std::mem::take(&mut pending))?);
            }
            pending.push(upload);
        }
        if !pending.is_empty() {
            writes.push(prepare_tile_write(pending)?);
        }
        Ok(Self {
            dimensions,
            tile_count,
            writes,
        })
    }

    pub fn len(&self) -> usize {
        self.tile_count
    }

    pub fn is_empty(&self) -> bool {
        self.tile_count == 0
    }

    pub fn write_count(&self) -> usize {
        self.writes.len()
    }
}

fn prepare_tile_write(mut uploads: Vec<TileUpload>) -> Result<PreparedTileWrite, String> {
    if uploads.len() == 1 {
        let upload = uploads.pop().unwrap();
        return Ok(PreparedTileWrite {
            origin: upload.origin,
            extent: upload.extent,
            bytes_per_row: upload.bytes_per_row,
            pixels: upload.pixels,
        });
    }
    let width = uploads.iter().try_fold(0u32, |sum, upload| {
        sum.checked_add(upload.extent[0])
            .ok_or("Tile write width overflow")
    })?;
    let height = uploads[0].extent[1];
    let row_bytes = width.checked_mul(4).ok_or("Tile row overflow")?;
    let bytes_per_row = row_bytes.checked_add(255).ok_or("Tile row overflow")? / 256 * 256;
    let mut pixels = vec![0; (bytes_per_row as usize) * (height as usize)];
    for row in 0..height as usize {
        let mut destination = row * bytes_per_row as usize;
        for upload in &uploads {
            let count = upload.extent[0] as usize * 4;
            let source = row * upload.bytes_per_row as usize;
            pixels[destination..destination + count]
                .copy_from_slice(&upload.pixels[source..source + count]);
            destination += count;
        }
    }
    Ok(PreparedTileWrite {
        origin: uploads[0].origin,
        extent: [width, height],
        bytes_per_row,
        pixels,
    })
}

enum TileUploadSource<'a> {
    Raw(&'a [TileUpload]),
    Validated(&'a ValidatedTileUploads),
}

impl TileTexture {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let limit = device.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || width > limit
            || height > limit
        {
            return Err("Invalid tile texture dimensions".into());
        }
        let texture = crate::gpu_metrics::create_texture!(
            device,
            &wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: Some("Tile composite"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }
        );
        let view = texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Clear tile composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        queue.submit([encoder.finish()]);
        Ok(Self {
            texture,
            width,
            height,
        })
    }

    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    /// Validate the full batch before submitting any texture writes.
    pub fn upload(&self, queue: &wgpu::Queue, uploads: &[TileUpload]) -> Result<(), String> {
        validate_tile_uploads(self.width, self.height, uploads)?;
        self.upload_unchecked(queue, uploads);
        Ok(())
    }

    fn upload_validated(
        &self,
        queue: &wgpu::Queue,
        batch: &ValidatedTileUploads,
    ) -> Result<(), String> {
        if batch.dimensions != (self.width, self.height) {
            return Err("Tile upload dimensions changed".into());
        }
        for write in &batch.writes {
            crate::gpu_metrics::write_texture!(
                queue,
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: write.origin[0],
                        y: write.origin[1],
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &write.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(write.bytes_per_row),
                    rows_per_image: Some(write.extent[1]),
                },
                wgpu::Extent3d {
                    width: write.extent[0],
                    height: write.extent[1],
                    depth_or_array_layers: 1,
                },
            );
        }
        Ok(())
    }

    fn upload_unchecked(&self, queue: &wgpu::Queue, uploads: &[TileUpload]) {
        for upload in uploads {
            crate::gpu_metrics::write_texture!(
                queue,
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: upload.origin[0],
                        y: upload.origin[1],
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &upload.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(upload.bytes_per_row),
                    rows_per_image: Some(TILE_SIZE),
                },
                wgpu::Extent3d {
                    width: upload.extent[0],
                    height: upload.extent[1],
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}

fn upload_pixel_tiles(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    writes: ValidatedTileUploads,
    opacity: f32,
) {
    for mut write in writes.writes {
        if opacity != 1.0 {
            for value in &mut write.pixels {
                *value = (f32::from(*value) * opacity).round() as u8;
            }
        }
        crate::gpu_metrics::write_texture!(
            queue,
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: write.origin[0],
                    y: write.origin[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &write.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(write.bytes_per_row),
                rows_per_image: Some(write.extent[1]),
            },
            wgpu::Extent3d {
                width: write.extent[0],
                height: write.extent[1],
                depth_or_array_layers: 1,
            },
        );
    }
}

fn validate_tile_uploads(width: u32, height: u32, uploads: &[TileUpload]) -> Result<(), String> {
    for upload in uploads {
        let x = upload
            .coord
            .x
            .checked_mul(TILE_SIZE)
            .ok_or("Tile origin overflow")?;
        let y = upload
            .coord
            .y
            .checked_mul(TILE_SIZE)
            .ok_or("Tile origin overflow")?;
        if x >= width
            || y >= height
            || upload.origin != [x, y]
            || upload.extent != [(width - x).min(TILE_SIZE), (height - y).min(TILE_SIZE)]
            || upload.bytes_per_row != TILE_SIZE * 4
            || upload.pixels.len() != (TILE_SIZE * TILE_SIZE * 4) as usize
        {
            return Err("Invalid tile upload".into());
        }
    }
    Ok(())
}

type BrushPoint = (Point, f32, [f32; 2]);

fn stroke_dab_spacing(brush: lumapaint_core::document::Brush, points: &[BrushPoint]) -> f32 {
    let t = brush.material.grain_transform;
    let inverse_scale = (t[0] * t[3] - t[1] * t[2]).abs().sqrt();
    let spacing = ((brush.size * 0.5 * inverse_scale * 0.08)
        .min(1.0 + 3.0 * (1.0 - brush.hardness)))
        / inverse_scale;
    // Once the grain is area-filtered, subpixel dabs are redundant. Besides
    // reducing work, this prevents thousands of tiny additions from being
    // rounded away in the GPU's half-float optical-depth attachment.
    if inverse_scale >= 8. {
        let minimum_pressure = points
            .iter()
            .map(|(_, pressure, _)| brush.pressure.size.evaluate(*pressure))
            .fold(1., f32::min);
        let taper = if brush.simulation == lumapaint_core::document::BrushSimulation::Ink {
            0.12
        } else {
            1.
        };
        spacing.max((brush.size * minimum_pressure * taper / 6.).min(0.5))
    } else {
        spacing
    }
}

fn dabs_along_path(
    points: &[BrushPoint],
    brush: lumapaint_core::document::Brush,
    opacity: f32,
) -> Vec<Segment> {
    dabs_along_path_at_spacing(points, brush, opacity, stroke_dab_spacing(brush, points))
}

fn dabs_along_path_at_spacing(
    points: &[BrushPoint],
    brush: lumapaint_core::document::Brush,
    opacity: f32,
    spacing: f32,
) -> Vec<Segment> {
    let base_radius = brush.size * 0.5;
    // Soft tips tolerate wider sampling. Avoid thousands of tiny half-float
    // additions on wide brushes; hard edges keep a one-pixel upper bound.
    // A stationary hard-tip click at 50% flow deposits 50% coverage. Preserve
    // legacy full-flow density while calibrating intermediate values as alpha.
    let flow_density = |pressure: f32| {
        let flow = brush.flow * brush.pressure.opacity.evaluate(pressure);
        if flow == 1. {
            1.
        } else {
            -(-flow).ln_1p() / (4. + 12. * brush.hardness)
        }
    };
    let color = linear_color(brush.color);
    let mut result = Vec::new();
    let mut emit = |p: Point, pressure: f32, tilt: [f32; 2], length: f32, distance: f32| {
        let size = brush.pressure.size.evaluate(pressure);
        // Keep a zero-output dab in the sampler (weight zero) so arc-length
        // accounting and end-cell correction never attach to an earlier dab.
        let radius = (base_radius * size).max(0.025);
        let pressure_density = if size == 0. {
            0.
        } else {
            flow_density(pressure)
        };
        let level = brush.envelope.level(distance);
        let base_texture = if brush.material.enabled {
            0.
        } else {
            match brush.simulation {
                lumapaint_core::document::BrushSimulation::Pencil => 1.0,
                lumapaint_core::document::BrushSimulation::DryBrush => 2.0,
                _ => 0.0,
            }
        };
        let dryness = if brush.envelope.enabled {
            (1.0 - level) * brush.envelope.dryness
        } else {
            0.0
        };
        let (material, medium_aux, paper) = brush.material.packed();
        result.push(Segment {
            material,
            medium_aux,
            paper,
            grain_transform: brush.material.grain_transform[..4].try_into().unwrap(),
            grain_offset: [
                brush.material.grain_transform[4],
                brush.material.grain_transform[5],
                0.,
                0.,
            ],
            paper_transform: brush.material.paper.texture_transform[..4]
                .try_into()
                .unwrap(),
            paper_offset: [
                brush.material.paper.texture_transform[4],
                brush.material.paper.texture_transform[5],
                0.,
                0.,
            ],
            center_tilt: [p.x, p.y, tilt[0], tilt[1]],
            color,
            radius,
            hardness: brush.hardness,
            // Optical depth per unit arc length; the shader converts it to alpha.
            weight: length / radius * opacity * level * pressure_density,
            texture: base_texture + (2.0 - base_texture) * dryness,
        })
    };
    let mut traversed = 0.0;
    let mut next = spacing * 0.5;
    for pair in points.windows(2) {
        let (a, pressure_a, tilt_a) = pair[0];
        let (b, pressure_b, tilt_b) = pair[1];
        let length = (b.x - a.x).hypot(b.y - a.y);
        if length <= f32::EPSILON {
            continue;
        }
        while next < traversed + length {
            let t = (next - traversed) / length;
            emit(
                Point {
                    x: a.x + (b.x - a.x) * t,
                    y: a.y + (b.y - a.y) * t,
                },
                pressure_a + (pressure_b - pressure_a) * t,
                lumapaint_core::pressure::interpolate_tilt(tilt_a, tilt_b, t),
                spacing,
                next,
            );
            next += spacing;
        }
        traversed += length;
    }
    if let Some((last, pressure, tilt)) = points.last() {
        if traversed < spacing * 0.5 {
            // A click still produces a round mark.
            emit(*last, *pressure, *tilt, base_radius, traversed);
        } else {
            // Correct the last quadrature cell instead of adding a full end dab.
            let covered = next - spacing * 0.5;
            let remainder = traversed - covered;
            if remainder > 0.0 {
                emit(*last, *pressure, *tilt, remainder, traversed);
            } else if let Some(last_dab) = result.last_mut() {
                // Preserve the envelope multiplier when correcting the final cell.
                // Retain legacy end-cell coverage while respecting zero-output
                // pressure and the current response density.
                if last_dab.weight > 0. {
                    last_dab.weight = (last_dab.weight
                        + remainder / base_radius
                            * brush.envelope.level(next - spacing)
                            * opacity
                            * flow_density(*pressure))
                    .max(0.);
                }
            }
        }
    }
    if brush.simulation == lumapaint_core::document::BrushSimulation::Ink && traversed > spacing {
        // Arc-length taper is independent of input-event density and tablet frequency.
        let taper_length = (brush.size * 2.0).min(traversed * 0.3).max(spacing);
        for (index, dab) in result.iter_mut().enumerate() {
            let distance = (index as f32 + 0.5) * spacing;
            let factor =
                (distance.min((traversed - distance).max(0.0)) / taper_length).clamp(0.12, 1.0);
            let old_radius = dab.radius;
            dab.radius = (dab.radius * factor).max(0.025);
            dab.weight *= old_radius / dab.radius;
        }
    }
    // RasterDab's portable format has the same finite radius/depth limits
    // on CPU and GPU, including custom curves very close to zero output.
    for dab in &mut result {
        dab.weight = dab.weight.clamp(0., 64.);
    }
    result
}

fn smoothed_brush_points(stroke: &Stroke) -> Vec<BrushPoint> {
    if stroke.brush.smoothing == 0. || stroke.points.len() < 2 {
        return smooth_points(&stroke.points, &stroke.pressures, &stroke.tilts);
    }
    let mut points = Vec::with_capacity(stroke.points.len());
    let mut last = stroke.points[0];
    points.push(last);
    for point in &stroke.points[1..] {
        let distance = (point.x - last.x).hypot(point.y - last.y);
        let gain = 1. - (-distance / (24. * stroke.brush.smoothing)).exp();
        last = Point {
            x: last.x + (point.x - last.x) * gain,
            y: last.y + (point.y - last.y) * gain,
        };
        points.push(last);
    }
    smooth_points(&points, &stroke.pressures, &stroke.tilts)
}

fn smooth_points(points: &[Point], pressures: &[f32], tilts: &[[f32; 2]]) -> Vec<BrushPoint> {
    let pressure_at = |index: usize| pressures.get(index).copied().unwrap_or(1.0);
    let tilt_at = |index: usize| tilts.get(index).copied().unwrap_or_default();
    if points.len() <= 2 {
        return points
            .iter()
            .enumerate()
            .map(|(index, point)| (*point, pressure_at(index), tilt_at(index)))
            .collect();
    }

    let mut result = vec![(points[0], pressure_at(0), tilt_at(0))];
    for index in 0..points.len() - 1 {
        let p0 = points[index.saturating_sub(1)];
        let p1 = points[index];
        let p2 = points[index + 1];
        let p3 = points[(index + 2).min(points.len() - 1)];
        let distance = (p2.x - p1.x).hypot(p2.y - p1.y);
        let subdivisions = (distance / 1.5).ceil().clamp(1.0, 64.0) as usize;
        for step in 1..=subdivisions {
            let t = step as f32 / subdivisions as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            result.push((
                Point {
                    x: 0.5
                        * ((2.0 * p1.x)
                            + (-p0.x + p2.x) * t
                            + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2
                            + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3),
                    y: 0.5
                        * ((2.0 * p1.y)
                            + (-p0.y + p2.y) * t
                            + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                            + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3),
                },
                pressure_at(index) + (pressure_at(index + 1) - pressure_at(index)) * t,
                lumapaint_core::pressure::interpolate_tilt(tilt_at(index), tilt_at(index + 1), t),
            ));
        }
    }
    result
}

const BRUSH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

fn brush_format_for_adapter(adapter: &wgpu::Adapter) -> (wgpu::TextureFormat, wgpu::Features) {
    brush_format_for_capabilities(
        adapter.features(),
        adapter.get_texture_format_features(wgpu::TextureFormat::Rgba32Float),
    )
}

fn brush_format_for_capabilities(
    available: wgpu::Features,
    support: wgpu::TextureFormatFeatures,
) -> (wgpu::TextureFormat, wgpu::Features) {
    let features = wgpu::Features::FLOAT32_FILTERABLE | wgpu::Features::FLOAT32_BLENDABLE;
    if available.contains(features)
        && support
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
        && support.flags.contains(
            wgpu::TextureFormatFeatureFlags::BLENDABLE
                | wgpu::TextureFormatFeatureFlags::FILTERABLE,
        )
    {
        (wgpu::TextureFormat::Rgba32Float, features)
    } else {
        (BRUSH_FORMAT, wgpu::Features::empty())
    }
}

fn needs_precise_brush(stroke: &Stroke) -> bool {
    let material = stroke.brush.material;
    lumapaint_core::natural_media::texture_footprint(material.grain_transform, 1.) >= 8.
        || (material.enabled
            && material.paper.enabled
            && lumapaint_core::natural_media::texture_footprint(
                material.paper.texture_transform,
                1.,
            ) >= 8.)
}

fn create_brush_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    brush_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let brush_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Round brush"),
        source: wgpu::ShaderSource::Wgsl(
            format!(
                "{}\n{}",
                include_str!("selection_common.wgsl"),
                concat!(
                    include_str!("natural_media.wgsl"),
                    "\n",
                    include_str!("brush.wgsl")
                )
            )
            .into(),
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Round brush pipeline"), layout: Some(layout),
            vertex: wgpu::VertexState {
                module: &brush_shader, entry_point: Some("vs_main"), compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Segment>() as u64, step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32, 3 => Float32, 4 => Float32, 5 => Float32, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4] })],
            },
            primitive: Default::default(), depth_stencil: None, multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &brush_shader, entry_point: Some("fs_main"), compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: brush_format, blend: Some(wgpu::BlendState {
color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Max },
alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
}), write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None, cache: None,
        })
}

fn create_selection_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    create_selection_pipeline_with_source(device, layout, format, include_str!("selection.wgsl"))
}

fn create_selection_pipeline_with_source(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    source: &str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Selection outline"),
        source: wgpu::ShaderSource::Wgsl(
            format!("{}\n{}", include_str!("selection_common.wgsl"), source).into(),
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Selection outline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_brush_composite(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    selection_layout: &wgpu::BindGroupLayout,
    viewport_layout: &wgpu::BindGroupLayout,
) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
    let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Brush mask texture layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let brush_composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Brush composite layout"),
        bind_group_layouts: &[
            Some(&bind_layout),
            Some(selection_layout),
            Some(viewport_layout),
        ],
        immediate_size: 0,
    });
    let brush_composite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Brush mask composite"),
        source: wgpu::ShaderSource::Wgsl(
            format!(
                "{}\n{}",
                include_str!("selection_common.wgsl"),
                include_str!("brush_composite.wgsl")
            )
            .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Brush composite pipeline"),
        layout: Some(&brush_composite_layout),
        vertex: wgpu::VertexState {
            module: &brush_composite_shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &brush_composite_shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    (bind_layout, pipeline)
}

pub mod thumbnails;
pub mod vector;

fn rasterize_svg(source: &str, width: u32, height: u32) -> Result<Vec<u8>, String> {
    vector::rasterize_svg(source, width, height).map(|raster| raster.pixels)
}

pub fn validate_svg(source: &str) -> Result<(), String> {
    rasterize_svg(source, WIDTH as u32, HEIGHT as u32).map(|_| ())
}

/// The host must keep the native surface target alive until this renderer is dropped.
pub struct Renderer {
    pub channel: u32,
    channel_pipeline: wgpu::RenderPipeline,
    channel_target: Option<(wgpu::Texture, wgpu::BindGroup)>,
    composite_format: wgpu::TextureFormat,
    wide_presentation: bool,
    surface: wgpu::Surface<'static>,
    gpu_timing: Option<gpu_timing::FrameTiming>,
    input_latency: Option<Box<input_latency::Tracker>>,
    presentation_serial: u64,
    surface_retry_pending: bool,
    diagnostic_surface_timeouts: u32,
    memory_sampler: Option<process_memory::Sampler>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    selection_pipeline: wgpu::RenderPipeline,
    frame_overlay_pipeline: wgpu::RenderPipeline,
    frame_overlay: Option<FrameOverlay>,
    glyph_display: Option<glyph_display::Display>,
    motion_mesh: motion_mesh::Display,
    guide_draft: Vec<FrameOverlay>,
    image_frame_guides_visible: bool,
    selection_overlay_visible: bool,
    outline_view: bool,
    selection_layout: wgpu::BindGroupLayout,
    brush_pipeline: wgpu::RenderPipeline,
    precise_brush_pipeline: Option<wgpu::RenderPipeline>,
    brush_composite_pipeline: wgpu::RenderPipeline,
    brush_bind_layout: wgpu::BindGroupLayout,
    brush_sampler: wgpu::Sampler,
    svg_pipeline: wgpu::RenderPipeline,
    onion_pipeline: wgpu::RenderPipeline,
    onion_underlay_pipeline: wgpu::RenderPipeline,
    workspace_pipeline: wgpu::RenderPipeline,
    workspace_full_pipeline: wgpu::RenderPipeline,
    object_pipeline: wgpu::RenderPipeline,
    object_layout: wgpu::BindGroupLayout,
    object_cache: HashMap<String, ObjectLayerCache>,
    pixel_drag_cache: Option<pixel_drag::Cache>,
    text_clear_buffer: Option<wgpu::Buffer>,
    #[cfg(feature = "skia")]
    native_geometry: native_bezier::Cache,
    effects_display: Option<effects_display::EffectsDisplay>,
    workspace_cache: workspace::WorkspaceCache,
    workspace_image: Option<Vec<CachedSvg>>,
    page_preview: Option<Document>,
    page_workspace_cache: workspace::WorkspaceCache,
    page_workspace_image: Option<Vec<CachedSvg>>,
    tile_pipeline: wgpu::RenderPipeline,
    linear_tile_pipeline: wgpu::RenderPipeline,
    svg_bind_layout: wgpu::BindGroupLayout,
    svg_sampler: wgpu::Sampler,
    tile_preview: Option<TileGpuPreview>,
    color_sampler: color_sampler::ColorSampler,
    paint_cache: Option<paint_cache::PaintCache>,
    paint_cache_installed: bool,
    brush_cache: Vec<CachedBrushGpu>,
    svg_cache: HashMap<String, CachedSvg>,
    onion_skin: Option<CachedSvg>,
    onion_visible: bool,
    // Inline editing and resize previews share unchanged text frames across render calls.
    frame_raster_cache: frame_cache::FrameRasterCache,
    drag_cache: HashMap<String, DragLayerCache>,
    uniform_layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    device_error: Arc<Mutex<Option<String>>>,
    pub adapter_name: String,
    pub backend: String,
}

struct CachedBrushGpu {
    source: Stroke,
    opacity: f32,
    buffer: wgpu::Buffer,
    instances: u32,
}

struct TileGpuPreview {
    texture: PreviewTileTexture,
    document_dimensions: (u32, u32),
    linear_bind_group: wgpu::BindGroup,
    visible: bool,
}

enum PreviewTileTexture {
    Encoded(TileTexture),
    Extended(extended_tile::ExtendedTileTexture),
}

fn create_svg_pipeline(
    device: &wgpu::Device,
    bind_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
    let svg_bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("SVG texture layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let svg_pipeline = create_textured_layer_pipeline(
        device,
        bind_layout,
        &svg_bind_layout,
        format,
        include_str!("svg.wgsl"),
        "SVG layer",
    );
    (svg_bind_layout, svg_pipeline)
}

fn create_textured_layer_pipeline(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    texture_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    source: &str,
    label: &str,
) -> wgpu::RenderPipeline {
    create_layer_pipeline(
        device,
        &[viewport_layout, texture_layout],
        format,
        source,
        label,
    )
}

fn create_layer_pipeline(
    device: &wgpu::Device,
    layouts: &[&wgpu::BindGroupLayout],
    format: wgpu::TextureFormat,
    source: &str,
    label: &str,
) -> wgpu::RenderPipeline {
    create_layer_pipeline_with_fragment(device, layouts, format, source, label, "fs_main")
}
fn create_layer_pipeline_with_fragment(
    device: &wgpu::Device,
    layouts: &[&wgpu::BindGroupLayout],
    format: wgpu::TextureFormat,
    source: &str,
    label: &str,
    fragment: &str,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &layouts.iter().copied().map(Some).collect::<Vec<_>>(),
        immediate_size: 0,
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Exact comparison avoids hash collisions; include cleared old pixels as well as new ink.
fn changed_svg_rect(previous: &[u8], next: &[u8], stride: usize) -> Option<[usize; 4]> {
    if previous.len() != next.len() {
        return Some([0, 0, stride / 4, next.len() / stride]);
    }
    let first = previous
        .chunks_exact(stride)
        .zip(next.chunks_exact(stride))
        .position(|(a, b)| a != b)?;
    let last = previous
        .chunks_exact(stride)
        .zip(next.chunks_exact(stride))
        .rposition(|(a, b)| a != b)
        .unwrap();
    let mut left = stride / 4;
    let mut right = 0;
    for row in first..=last {
        let start = row * stride;
        let old = &previous[start..start + stride];
        let new = &next[start..start + stride];
        if old == new {
            continue;
        }
        let pairs = || old.as_chunks::<4>().0.iter().zip(new.as_chunks::<4>().0);
        left = left.min(pairs().position(|(a, b)| a != b).unwrap());
        right = right.max(pairs().rposition(|(a, b)| a != b).unwrap() + 1);
    }
    Some([left, first, right - left, last - first + 1])
}

// Queue::write_texture accepts source row padding; the last row needs only
// the requested pixels. Borrow through that row, including bottom/right edges.
fn svg_rect_source(pixels: &[u8], stride: usize, rect: [usize; 4]) -> &[u8] {
    let [x, y, width, height] = rect;
    let start = y * stride + x * 4;
    &pixels[start..start + (height - 1) * stride + width * 4]
}

fn upload_svg_rect(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    pixels: &[u8],
    stride: usize,
    rect: Option<[usize; 4]>,
) {
    if let Some([x, y, width, height]) = rect {
        let _timer = performance::time("svg_texture_write_host");
        performance::count("svg_uploaded_bytes", (width * height * 4) as u64);
        performance::count("svg_texture_writes", 1);
        let source = svg_rect_source(pixels, stride, [x, y, width, height]);
        performance::count(
            "svg_upload_packing_bytes_avoided",
            if width * 4 == stride {
                0
            } else {
                (width * height * 4) as u64
            },
        );
        crate::gpu_metrics::write_texture!(
            queue,
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: x as u32,
                    y: y as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            source,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(height as u32),
            },
            wgpu::Extent3d {
                width: width as u32,
                height: height as u32,
                depth_or_array_layers: 1,
            },
        );
    }
}

struct CachedSvg {
    _capacity_lease: gpu_metrics::CachedTextureLease,
    source_identity: Option<object_cache_state::SourceIdentity>,
    gpu_effects: bool,
    comparison_pixels: std::sync::Arc<Vec<u8>>,
    fully_contained: bool,
    source: String,
    opacity: f32,
    size: (u32, u32),
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

impl CachedSvg {
    fn matches_source(&self, document: &Document, layer: &SvgLayer) -> bool {
        composed_source_matches(&self.source, self.source_identity, document, layer)
    }
}

fn composed_source_matches(
    source: &str,
    identity: Option<object_cache_state::SourceIdentity>,
    document: &Document,
    layer: &SvgLayer,
) -> bool {
    if identity.is_some_and(|identity| {
        identity == object_cache_state::SourceIdentity::capture(document, layer)
    }) {
        performance::count("retained_text_svg_identity_hits", 1);
        true
    } else {
        source == layer.source
    }
}

struct ObjectLayerCache {
    state: object_cache_state::ObjectCacheState,
    objects: Vec<lumapaint_core::vector::VectorObject>,
    source: String,
    selected_ids: Vec<String>,
    opacity: f32,
    document_size: (u32, u32),
    runs: Vec<ObjectRun>,
    bytes: usize,
    upload_bytes: usize,
}
// At rest every run uses the same viewport transform, so changing selection
// does not change the composed pixels. The partition matters only while dragging.
fn object_selection_matches(cached: &[String], selected: &[String], offset: [f32; 2]) -> bool {
    offset == [0., 0.] || cached == selected
}

fn retained_drag_selection(
    document: &Document,
    layer: &SvgLayer,
    selection_empty: bool,
    fully_contained: bool,
) -> Option<bool> {
    if selection_empty {
        Some(false)
    } else if fully_contained && document.vector_layer_moves_as_unit(layer) {
        Some(true)
    } else {
        None
    }
}

fn layer_selected_ids(document: &Document, layer: &SvgLayer) -> Vec<String> {
    document
        .selected_vector_ids()
        .iter()
        .filter(|id| layer.vector_objects.iter().any(|object| &object.id == *id))
        .cloned()
        .collect()
}

#[derive(Default)]
struct ObjectCommitMetrics {
    journal_objects: usize,
    legacy_objects: usize,
    svg_copy_bytes: usize,
    uniform_bytes: usize,
}
impl ObjectLayerCache {
    fn matches_content(&self, document: &Document, layer: &SvgLayer) -> bool {
        if self.state.same_journal(document) {
            self.state.matches(document, layer)
        } else {
            self.source == layer.source
        }
    }
    fn journal_translation(
        &self,
        document: &Document,
        layer: &SvgLayer,
    ) -> Option<object_cache_state::TranslationDelta> {
        if self.runs.is_empty()
            || self.matches_content(document, layer)
            || self.selected_ids
                != self
                    .state
                    .selection(document, layer)
                    .unwrap_or_else(|| layer_selected_ids(document, layer))
            || self.opacity != layer.effective_opacity()
            || self.document_size != document.dimensions()
        {
            return None;
        }
        let delta = self
            .state
            .translated(document, layer, &self.objects, &self.selected_ids)?;
        if self.runs.iter().any(|run| run.object_id.is_some())
            && !text_copy_rectangles_valid(&self.runs, self.document_size, delta.offset)
        {
            return None;
        }
        Some(delta)
    }
    fn translation(&self, document: &Document, layer: &SvgLayer) -> Option<[f32; 2]> {
        if let Some(delta) = self.journal_translation(document, layer) {
            return Some(delta.offset);
        }
        if self.runs.iter().any(|run| run.object_id.is_some()) {
            return None;
        }
        if (layer.vector_layer && !self.state.certified())
            || self.runs.is_empty()
            || self.matches_content(document, layer)
            || self.selected_ids != layer_selected_ids(document, layer)
            || self.opacity != layer.effective_opacity()
            || self.document_size != document.dimensions()
        {
            return None;
        }
        let delta =
            uniform_object_translation(&self.objects, &layer.vector_objects, &self.selected_ids)?;
        let mut old_layer = layer.clone();
        old_layer.vector_objects = self.objects.clone();
        old_layer.source = self.source.clone();
        let expected = document
            .translated_vector_layer(&old_layer, delta[0], delta[1])
            .ok()
            .flatten()?;
        (expected.source == layer.source).then_some(delta)
    }
    fn apply_translation(
        &mut self,
        queue: &wgpu::Queue,
        document: &Document,
        layer: &SvgLayer,
        offset: [f32; 2],
        journal_delta: Option<object_cache_state::TranslationDelta>,
    ) -> ObjectCommitMetrics {
        let mut metrics = ObjectCommitMetrics::default();
        for run in &mut self.runs {
            if run.selected && offset != [0., 0.] {
                run.rectangle[0] += offset[0];
                run.rectangle[1] += offset[1];
                crate::gpu_metrics::write_buffer!(
                    queue,
                    &run.geometry_buffer,
                    0,
                    bytemuck::cast_slice(&run.rectangle),
                );
                metrics.uniform_bytes += std::mem::size_of::<[f32; 4]>();
            }
        }
        if let Some(delta) = journal_delta {
            metrics.journal_objects = self.state.accept(document, layer, &mut self.objects, delta);
        } else {
            metrics.legacy_objects = layer.vector_objects.len();
            metrics.svg_copy_bytes = layer.source.len();
            self.source = layer.source.clone();
            self.objects = layer.vector_objects.clone();
            self.state = object_cache_state::ObjectCacheState::new(document, layer, true);
        }
        metrics
    }
    fn ready(&self, document: &Document, layer: &SvgLayer) -> bool {
        !self.runs.is_empty()
            && self.opacity == layer.effective_opacity()
            && self.document_size == document.dimensions()
            && (self.matches_content(document, layer)
                || self.translation(document, layer).is_some())
    }
}

struct ObjectRun {
    // Present only for independently retained text frames.
    object_id: Option<String>,
    selected: bool,
    cached: CachedSvg,
    geometry: wgpu::BindGroup,
    geometry_buffer: wgpu::Buffer,
    rectangle: [f32; 4],
}

/// Copy disjoint integer-aligned frame textures into a retained layer on the GPU.
/// No blending/resampling occurs here, so presentation matches the old layer texture.
fn compose_retained_text_gpu<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frames: impl IntoIterator<Item = (&'a wgpu::Texture, [f32; 4])>,
    clear: Option<(&wgpu::Buffer, &[[u32; 4]])>,
) {
    let _timer = performance::time("retained_text_gpu_copy_encode_host");
    let frames: Vec<_> = frames.into_iter().collect();
    if clear.is_some_and(|(_, regions)| regions.is_empty()) && frames.is_empty() {
        performance::count("retained_text_gpu_noop", 1);
        return;
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    if let Some((zero, regions)) = clear {
        for &[x, y, width, height] in regions {
            let pitch = (width * 4).div_ceil(256) * 256;
            let rows = (zero.size() / u64::from(pitch)) as u32;
            performance::count(
                "retained_text_gpu_cleared_bytes",
                u64::from(width) * u64::from(height) * 4,
            );
            let mut row = 0;
            while row < height {
                let count = rows.min(height - row);
                crate::gpu_metrics::copy_buffer_to_texture!(
                    encoder,
                    wgpu::TexelCopyBufferInfo {
                        buffer: zero,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(pitch),
                            rows_per_image: Some(count),
                        },
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: target,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x,
                            y: y + row,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width,
                        height: count,
                        depth_or_array_layers: 1,
                    },
                );
                row += count;
            }
        }
    } else {
        performance::count("retained_text_gpu_full_clears", 1);
        performance::count(
            "retained_text_gpu_cleared_bytes",
            u64::from(target.width()) * u64::from(target.height()) * 4,
        );
        let view = target.create_view(&Default::default());
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Clear retained text composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    for (texture, rect) in frames {
        performance::count(
            "retained_text_gpu_copied_bytes",
            u64::from(texture.width()) * u64::from(texture.height()) * 4,
        );
        crate::gpu_metrics::copy_texture_to_texture!(
            encoder,
            texture.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect[0] as u32,
                    y: rect[1] as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: texture.width(),
                height: texture.height(),
                depth_or_array_layers: 1,
            },
        );
    }
    queue.submit([encoder.finish()]);
}

fn text_copy_rectangles_valid(runs: &[ObjectRun], size: (u32, u32), offset: [f32; 2]) -> bool {
    let mut rectangles: Vec<[f32; 4]> = Vec::with_capacity(runs.len());
    for run in runs {
        let mut rect = run.rectangle;
        if run.selected {
            rect[0] += offset[0];
            rect[1] += offset[1];
        }
        if !rect.iter().all(|value| value.is_finite())
            || rect[0].fract() != 0.0
            || rect[1].fract() != 0.0
            || rect[0] < 0.0
            || rect[1] < 0.0
            || rect[0] + rect[2] > size.0 as f32
            || rect[1] + rect[3] > size.1 as f32
            || rectangles.iter().any(|other| {
                rect[0] < other[0] + other[2]
                    && other[0] < rect[0] + rect[2]
                    && rect[1] < other[1] + other[3]
                    && other[1] < rect[1] + rect[3]
            })
        {
            return false;
        }
        rectangles.push(rect);
    }
    true
}

fn update_retained_text_gpu<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frames: impl IntoIterator<Item = (&'a wgpu::Texture, [f32; 4])>,
    plan: Option<&text_copy_plan::Plan>,
    scratch: &mut Option<wgpu::Buffer>,
) {
    if plan.is_some_and(|plan| plan.clears.is_empty() && plan.copies.is_empty()) {
        performance::count("retained_text_gpu_noop", 1);
        return;
    }
    let clear = if let Some(plan) = plan {
        let buffer = scratch.get_or_insert_with(|| {
            performance::count("retained_text_gpu_zero_buffer_allocations", 1);
            crate::gpu_metrics::create_buffer!(
                device,
                &wgpu::BufferDescriptor {
                    label: Some("Zero source for local text clearing"),
                    size: 4 * 1024 * 1024,
                    usage: wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                }
            )
        });
        Some((&*buffer, plan.clears.as_slice()))
    } else {
        None
    };
    compose_retained_text_gpu(
        device,
        queue,
        target,
        frames
            .into_iter()
            .enumerate()
            .filter(|(index, _)| plan.is_none_or(|plan| plan.copies.contains(index)))
            .map(|(_, frame)| frame),
        clear,
    );
}

fn uniform_object_translation(
    old: &[lumapaint_core::vector::VectorObject],
    new: &[lumapaint_core::vector::VectorObject],
    selected: &[String],
) -> Option<[f32; 2]> {
    if old.len() != new.len() {
        return None;
    }
    let mut offset: Option<[f32; 2]> = None;
    for (before, after) in old.iter().zip(new) {
        if selected.contains(&before.id) && before.visible {
            let delta = [
                after.transform[4] - before.transform[4],
                after.transform[5] - before.transform[5],
            ];
            if offset.is_some_and(|offset| offset != delta) {
                return None;
            }
            let mut adjusted = before.clone();
            adjusted.transform[4] = after.transform[4];
            adjusted.transform[5] = after.transform[5];
            if adjusted != *after {
                return None;
            }
            offset = Some(delta);
        } else if before != after {
            return None;
        }
    }
    offset.filter(|delta| delta.iter().all(|v| v.is_finite()))
}

struct DragLayerCache {
    source: String,
    selected_ids: Vec<String>,
    size: (u32, u32),
    opacity: f32,
    /// Empty means the preview needs the full-raster fallback.
    runs: Vec<DragRun>,
    bytes: usize,
}

struct DragRun {
    selected: bool,
    cached: CachedSvg,
    bounds: Option<[i32; 4]>,
}

fn alpha_bounds(pixels: &[u8], size: (u32, u32)) -> Option<[i32; 4]> {
    let mut result: Option<[i32; 4]> = None;
    for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] == 0 {
            continue;
        }
        let x = (index % size.0 as usize) as i32;
        let y = (index / size.0 as usize) as i32;
        match &mut result {
            Some([left, top, right, bottom]) => {
                *left = (*left).min(x);
                *top = (*top).min(y);
                *right = (*right).max(x + 1);
                *bottom = (*bottom).max(y + 1);
            }
            None => result = Some([x, y, x + 1, y + 1]),
        }
    }
    result
}

fn bounds_are_separate(bounds: &[(bool, Option<[i32; 4]>)], offset: [f32; 2]) -> bool {
    for (index, (first_selected, first_bounds)) in bounds.iter().enumerate() {
        let Some(a) = first_bounds else { continue };
        let (ax, ay) = if *first_selected {
            (offset[0], offset[1])
        } else {
            (0.0, 0.0)
        };
        for (second_selected, second_bounds) in bounds.iter().skip(index + 1) {
            let Some(b) = second_bounds else { continue };
            let (bx, by) = if *second_selected {
                (offset[0], offset[1])
            } else {
                (0.0, 0.0)
            };
            // Include the sampling footprint at fractional zoom and drag offsets.
            if (a[0] as f32 + ax) < (b[2] as f32 + bx + 2.0)
                && (a[2] as f32 + ax + 2.0) > (b[0] as f32 + bx)
                && (a[1] as f32 + ay) < (b[3] as f32 + by + 2.0)
                && (a[3] as f32 + ay + 2.0) > (b[1] as f32 + by)
            {
                return false;
            }
        }
    }
    true
}

fn drag_runs_are_separate(runs: &[DragRun], offset: [f32; 2]) -> bool {
    let bounds = runs
        .iter()
        .map(|run| (run.selected, run.bounds))
        .collect::<Vec<_>>();
    bounds_are_separate(&bounds, offset)
}

/// CPU-only SVG result. The host can prepare this away from the AppKit/GPU owner.
pub struct PreparedPixelTiles {
    pub id: String,
    pub source: String,
    pub opacity: f32,
    pub size: (u32, u32),
    pub uploads: Vec<TileUpload>,
}

// Workspace uploads share immutable pixel storage with the retained raster cache.
// Other preparation paths keep their existing owned Vec payloads.
pub struct PreparedSvgLayer<P = Vec<u8>> {
    pub id: String,
    pub source: String,
    pub opacity: f32,
    pub size: (u32, u32),
    pub fully_contained: bool,
    pub pixels: P,
}

pub fn prepare_svg_layer(
    layer: &SvgLayer,
    width: u32,
    height: u32,
) -> Result<PreparedSvgLayer, String> {
    let raster = vector::rasterize_svg(&layer.source, width, height)?;
    let opacity = layer.effective_opacity();
    let mut pixels = raster.pixels;
    if opacity != 1.0 {
        for value in &mut pixels {
            *value = (f32::from(*value) * opacity).round() as u8;
        }
    }
    Ok(PreparedSvgLayer {
        id: layer.id.clone(),
        source: layer.source.clone(),
        opacity,
        size: (width, height),
        fully_contained: raster.fully_contained,
        pixels,
    })
}

/// Borrow strided rows directly; queue staging is managed by wgpu.
fn upload_text_patch_gpu(
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &frame_cache::CroppedFrame,
    bounds: [usize; 4],
) -> Result<usize, String> {
    let rows = frame_cache::patch_rows(frame, bounds)?;
    if rows.origin[0].saturating_add(rows.size[0]) > target.width()
        || rows.origin[1].saturating_add(rows.size[1]) > target.height()
    {
        return Err("Text patch exceeds GPU target".into());
    }
    let _timer = performance::time("text_overlap_patch_write_host");
    crate::gpu_metrics::write_texture!(
        queue,
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: rows.origin[0],
                y: rows.origin[1],
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        rows.pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(rows.stride),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: rows.size[0],
            height: rows.size[1],
            depth_or_array_layers: 1,
        },
    );
    let uploaded = rows.size[0] as usize * rows.size[1] as usize * 4;
    performance::count("text_overlap_patch_uploaded_bytes", uploaded as u64);
    performance::count(
        "text_overlap_patch_borrowed_span_bytes",
        rows.pixels.len() as u64,
    );
    Ok(uploaded)
}

/// Replace a tiled crop in an existing document texture without CPU materialization.
fn replace_tiled_text_gpu(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    image: &tiled_rgba::TiledRgba,
    origin: [u32; 2],
) -> Result<usize, String> {
    let (width, height) = image.dimensions();
    if !target
        .usage()
        .contains(wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT)
        || !matches!(
            target.format(),
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
        )
        || target.dimension() != wgpu::TextureDimension::D2
        || target.sample_count() != 1
        || origin[0]
            .checked_add(width)
            .is_none_or(|n| n > target.width())
        || origin[1]
            .checked_add(height)
            .is_none_or(|n| n > target.height())
    {
        return Err("Invalid tiled text replacement target".into());
    }
    let _timer = performance::time("text_tiled_replace_host");
    let view = target.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Clear replaced tiled text"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    // Submit the clear before staging replacement writes; the next render submit
    // flushes those writes after this command, including transparent tile pixels.
    queue.submit([encoder.finish()]);
    performance::count("text_tiled_full_gpu_clears", 1);
    let uploaded = image.upload_region(
        queue,
        target,
        tiled_rgba::Region {
            x: 0,
            y: 0,
            width,
            height,
        },
        origin,
    )?;
    performance::count("text_tiled_replace_uploaded_bytes", uploaded as u64);
    Ok(uploaded)
}

impl Renderer {
    /// Advances only after an acquired surface frame reaches the present API.
    pub fn presentation_serial(&self) -> u64 {
        self.presentation_serial
    }

    /// A transient acquisition failure did not present a frame. Hosts must wake
    /// again instead of treating Ok(()) as successful presentation.
    pub fn take_surface_retry(&mut self) -> bool {
        std::mem::take(&mut self.surface_retry_pending)
    }

    fn defer_surface_frame(&mut self, reason: wgpu::CurrentSurfaceTexture) {
        self.surface_retry_pending = true;
        let reason = match reason {
            wgpu::CurrentSurfaceTexture::Timeout => "surface_acquire_timeout",
            _ => "surface_acquire_occluded",
        };
        performance::count(reason, 1);
        if render_metrics_enabled() {
            eprintln!(
                "LumaPaint {reason} presentation_serial={}",
                self.presentation_serial
            );
        }
    }

    /// Capture a host event only when it schedules rendering. Diagnostic builds
    /// retain the marker through deferred frames; ordinary builds do no timing work.
    pub fn mark_input(&mut self, marker: (u64, std::time::Instant)) {
        if let Some(input) = self.input_latency.as_mut() {
            input.mark(marker);
        }
    }
    /// Log a pending input checkpoint without consuming its marker. No-op unless
    /// performance timing is enabled; this does not claim physical display time.
    pub fn input_checkpoint(&self, name: &'static str) {
        drop(
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage(name)),
        );
    }
    /// Existing textures can be updated in place on the render thread. Only an
    /// uncached multi-layer batch can accumulate several first-upload rasters.
    pub fn svg_worker_uploader(
        &self,
        layers: &[SvgLayer],
        size: (u32, u32),
    ) -> Option<frame_cache::SvgWorkerUploader> {
        (layers.len() > 1
            && u64::from(size.0) * u64::from(size.1) > SVG_COMPARISON_BUDGET as u64 / 4
            && layers
                .iter()
                .all(|layer| !self.svg_cache.contains_key(&layer.id)))
        .then(|| frame_cache::SvgWorkerUploader::new(&self.device, &self.queue))
    }

    fn install_worker_texture<P>(&mut self, texture: wgpu::Texture, layer: PreparedSvgLayer<P>) {
        let id = layer.id.clone();
        let cached = self.cached_svg_texture(texture, layer);
        if self
            .object_cache
            .get(&id)
            .is_some_and(|cache| cache.runs.iter().any(|run| run.object_id.is_some()))
        {
            self.object_cache.remove(&id);
        }
        self.svg_cache.insert(id, cached);
    }

    /// Install a generation-checked worker result. Independent text textures are retained
    /// across edits; unmodified frames keep their GPU resource and rectangle buffer.
    pub fn install_prepared_display(
        &mut self,
        document: &Document,
        prepared: frame_cache::PreparedDisplayLayer,
    ) -> Result<usize, String> {
        use frame_cache::PreparedDisplayLayer;
        let prepared = match prepared {
            PreparedDisplayLayer::Text(text) => text,
            PreparedDisplayLayer::Full(full) => {
                let bytes = full.pixels.len();
                if self
                    .object_cache
                    .get(&full.id)
                    .is_some_and(|cache| cache.runs.iter().any(|run| run.object_id.is_some()))
                {
                    self.object_cache.remove(&full.id);
                }
                self.install_prepared_svg(full)?;
                return Ok(bytes);
            }
            PreparedDisplayLayer::Rows(layer) => {
                let bytes = layer.pixels.bytes.len();
                let texture = upload_svg_rows(
                    &self.device,
                    &self.queue,
                    layer.size,
                    layer.pixels.origin,
                    layer.pixels.width,
                    &layer.pixels.bytes,
                )?;
                self.install_worker_texture(texture, layer);
                return Ok(bytes);
            }
            PreparedDisplayLayer::Texture(layer) => {
                if layer.pixels.device != self.device {
                    return Err("Prepared SVG belongs to a different device".into());
                }
                self.install_worker_texture(layer.pixels.texture.clone(), layer);
                return Ok(0);
            }
        };
        let limit = self.device.limits().max_texture_dimension_2d;
        if prepared.size.0 == 0
            || prepared.size.1 == 0
            || prepared.size.0 > limit
            || prepared.size.1 > limit
        {
            return Err("Invalid retained text layer dimensions".into());
        }
        let layer = document
            .svg_layers()
            .find(|layer| layer.id == prepared.id)
            .ok_or("Prepared text layer no longer exists")?;
        if layer.source != prepared.source
            || layer.effective_opacity() != prepared.opacity
            || document.dimensions() != prepared.size
            || document.has_layer_effects(&layer.id)
        {
            return Err("Prepared text layer is stale or incompatible".into());
        }
        if !prepared.independent
            && self.svg_cache.get(&layer.id).is_some_and(|cached| {
                cached.matches_source(document, layer)
                    && cached.opacity == prepared.opacity
                    && cached.size == prepared.size
            })
        {
            performance::count("text_overlap_gpu_install_noop", 1);
            return Ok(0);
        }
        if let Some(image) = &prepared.tiled {
            if let Some(patch) = &prepared.patch {
                if self.svg_cache.get(&layer.id).is_some_and(|cached| {
                    cached.source_identity.is_some()
                        && !cached.gpu_effects
                        && cached.source == patch.base_source
                        && cached.opacity == prepared.opacity
                        && cached.size == prepared.size
                }) {
                    let [left, top, right, bottom] = patch.bounds;
                    let origin = prepared.frames[0].frame.origin;
                    if left < origin.0 || top < origin.1 || right <= left || bottom <= top {
                        return Err("Invalid tiled text patch".into());
                    }
                    let region = tiled_rgba::Region {
                        x: (left - origin.0) as u32,
                        y: (top - origin.1) as u32,
                        width: (right - left) as u32,
                        height: (bottom - top) as u32,
                    };
                    let cached = self.svg_cache.get_mut(&layer.id).unwrap();
                    let uploaded = image.upload_region(
                        &self.queue,
                        &cached._texture,
                        region,
                        [left as u32, top as u32],
                    )?;
                    cached.source = prepared.source;
                    cached.source_identity =
                        Some(object_cache_state::SourceIdentity::capture(document, layer));
                    cached.comparison_pixels = Default::default();
                    self.object_cache.remove(&layer.id);
                    performance::count("text_tiled_patch_uploaded_bytes", uploaded as u64);
                    return Ok(uploaded);
                }
            }
            let origin = prepared.frames[0].frame.origin;
            let (image_width, image_height) = image.dimensions();
            if origin
                .0
                .checked_add(image_width as usize)
                .is_none_or(|n| n > prepared.size.0 as usize)
                || origin
                    .1
                    .checked_add(image_height as usize)
                    .is_none_or(|n| n > prepared.size.1 as usize)
            {
                return Err("Invalid tiled text crop bounds".into());
            }
            let mut cached = self
                .svg_cache
                .remove(&layer.id)
                .filter(|cached| cached.size == prepared.size)
                .unwrap_or_else(|| {
                    performance::count("text_tiled_gpu_target_creations", 1);
                    let texture = crate::gpu_metrics::create_texture!(
                        self.device,
                        &wgpu::TextureDescriptor {
                            texture_binding_view_dimension: None,
                            label: Some("Retained tiled text target"),
                            size: wgpu::Extent3d {
                                width: prepared.size.0,
                                height: prepared.size.1,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8UnormSrgb,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::COPY_DST
                                | wgpu::TextureUsages::COPY_SRC
                                | wgpu::TextureUsages::RENDER_ATTACHMENT,
                            view_formats: &[],
                        }
                    );
                    self.cached_svg_texture(
                        texture,
                        PreparedSvgLayer {
                            id: layer.id.clone(),
                            source: String::new(),
                            opacity: prepared.opacity,
                            size: prepared.size,
                            fully_contained: true,
                            pixels: Vec::<u8>::new(),
                        },
                    )
                });
            let uploaded = replace_tiled_text_gpu(
                &self.device,
                &self.queue,
                &cached._texture,
                image,
                [origin.0 as u32, origin.1 as u32],
            )?;
            cached.source = prepared.source;
            cached.source_identity =
                Some(object_cache_state::SourceIdentity::capture(document, layer));
            cached.opacity = prepared.opacity;
            cached.fully_contained = true;
            cached.gpu_effects = false;
            cached.comparison_pixels = Default::default();
            self.object_cache.remove(&layer.id);
            self.svg_cache.insert(layer.id.clone(), cached);
            return Ok(uploaded);
        }
        if !prepared.independent {
            if let Some(patch) = &prepared.patch {
                if self.svg_cache.get(&layer.id).is_some_and(|cached| {
                    cached.source_identity.is_some()
                        && !cached.gpu_effects
                        && cached.source == patch.base_source
                        && cached.opacity == prepared.opacity
                        && cached.size == prepared.size
                }) {
                    let cached = self.svg_cache.get_mut(&layer.id).unwrap();
                    let uploaded = upload_text_patch_gpu(
                        &self.queue,
                        &cached._texture,
                        &prepared.frames[0].frame,
                        patch.bounds,
                    )?;
                    cached.source = prepared.source;
                    cached.source_identity =
                        Some(object_cache_state::SourceIdentity::capture(document, layer));
                    cached.comparison_pixels = Default::default();
                    self.object_cache.remove(&layer.id);
                    return Ok(uploaded);
                }
                performance::count("fallback.text_overlap_patch_base_mismatch", 1);
            }
        }
        let frame_bytes: usize = prepared
            .frames
            .iter()
            .map(|frame| frame.frame.pixels.len())
            .sum();
        let bytes =
            frame_bytes.saturating_add(prepared.size.0 as usize * prepared.size.1 as usize * 4);
        let other_bytes: usize = self
            .object_cache
            .iter()
            .filter(|(id, _)| **id != layer.id)
            .map(|(_, cache)| cache.bytes)
            .sum();
        let retain_frames =
            prepared.independent && bytes <= (64usize * 1024 * 1024).saturating_sub(other_bytes);
        if prepared.independent && !retain_frames {
            performance::count("fallback.retained_text_gpu_budget", 1);
        }
        for frame in &prepared.frames {
            let width = frame.frame.width;
            if width == 0 {
                return Err("Invalid retained text dimensions".into());
            }
            let height = frame.frame.pixels.len() / (width * 4);
            let limit = self.device.limits().max_texture_dimension_2d as usize;
            if width == 0 || height == 0 || width > limit || height > limit {
                return Err("Invalid retained text dimensions".into());
            }
        }
        let previous = self.object_cache.remove(&layer.id);
        let partial_plan = previous
            .as_ref()
            .filter(|cache| {
                prepared.independent
                    && cache.document_size == prepared.size
                    && cache.opacity == prepared.opacity
                    && !cache.runs.is_empty()
                    && cache.runs.iter().all(|run| run.object_id.is_some())
                    && self.svg_cache.get(&layer.id).is_some_and(|composite| {
                        composite.size == prepared.size
                            && composite
                                ._texture
                                .usage()
                                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
                    })
            })
            .map(|cache| {
                text_copy_plan::plan(
                    cache.runs.iter().map(|run| text_copy_plan::Key {
                        id: run.object_id.as_deref().unwrap(),
                        source: &run.cached.source,
                        rectangle: run.rectangle,
                    }),
                    prepared.frames.iter().map(|frame| text_copy_plan::Key {
                        id: &frame.id,
                        source: &frame.source,
                        rectangle: [
                            frame.frame.origin.0 as f32,
                            frame.frame.origin.1 as f32,
                            frame.frame.width as f32,
                            (frame.frame.pixels.len() / (frame.frame.width * 4)) as f32,
                        ],
                    }),
                )
            });
        let mut old_runs: HashMap<String, ObjectRun> = previous
            .into_iter()
            .filter(|cache| cache.document_size == prepared.size)
            .flat_map(|cache| cache.runs)
            .filter_map(|run| run.object_id.clone().map(|id| (id, run)))
            .collect();
        let selected_ids = layer_selected_ids(document, layer);
        let mut runs = Vec::with_capacity(prepared.frames.len());
        let mut uploaded = 0;
        for frame in prepared.frames {
            let height = frame.frame.pixels.len() / (frame.frame.width * 4);
            let rectangle = [
                frame.frame.origin.0 as f32,
                frame.frame.origin.1 as f32,
                frame.frame.width as f32,
                height as f32,
            ];
            let selected = selected_ids.contains(&frame.id);
            if let Some(mut old) = old_runs.remove(&frame.id).filter(|run| {
                run.cached.source == frame.source
                    && run.rectangle == rectangle
                    && run.cached.opacity == prepared.opacity
            }) {
                old.selected = selected;
                crate::performance::count("retained_text_gpu_reuses", 1);
                runs.push(old);
                continue;
            }
            uploaded += frame.frame.pixels.len();
            let cached = self.make_cached_svg(PreparedSvgLayer {
                id: layer.id.clone(),
                source: frame.source,
                opacity: prepared.opacity,
                size: (frame.frame.width as u32, height as u32),
                fully_contained: true,
                pixels: frame.frame.pixels.clone(),
            })?;
            let buffer = crate::gpu_metrics::create_buffer_init!(
                self.device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("Retained text bounds"),
                    contents: bytemuck::cast_slice(&rectangle),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                }
            );
            let geometry = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Retained text geometry"),
                layout: &self.object_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            runs.push(ObjectRun {
                object_id: Some(frame.id),
                selected,
                cached,
                geometry,
                geometry_buffer: buffer,
                rectangle,
            });
        }
        let mut composite = self
            .svg_cache
            .remove(&layer.id)
            .filter(|cached| {
                cached.size == prepared.size
                    && cached
                        ._texture
                        .usage()
                        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            })
            .unwrap_or_else(|| {
                performance::count("retained_text_gpu_composite_allocations", 1);
                let texture = crate::gpu_metrics::create_texture!(
                    self.device,
                    &wgpu::TextureDescriptor {
                        texture_binding_view_dimension: None,
                        label: Some("Retained text GPU composite"),
                        size: wgpu::Extent3d {
                            width: prepared.size.0,
                            height: prepared.size.1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8UnormSrgb,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_DST
                            | wgpu::TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[],
                    }
                );
                self.cached_svg_texture(
                    texture,
                    PreparedSvgLayer {
                        id: layer.id.clone(),
                        source: String::new(),
                        opacity: 1.0,
                        size: prepared.size,
                        fully_contained: true,
                        pixels: Vec::<u8>::new(),
                    },
                )
            });
        update_retained_text_gpu(
            &self.device,
            &self.queue,
            &composite._texture,
            runs.iter().map(|run| (&run.cached._texture, run.rectangle)),
            partial_plan.as_ref(),
            &mut self.text_clear_buffer,
        );
        if prepared.independent {
            composite.source.clear();
        } else {
            composite.source = prepared.source.clone();
        }
        composite.source_identity =
            Some(object_cache_state::SourceIdentity::capture(document, layer));
        composite.comparison_pixels = Default::default();
        composite.gpu_effects = false;
        composite.opacity = prepared.opacity;
        composite.fully_contained = true;
        self.svg_cache.insert(layer.id.clone(), composite);
        if retain_frames {
            self.object_cache.insert(
                layer.id.clone(),
                ObjectLayerCache {
                    state: object_cache_state::ObjectCacheState::new(document, layer, true),
                    objects: layer.vector_objects.clone(),
                    source: prepared.source,
                    selected_ids,
                    opacity: prepared.opacity,
                    document_size: prepared.size,
                    runs,
                    bytes,
                    upload_bytes: uploaded,
                },
            );
        }
        Ok(uploaded)
    }

    /// Opt-in tile paint preview. The host must only install a tile document
    /// matching the current v1 document and clear it when that source changes.
    pub fn install_tiled_preview(&mut self, tiles: &TiledRasterDocument) -> Result<(), String> {
        self.install_tiled_preview_at_scale(tiles, tiles.dimensions(), 1)
    }

    /// Install a temporary tile preview sampled at 1x or 2x while retaining
    /// the source document's logical dimensions and pointer coordinates.
    pub fn install_tiled_preview_at_scale(
        &mut self,
        tiles: &TiledRasterDocument,
        document_dimensions: (u32, u32),
        scale: u32,
    ) -> Result<(), String> {
        self.install_tiled_preview_uploads_at_scale(
            tiles.dimensions(),
            document_dimensions,
            scale,
            &tiles.prepare_full_uploads(),
        )
    }

    /// Accept already-composited tile pixels so the host can prepare them off the UI thread.
    pub fn install_tiled_preview_uploads_at_scale(
        &mut self,
        tile_dimensions: (u32, u32),
        document_dimensions: (u32, u32),
        scale: u32,
        uploads: &[TileUpload],
    ) -> Result<(), String> {
        self.install_tiled_preview_upload_source(
            tile_dimensions,
            document_dimensions,
            scale,
            TileUploadSource::Raw(uploads),
        )
    }

    /// Install a worker-validated batch without repeating per-tile checks on
    /// the UI thread.
    pub fn install_tiled_preview_batch_at_scale(
        &mut self,
        document_dimensions: (u32, u32),
        scale: u32,
        batch: &ValidatedTileUploads,
    ) -> Result<(), String> {
        self.install_tiled_preview_upload_source(
            batch.dimensions,
            document_dimensions,
            scale,
            TileUploadSource::Validated(batch),
        )
    }

    fn install_tiled_preview_upload_source(
        &mut self,
        tile_dimensions: (u32, u32),
        document_dimensions: (u32, u32),
        scale: u32,
        uploads: TileUploadSource<'_>,
    ) -> Result<(), String> {
        self.paint_cache_installed = false;
        if !(1..=2).contains(&scale)
            || document_dimensions.0.checked_mul(scale) != Some(tile_dimensions.0)
            || document_dimensions.1.checked_mul(scale) != Some(tile_dimensions.1)
        {
            return Err("Tile preview dimensions do not match the document scale".into());
        }
        let (width, height) = tile_dimensions;
        let texture = TileTexture::new(&self.device, &self.queue, width, height)?;
        match uploads {
            TileUploadSource::Raw(uploads) => texture.upload(&self.queue, uploads)?,
            TileUploadSource::Validated(batch) => texture.upload_validated(&self.queue, batch)?,
        }
        let view = texture.texture().create_view(&Default::default());
        let make_bind_group = |sampler: &wgpu::Sampler| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Tile paint preview"),
                layout: &self.svg_bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        self.tile_preview = Some(TileGpuPreview {
            texture: PreviewTileTexture::Encoded(texture),
            document_dimensions,
            linear_bind_group: make_bind_group(&self.svg_sampler),
            visible: true,
        });
        Ok(())
    }

    /// Install premultiplied extended-linear pixels into the float compositing
    /// path. The host must also select a wide-gamut presentation transform.
    pub fn install_extended_tiled_preview(
        &mut self,
        dimensions: (u32, u32),
        uploads: &[extended_tile::LinearTileUpload],
    ) -> Result<(), String> {
        if self.composite_format != wgpu::TextureFormat::Rgba16Float {
            return Err("Extended tiles require a floating-point compositing target".into());
        }
        let texture = extended_tile::ExtendedTileTexture::new(
            &self.device,
            &self.queue,
            dimensions.0,
            dimensions.1,
        )?;
        texture.upload(&self.queue, uploads)?;
        let view = texture.texture().create_view(&Default::default());
        let make_group = |sampler: &wgpu::Sampler| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Extended linear tile preview"),
                layout: &self.svg_bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let linear_bind_group = make_group(&self.svg_sampler);
        self.paint_cache_installed = false;
        self.tile_preview = Some(TileGpuPreview {
            texture: PreviewTileTexture::Extended(texture),
            document_dimensions: dimensions,
            linear_bind_group,
            visible: true,
        });
        Ok(())
    }

    pub fn supports_wide_presentation(&self) -> bool {
        self.wide_presentation
    }

    pub fn update_tiled_preview(
        &mut self,
        tiles: &TiledRasterDocument,
        invalidation: &TileInvalidation,
    ) -> Result<(), String> {
        self.update_tiled_preview_uploads(tiles.dimensions(), &tiles.prepare_uploads(invalidation)?)
    }

    /// Upload only pixels prepared for the changed tiles on a worker thread.
    pub fn update_tiled_preview_uploads(
        &mut self,
        tile_dimensions: (u32, u32),
        uploads: &[TileUpload],
    ) -> Result<(), String> {
        self.paint_cache_installed = false;
        let preview = self
            .tile_preview
            .as_ref()
            .ok_or("No tile preview installed")?;
        let PreviewTileTexture::Encoded(texture) = &preview.texture else {
            return Err("Encoded updates cannot target an extended tile preview".into());
        };
        if tile_dimensions != (texture.width, texture.height) {
            return Err("Tile preview dimensions changed".into());
        }
        texture.upload(&self.queue, uploads)
    }

    pub fn update_tiled_preview_batch(
        &mut self,
        batch: &ValidatedTileUploads,
    ) -> Result<(), String> {
        self.paint_cache_installed = false;
        let preview = self
            .tile_preview
            .as_ref()
            .ok_or("No tile preview installed")?;
        let PreviewTileTexture::Encoded(texture) = &preview.texture else {
            return Err("Encoded updates cannot target an extended tile preview".into());
        };
        texture.upload_validated(&self.queue, batch)
    }

    pub fn clear_tiled_preview(&mut self) {
        self.tile_preview = None;
        self.paint_cache_installed = false;
    }

    /// Keep uploaded tile data while the active stroke uses the v1 brush path.
    pub fn set_tiled_preview_visible(&mut self, visible: bool) {
        if let Some(preview) = &mut self.tile_preview {
            preview.visible = visible;
        }
    }

    /// Both frame retention and worker scheduling use the same readiness predicate.
    pub fn svg_layers_ready(&self, document: &Document, viewport: Viewport) -> bool {
        self.missing_svg_layer_refs(document, viewport)
            .next()
            .is_none()
    }

    fn missing_svg_layer_refs<'a>(
        &'a self,
        document: &'a Document,
        viewport: Viewport,
    ) -> impl Iterator<Item = &'a lumapaint_core::document::SvgLayer> + 'a {
        #[cfg(not(feature = "skia"))]
        let _ = viewport;
        let size = document.dimensions();
        document.visible_svg_layers().filter(move |layer| {
            if self.outline_view
                || self
                    .glyph_display
                    .as_ref()
                    .is_some_and(|display| display.ready(layer))
            {
                return false;
            }
            #[cfg(feature = "skia")]
            if self
                .native_geometry
                .ready_for_document(document, layer, viewport)
            {
                return false;
            }
            !self
                .object_cache
                .get(&layer.id)
                .is_some_and(|cached| cached.ready(document, layer))
                && !self.svg_cache.get(&layer.id).is_some_and(|cached| {
                    cached.matches_source(document, layer)
                        && cached.opacity == layer.effective_opacity()
                        && cached.size == size
                })
        })
    }

    /// Clone only the layers that need to be sent to the CPU worker.
    pub fn missing_svg_layers(
        &self,
        document: &Document,
        viewport: Viewport,
    ) -> Vec<lumapaint_core::document::SvgLayer> {
        self.missing_svg_layer_refs(document, viewport)
            .map(|layer| {
                performance::count("host.svg_worker_layer_snapshots", 1);
                performance::count(
                    "host.svg_worker_source_snapshot_bytes",
                    layer.source.len() as u64,
                );
                layer.clone()
            })
            .collect()
    }

    /// Completion checks need layer IDs, never another source/object snapshot.
    pub fn missing_svg_layer_ids<'a>(
        &'a self,
        document: &'a Document,
        viewport: Viewport,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.missing_svg_layer_refs(document, viewport)
            .map(|layer| {
                performance::count("host.svg_worker_id_only_checks", 1);
                performance::count(
                    "host.svg_worker_id_check_source_bytes_avoided",
                    layer.source.len() as u64,
                );
                layer.id.as_str()
            })
    }

    /// Upload changed raster tiles directly into the layer's retained texture.
    /// No full-frame comparison, staging copy or WebView transfer is involved.
    pub fn install_pixel_tiles(&mut self, prepared: PreparedPixelTiles) -> Result<(), String> {
        let bytes = vector::document_rgba_len(prepared.size.0, prepared.size.1)?;
        let limit = self.device.limits().max_texture_dimension_2d;
        if prepared.size.0 == 0
            || prepared.size.1 == 0
            || prepared.size.0 > limit
            || prepared.size.1 > limit
        {
            return Err("Invalid pixel layer dimensions".into());
        }
        let writes = ValidatedTileUploads::new(prepared.size, prepared.uploads)?;
        if !prepared.opacity.is_finite() || !(0.0..=1.0).contains(&prepared.opacity) {
            return Err("Invalid pixel layer opacity".into());
        }
        let reusable = self.svg_cache.get(&prepared.id).is_some_and(|cached| {
            cached.size == prepared.size
                && cached.opacity == prepared.opacity
                && cached.source == prepared.source
        });
        if !reusable {
            let empty = PreparedSvgLayer {
                id: prepared.id.clone(),
                source: prepared.source.clone(),
                opacity: prepared.opacity,
                size: prepared.size,
                fully_contained: true,
                pixels: vec![0; bytes],
            };
            let cached = self.make_cached_svg(empty)?;
            self.svg_cache.insert(prepared.id.clone(), cached);
        }
        let cached = self
            .svg_cache
            .get_mut(&prepared.id)
            .ok_or("Missing pixel layer texture")?;
        upload_pixel_tiles(&self.queue, &cached._texture, writes, prepared.opacity);
        cached.source = prepared.source;
        cached.opacity = prepared.opacity;
        cached.fully_contained = true;
        cached.comparison_pixels = Default::default();
        Ok(())
    }

    /// GPU-only half of SVG preparation. The host checks the document generation
    /// before installing a result produced by a worker.
    pub fn install_prepared_svg(&mut self, prepared: PreparedSvgLayer) -> Result<(), String> {
        let id = prepared.id.clone();
        let expected = u64::from(prepared.size.0) * u64::from(prepared.size.1) * 4;
        if prepared.size.0 == 0 || prepared.size.1 == 0 || expected != prepared.pixels.len() as u64
        {
            return Err("Invalid prepared SVG pixels".into());
        }
        let retained: usize = self
            .svg_cache
            .iter()
            .filter(|(key, _)| **key != id)
            .map(|(_, entry)| entry.comparison_pixels.len())
            .sum();
        let keep = prepared.pixels.len() <= SVG_COMPARISON_BUDGET.saturating_sub(retained);
        if let Some(cached) = self
            .svg_cache
            .get_mut(&id)
            .filter(|entry| entry.size == prepared.size)
        {
            let stride = prepared.size.0 as usize * 4;
            let rect = changed_svg_rect(&cached.comparison_pixels, &prepared.pixels, stride);
            upload_svg_rect(
                &self.queue,
                &cached._texture,
                &prepared.pixels,
                stride,
                rect,
            );
            if render_metrics_enabled() {
                eprintln!(
                    "SVG upload: {} / {} bytes",
                    rect.map_or(0, |[_, _, w, h]| w * h * 4),
                    prepared.pixels.len()
                );
            }
            cached.source_identity = None;
            cached.source = prepared.source;
            cached.opacity = prepared.opacity;
            cached.fully_contained = prepared.fully_contained;
            cached.comparison_pixels = if keep {
                prepared.pixels.into()
            } else {
                Default::default()
            };
            return Ok(());
        }
        let cached = self.make_cached_svg_retaining_pixels(prepared, keep)?;
        self.svg_cache.insert(id, cached);
        Ok(())
    }

    fn update_workspace_images(
        &mut self,
        previous: Vec<CachedSvg>,
        prepared: Vec<workspace::WorkspaceImage>,
    ) -> Result<Vec<CachedSvg>, String> {
        let mut previous: std::collections::HashMap<_, _> = previous
            .into_iter()
            .map(|image| (image.source.clone(), image))
            .collect();
        prepared
            .into_iter()
            .map(|item| {
                let mut image = item.image;
                if let Some(texture) = item.texture {
                    return Ok(self.cached_svg_texture(texture, image));
                }
                if item.effect.is_none() && image.pixels.is_empty() {
                    return previous
                        .remove(&image.source)
                        .filter(|old| old.size == image.size)
                        .ok_or_else(|| "Missing retained workspace texture".into());
                }
                if let Some((effects, revision, mapping)) = item.effect {
                    if let Some(display) = &mut self.effects_display {
                        let old_texture = previous.get(&image.source).map(|old| &old._texture);
                        if let Some(texture) = display.render(
                            &self.device,
                            &self.queue,
                            effects_display::Request {
                                mapping: Some(mapping),
                                pixels: &image.pixels,
                                size: image.size,
                                revision,
                                effects: &effects,
                                opacity: image.opacity,
                                previous: old_texture,
                            },
                        ) {
                            let mut cached = self.cached_svg_texture(texture, image);
                            cached.gpu_effects = true;
                            return Ok(cached);
                        }
                    }
                    // Unsupported dimensions/configuration keep the portable CPU path.
                    workspace::apply_cpu_fallback(&mut image, &effects, mapping);
                    // GPU output has no CPU comparison payload. A fallback needs a full
                    // upload so pixels from the previous adjustment cannot remain.
                    previous.remove(&image.source);
                }
                if let Some(mut cached) = previous.remove(&image.source).filter(|old| {
                    old.size == image.size && (old.gpu_effects || !old.comparison_pixels.is_empty())
                }) {
                    if image.pixels.is_empty() {
                        return Ok(cached);
                    }
                    let stride = image.size.0 as usize * 4;
                    let dirty = if cached.gpu_effects {
                        Some([0, 0, image.size.0 as usize, image.size.1 as usize])
                    } else {
                        changed_svg_rect(&cached.comparison_pixels, &image.pixels, stride)
                    };
                    cached.gpu_effects = false;
                    upload_svg_rect(&self.queue, &cached._texture, &image.pixels, stride, dirty);
                    cached.comparison_pixels = image.pixels;
                    cached.opacity = image.opacity;
                    Ok(cached)
                } else {
                    self.make_cached_svg_shared_pixels(image, true)
                }
            })
            .collect()
    }

    fn make_cached_svg(&self, prepared: PreparedSvgLayer) -> Result<CachedSvg, String> {
        self.make_cached_svg_retaining_pixels(prepared, false)
    }

    // Upload by borrow, then move the original allocation into the comparison cache.
    fn make_cached_svg_retaining_pixels(
        &self,
        prepared: PreparedSvgLayer,
        retain_pixels: bool,
    ) -> Result<CachedSvg, String> {
        self.make_cached_svg_shared_pixels(
            PreparedSvgLayer {
                id: prepared.id,
                source: prepared.source,
                opacity: prepared.opacity,
                size: prepared.size,
                fully_contained: prepared.fully_contained,
                pixels: std::sync::Arc::new(prepared.pixels),
            },
            retain_pixels,
        )
    }

    fn make_cached_svg_shared_pixels(
        &self,
        mut prepared: PreparedSvgLayer<std::sync::Arc<Vec<u8>>>,
        retain_pixels: bool,
    ) -> Result<CachedSvg, String> {
        let (width, height) = prepared.size;
        let expected = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or("Invalid prepared SVG dimensions")?;
        if width == 0
            || height == 0
            || width > self.device.limits().max_texture_dimension_2d
            || height > self.device.limits().max_texture_dimension_2d
            || prepared.pixels.len() != expected
        {
            return Err("Invalid prepared SVG pixels".into());
        }
        let _timer = performance::time("svg_texture_create_upload_host");
        performance::count("svg_texture_creations", 1);
        performance::count("svg_uploaded_bytes", prepared.pixels.len() as u64);
        let texture = crate::gpu_metrics::create_texture_with_data!(
            self.device,
            &self.queue,
            &svg_texture_descriptor(width, height),
            wgpu::util::TextureDataOrder::LayerMajor,
            &prepared.pixels,
        );
        let pixels = if retain_pixels {
            std::mem::take(&mut prepared.pixels)
        } else {
            Default::default()
        };
        let mut cached = self.cached_svg_texture(texture, prepared);
        cached.comparison_pixels = pixels;
        Ok(cached)
    }

    fn cached_svg_texture<P>(
        &self,
        texture: wgpu::Texture,
        prepared: PreparedSvgLayer<P>,
    ) -> CachedSvg {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            swizzle: wgpu::TextureComponentSwizzle::default(),
            format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
            ..Default::default()
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SVG layer"),
            layout: &self.svg_bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.svg_sampler),
                },
            ],
        });
        CachedSvg {
            _capacity_lease: gpu_metrics::CachedTextureLease::new(&texture),
            source_identity: None,
            gpu_effects: false,
            comparison_pixels: Default::default(),
            fully_contained: prepared.fully_contained,
            source: prepared.source,
            opacity: prepared.opacity,
            size: prepared.size,
            _texture: texture,
            bind_group,
        }
    }

    fn prepare_object_cache(
        &self,
        document: &Document,
        layer: &SvgLayer,
        shared_only: bool,
    ) -> Result<ObjectLayerCache, String> {
        self.prepare_object_cache_at_density(document, layer, shared_only, 1.)
    }

    fn prepare_object_cache_at_density(
        &self,
        document: &Document,
        layer: &SvgLayer,
        shared_only: bool,
        density: f32,
    ) -> Result<ObjectLayerCache, String> {
        let document_size = document.dimensions();
        let size = (
            (document_size.0 as f32 * density) as u32,
            (document_size.1 as f32 * density) as u32,
        );
        let selected_ids = layer_selected_ids(document, layer);
        let has_selection = layer
            .vector_objects
            .iter()
            .any(|object| selected_ids.contains(&object.id));
        let runs = if has_selection && !document.vector_layer_moves_as_unit(layer) {
            document
                .vector_drag_runs(layer)
                .ok_or("Dependent layer requires full compositing")?
        } else {
            vec![(has_selection, layer.clone())]
        };
        if runs.len() > 64 {
            return Err("Too many object runs".into());
        }
        let in_use: usize = self
            .object_cache
            .values()
            .map(|cache| cache.bytes)
            .sum::<usize>()
            + self
                .pixel_drag_cache
                .as_ref()
                .map_or(0, |cache| cache.image.bytes);
        let mut bytes = 0;
        let mut upload_bytes = 0;
        let mut prepared = Vec::new();
        for (selected, run) in runs {
            let opacity = run.effective_opacity();
            #[cfg(all(feature = "skia", target_os = "macos"))]
            let shared = vector::rasterize_svg_object_shared(
                &self.device,
                &self.queue,
                &run.source,
                size,
                opacity,
            );
            #[cfg(not(all(feature = "skia", target_os = "macos")))]
            let shared: Option<(wgpu::Texture, [f32; 4])> = None;
            let (cached, rect, allocation, uploaded) = if let Some((texture, rect)) = shared {
                let allocation = rect[2] as usize * rect[3] as usize * 4;
                let cached = self.cached_svg_texture(
                    texture,
                    PreparedSvgLayer {
                        id: run.id,
                        source: String::new(),
                        opacity,
                        size: (rect[2] as u32, rect[3] as u32),
                        pixels: Vec::<u8>::new(),
                        fully_contained: true,
                    },
                );
                (cached, rect, allocation, 0)
            } else {
                if shared_only {
                    return Err("SVG requires the compatibility raster worker".into());
                }
                let (mut pixels, rect) = vector::rasterize_svg_object(&run.source, size)?;
                let allocation = pixels.len();
                if opacity != 1.0 {
                    for value in &mut pixels {
                        *value = (*value as f32 * opacity).round() as u8;
                    }
                }
                let cached = self.make_cached_svg(PreparedSvgLayer {
                    id: run.id,
                    source: String::new(),
                    opacity,
                    size: (rect[2] as u32, rect[3] as u32),
                    pixels,
                    fully_contained: true,
                })?;
                (cached, rect, allocation, allocation)
            };
            let rect = rect.map(|v| v / density);
            bytes += allocation;
            upload_bytes += uploaded;
            if bytes + in_use > 64 * 1024 * 1024 {
                return Err("Object cache budget exceeded".into());
            }
            let buffer = crate::gpu_metrics::create_buffer_init!(
                self.device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("Object bounds"),
                    contents: bytemuck::cast_slice(&rect),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                }
            );
            let geometry = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Object bounds"),
                layout: &self.object_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            prepared.push(ObjectRun {
                object_id: None,
                selected,
                cached,
                geometry,
                geometry_buffer: buffer,
                rectangle: rect,
            });
        }
        Ok(ObjectLayerCache {
            state: object_cache_state::ObjectCacheState::new(document, layer, true),
            objects: layer.vector_objects.clone(),
            source: layer.source.clone(),
            selected_ids,
            opacity: layer.effective_opacity(),
            document_size,
            runs: prepared,
            bytes,
            upload_bytes,
        })
    }

    fn prepare_drag_cache(
        &self,
        document: &Document,
        layer: &SvgLayer,
        size: (u32, u32),
    ) -> Result<Option<DragLayerCache>, String> {
        let Some(runs) = document.vector_drag_runs(layer) else {
            return Ok(None);
        };
        let unsupported = || DragLayerCache {
            source: layer.source.clone(),
            selected_ids: document.selected_vector_ids().to_vec(),
            size,
            opacity: layer.effective_opacity(),
            runs: Vec::new(),
            bytes: 0,
        };
        const MAX_DRAG_RUNS: usize = 8;
        const MAX_DRAG_CACHE_BYTES: usize = 64 * 1024 * 1024;
        let estimated_bytes = (size.0 as usize)
            .checked_mul(size.1 as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| bytes.checked_mul(runs.len()));
        let in_use: usize = self.drag_cache.values().map(|cache| cache.bytes).sum();
        if runs.len() > MAX_DRAG_RUNS
            || estimated_bytes
                .is_none_or(|bytes| bytes > MAX_DRAG_CACHE_BYTES.saturating_sub(in_use))
        {
            return Ok(Some(unsupported()));
        }
        let mut prepared = Vec::with_capacity(runs.len());
        for (selected, run) in &runs {
            let raster = prepare_svg_layer(run, size.0, size.1)?;
            if *selected && !raster.fully_contained {
                return Ok(Some(unsupported()));
            }
            prepared.push((*selected, raster));
        }
        let runs = prepared
            .into_iter()
            .map(|(selected, raster)| {
                let bounds = alpha_bounds(&raster.pixels, size);
                self.make_cached_svg(raster).map(|cached| DragRun {
                    selected,
                    cached,
                    bounds,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(DragLayerCache {
            source: layer.source.clone(),
            selected_ids: document.selected_vector_ids().to_vec(),
            size,
            opacity: layer.effective_opacity(),
            runs,
            bytes: estimated_bytes.unwrap_or(0),
        }))
    }

    pub async fn new(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        viewport: Viewport,
    ) -> Result<Self, String> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                apply_limit_buckets: false,
                force_fallback_adapter: false,
            })
            .await
            .map_err(|e| e.to_string())?;
        let info = adapter.get_info();
        let (brush_format, brush_features) = brush_format_for_adapter(&adapter);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                default_queue: wgpu::QueueDescriptor::default(),
                label: Some("LumaPaint preview device"),
                #[cfg(target_os = "ios")]
                required_limits: wgpu::Limits {
                    // The Metal simulator supports 15 varyings; wgpu defaults to 16.
                    max_inter_stage_shader_variables: adapter
                        .limits()
                        .max_inter_stage_shader_variables
                        .min(wgpu::Limits::default().max_inter_stage_shader_variables),
                    ..Default::default()
                },
                required_features: brush_features
                    | if performance::enabled() {
                        adapter.features() & wgpu::Features::TIMESTAMP_QUERY
                    } else {
                        wgpu::Features::empty()
                    },
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        let effects_display = effects_display::EffectsDisplay::new(&device, &queue).await;
        let capabilities = surface.get_capabilities(&adapter);
        let device_error = Arc::new(Mutex::new(None));
        let errors = Arc::clone(&device_error);
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            if let Ok(mut slot) = errors.lock() {
                *slot = Some(error.to_string());
            }
        }));
        let errors = Arc::clone(&device_error);
        device.set_device_lost_callback(move |reason, message| {
            if let Ok(mut slot) = errors.lock() {
                *slot = Some(format!("GPU device lost ({reason:?}): {message}"));
            }
        });
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::has_srgb_suffix)
            .ok_or("No sRGB surface format available")?;
        let mut config = surface
            .get_default_config(&adapter, viewport.width, viewport.height)
            .ok_or("No compatible surface configuration")?;
        config.format = format;
        #[cfg(target_os = "macos")]
        {
            config.color_space = wgpu::SurfaceColorSpace::Srgb;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        // Diagnostic comparison only: retain FIFO display synchronization.
        // wgpu clamps the requested latency to the backend's supported range.
        if performance::enabled() {
            if let Some(latency) = std::env::var("LUMAPAINT_SURFACE_FRAME_LATENCY")
                .ok()
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|value| matches!(value, 1 | 2))
            {
                config.desired_maximum_frame_latency = latency;
            }
            eprintln!(
                "lumapaint-surface-config present_mode=Fifo desired_maximum_frame_latency={}",
                config.desired_maximum_frame_latency
            );
        }
        let surface_format = format;
        let float_support = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float);
        let format = if float_support
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
            && float_support.flags.contains(
                wgpu::TextureFormatFeatureFlags::BLENDABLE
                    | wgpu::TextureFormatFeatureFlags::FILTERABLE,
            ) {
            wgpu::TextureFormat::Rgba16Float
        } else {
            surface_format
        };
        let wide_presentation = cfg!(target_os = "macos")
            && format == wgpu::TextureFormat::Rgba16Float
            && capabilities
                .color_spaces(surface_format)
                .contains(wgpu::SurfaceColorSpaces::DISPLAY_P3);
        if wide_presentation {
            config.color_space = wgpu::SurfaceColorSpace::DisplayP3;
        }
        let validation_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shared viewport layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Canvas layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let frame_overlay_pipeline = if wide_presentation {
            frame_overlay::pipeline_with_source(
                &device,
                &layout,
                surface_format,
                include_str!("frame_overlay_p3.wgsl"),
            )
        } else {
            frame_overlay::pipeline(&device, &layout, surface_format)
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU preview pattern"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("natural_media.wgsl"),
                    "\n",
                    include_str!("preview.wgsl")
                )
                .into(),
            ),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("LumaPaint preview pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let selection_layout = create_selection_layout(&device);
        let paint_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Selected paint layout"),
            bind_group_layouts: &[Some(&bind_layout), Some(&selection_layout)],
            immediate_size: 0,
        });
        let brush_pipeline = create_brush_pipeline(&device, &paint_layout, BRUSH_FORMAT);
        let precise_brush_pipeline = (brush_format != BRUSH_FORMAT)
            .then(|| create_brush_pipeline(&device, &paint_layout, brush_format));
        let selection_pipeline = if wide_presentation {
            create_selection_pipeline_with_source(
                &device,
                &paint_layout,
                surface_format,
                include_str!("selection_p3.wgsl"),
            )
        } else {
            create_selection_pipeline(&device, &paint_layout, surface_format)
        };
        let (brush_bind_layout, brush_composite_pipeline) =
            create_brush_composite(&device, format, &selection_layout, &bind_layout);
        let brush_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let (svg_bind_layout, svg_pipeline) = create_svg_pipeline(&device, &bind_layout, format);
        let onion_pipeline = create_textured_layer_pipeline(
            &device,
            &bind_layout,
            &svg_bind_layout,
            surface_format,
            if wide_presentation {
                include_str!("onion_skin_p3.wgsl")
            } else {
                include_str!("onion_skin.wgsl")
            },
            "Onion reference overlay",
        );
        let onion_underlay_pipeline = create_textured_layer_pipeline(
            &device,
            &bind_layout,
            &svg_bind_layout,
            format,
            include_str!("onion_skin.wgsl"),
            "Onion reference beneath artwork",
        );
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Object rectangle"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let object_pipeline = create_layer_pipeline(
            &device,
            &[&bind_layout, &svg_bind_layout, &object_layout],
            format,
            include_str!("object.wgsl"),
            "Object workspace",
        );
        let workspace_pipeline = create_textured_layer_pipeline(
            &device,
            &bind_layout,
            &svg_bind_layout,
            format,
            include_str!("workspace.wgsl"),
            "Artboard exterior",
        );
        let workspace_full_pipeline = create_layer_pipeline_with_fragment(
            &device,
            &[&bind_layout, &svg_bind_layout],
            format,
            include_str!("workspace.wgsl"),
            "Full viewport layer effects",
            "fs_full",
        );
        let tile_pipeline = create_textured_layer_pipeline(
            &device,
            &bind_layout,
            &svg_bind_layout,
            format,
            include_str!("tile.wgsl"),
            "Tile paint layer",
        );
        let linear_tile_pipeline = create_textured_layer_pipeline(
            &device,
            &bind_layout,
            &svg_bind_layout,
            format,
            include_str!("tile_linear.wgsl"),
            "Extended linear tile paint layer",
        );
        let channel_pipeline = create_textured_layer_pipeline(
            &device,
            &bind_layout,
            &svg_bind_layout,
            surface_format,
            if wide_presentation {
                include_str!("channel_p3.wgsl")
            } else {
                include_str!("channel.wgsl")
            },
            "Channel inspection",
        );
        let svg_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        if let Some(error) = validation_scope.pop().await {
            return Err(error.to_string());
        }
        let uniforms = crate::gpu_metrics::create_buffer_init!(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("Preview viewport"),
                contents: bytemuck::bytes_of(&Self::uniforms(viewport)),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            }
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Preview viewport"),
            layout: &bind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        surface.configure(&device, &config);
        configure_surface_color_management(&surface, wide_presentation)?;
        #[cfg(feature = "skia")]
        let native_geometry = native_bezier::Cache::new(&device, format);
        let gpu_timing = performance::enabled()
            .then(|| gpu_timing::FrameTiming::new(&device, &queue))
            .flatten();
        if performance::enabled() && gpu_timing.is_none() {
            performance::count("gpu_timestamps_unsupported", 1);
        }
        let glyph_display = glyph_display::Display::opt_in(&device, format);
        let motion_mesh = motion_mesh::Display::new(&device, format);
        Ok(Self {
            memory_sampler: performance::enabled().then(process_memory::Sampler::default),
            gpu_timing,
            presentation_serial: 0,
            surface_retry_pending: false,
            diagnostic_surface_timeouts: if performance::enabled() {
                std::env::var("LUMAPAINT_DIAGNOSTIC_SURFACE_TIMEOUTS")
                    .ok()
                    .and_then(|value| value.parse::<u32>().ok())
                    .filter(|value| *value <= 32)
                    .unwrap_or(0)
            } else {
                0
            },
            input_latency: performance::enabled()
                .then(|| Box::new(input_latency::Tracker::default())),
            channel: 0,
            channel_pipeline,
            channel_target: None,
            composite_format: format,
            wide_presentation,
            surface,
            device,
            queue,
            config,
            pipeline,
            selection_pipeline,
            frame_overlay_pipeline,
            frame_overlay: None,
            glyph_display,
            motion_mesh,
            guide_draft: Vec::new(),
            image_frame_guides_visible: false,
            selection_overlay_visible: true,
            outline_view: false,
            selection_layout,
            brush_pipeline,
            precise_brush_pipeline,
            brush_composite_pipeline,
            brush_bind_layout,
            brush_sampler,
            svg_pipeline,
            onion_pipeline,
            onion_underlay_pipeline,
            workspace_pipeline,
            workspace_full_pipeline,
            object_pipeline,
            object_layout,
            object_cache: HashMap::new(),
            pixel_drag_cache: None,
            text_clear_buffer: None,
            #[cfg(feature = "skia")]
            native_geometry,
            effects_display,
            workspace_cache: workspace::WorkspaceCache::default(),
            workspace_image: None,
            page_preview: None,
            page_workspace_cache: Default::default(),
            page_workspace_image: None,
            tile_pipeline,
            linear_tile_pipeline,
            svg_bind_layout,
            svg_sampler,
            tile_preview: None,
            color_sampler: Default::default(),
            paint_cache: None,
            paint_cache_installed: false,
            brush_cache: Vec::new(),
            svg_cache: HashMap::new(),
            onion_skin: None,
            onion_visible: false,
            frame_raster_cache: frame_cache::FrameRasterCache::default(),
            drag_cache: HashMap::new(),
            uniform_layout: bind_layout,
            uniforms,
            bind_group,
            device_error,
            adapter_name: info.name,
            backend: format!("{:?}", info.backend),
        })
    }

    fn uniforms(viewport: Viewport) -> Uniforms {
        Uniforms {
            paper: [0.; 4],
            paper_color: [0.; 4],
            paper_transform: [1., 0., 0., 1.],
            paper_offset: [0.; 4],
            viewport: [
                viewport.width as f32,
                viewport.height as f32,
                viewport.scale,
                viewport.zoom,
            ],
            appearance: [
                if viewport.dark { 1.0 } else { 0.0 },
                viewport.pan_x,
                viewport.pan_y,
                if viewport.canvas_color == CanvasColor::Transparent {
                    1.0
                } else {
                    0.0
                },
            ],
            document: [viewport.document_width, viewport.document_height, 0.0, 0.0],
            pasteboard: viewport.pasteboard_color.map_or([0.0; 4], |[r, g, b]| {
                let linear = |value: u8| {
                    let value = f32::from(value) / 255.0;
                    if value <= 0.04045 {
                        value / 12.92
                    } else {
                        ((value + 0.055) / 1.055).powf(2.4)
                    }
                };
                [linear(r), linear(g), linear(b), 1.0]
            }),
        }
    }

    fn cache_committed_brushes(&mut self, document: &Document) {
        let opacity = document.paint_layer_opacity();
        let committed: Vec<_> = document.committed_paint_strokes().collect();
        let unchanged = self
            .brush_cache
            .iter()
            .zip(&committed)
            .take_while(|(cached, stroke)| {
                cached.opacity.to_bits() == opacity.to_bits() && &cached.source == **stroke
            })
            .count();
        self.brush_cache.truncate(unchanged);
        for stroke in committed.into_iter().skip(unchanged) {
            let samples = segments(stroke, opacity);
            let buffer = crate::gpu_metrics::create_buffer_init!(
                self.device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("Cached brush dabs"),
                    contents: bytemuck::cast_slice(&samples),
                    usage: wgpu::BufferUsages::VERTEX,
                }
            );
            self.brush_cache.push(CachedBrushGpu {
                source: stroke.clone(),
                opacity,
                buffer,
                instances: samples.len() as u32,
            });
        }
    }

    /// Sample document content, without selection, channel or outline overlays.
    pub fn sample_color(
        &mut self,
        document: &Document,
        point: Point,
    ) -> Result<Option<[u8; 3]>, String> {
        self.color_sampler.sample(document, point)
    }

    /// A read-only adjacent page retained entirely by the native renderer.
    pub fn set_page_preview(&mut self, document: Option<Document>) {
        self.page_preview = document;
        self.page_workspace_cache.clear();
        self.page_workspace_image = None;
    }
    pub fn render(&mut self, viewport: Viewport, document: &Document) -> Result<(), String> {
        self.render_vector_drag(viewport, document, [0.0, 0.0])
    }

    pub fn set_memory_budget(&mut self, bytes: usize) {
        self.frame_raster_cache.set_memory_limit(bytes);
    }
    pub fn set_outline_view(&mut self, outline: bool) {
        self.outline_view = outline;
    }

    pub fn set_selection_overlay_visible(&mut self, visible: bool) {
        self.selection_overlay_visible = visible;
    }
    /// Editor-only reference texture; never part of document/save/export state.
    pub fn set_onion_visible(&mut self, visible: bool) {
        self.onion_visible = visible;
    }
    pub fn install_onion_skin(
        &mut self,
        raster: Option<animation_cels::Raster>,
    ) -> Result<(), String> {
        self.onion_skin = match raster {
            Some(raster) => {
                if raster.width.max(raster.height) > 1024 {
                    return Err("Onion reference is too large".into());
                }
                Some(self.make_cached_svg_shared_pixels(
                    PreparedSvgLayer {
                        id: "onion-reference".into(),
                        source: String::new(),
                        opacity: 1.,
                        size: (raster.width, raster.height),
                        fully_contained: true,
                        pixels: std::sync::Arc::new(raster.pixels),
                    },
                    false,
                )?)
            }
            None => None,
        };
        Ok(())
    }

    pub fn set_image_frame_guides_visible(&mut self, visible: bool) {
        self.image_frame_guides_visible = visible;
    }

    pub fn set_guide_drafts(&mut self, overlay: Vec<FrameOverlay>) {
        self.guide_draft = overlay;
    }
    pub fn set_frame_overlay(&mut self, overlay: Option<FrameOverlay>) {
        self.frame_overlay = overlay;
    }

    /// Draw a committed frame without blocking the UI on missing SVG layers.
    /// The host installs matching CPU results and requests another frame.
    pub fn render_deferred(
        &mut self,
        viewport: Viewport,
        document: &Document,
    ) -> Result<(), String> {
        self.render_vector_drag_inner(viewport, document, [0.0, 0.0], true, None)
    }

    /// Transient drag offset in document pixels; no document edit or text shaping per frame
    /// is needed when the selected layer's full content already fits in its cached texture.
    pub fn render_vector_drag(
        &mut self,
        viewport: Viewport,
        document: &Document,
        offset: [f32; 2],
    ) -> Result<(), String> {
        if offset != [0., 0.] && document.selected_vectors_have_mask() {
            let mut preview = document.clone_for_rendering();
            preview.move_selected_vectors_preview(offset[0], offset[1])?;
            return self.render_vector_drag_inner(viewport, &preview, [0., 0.], false, None);
        }
        self.render_vector_drag_inner(viewport, document, offset, false, None)
    }

    fn render_vector_drag_inner(
        &mut self,
        viewport: Viewport,
        document: &Document,
        offset: [f32; 2],
        defer_svg: bool,
        pixel_drag: Option<pixel_drag::Request<'_>>,
    ) -> Result<(), String> {
        self.surface_retry_pending = false;
        // Direct release previews also present frames. Capture their current
        // input before preparing; deferred draws retain their queued marker.
        if let Some(input) = self.input_latency.as_mut() {
            if let Some(marker) = performance::input_started() {
                input.mark(marker);
            }
        }
        let frame_timer = performance::time("render_frame_host");
        let prepare_timer = performance::time("render_prepare_before_surface_host");
        let prepare_stage = self
            .input_latency
            .as_ref()
            .and_then(|input| input.stage("render_prepare"));
        let host_frame_start = performance::enabled().then(std::time::Instant::now);
        let channel_view;
        let document = if self.channel != 0 {
            channel_view = document.channel_view();
            &channel_view
        } else {
            document
        };
        let clipped;
        let document = if document.has_document_clipping() {
            clipped = document.clipping_view();
            &clipped
        } else {
            document
        };
        let defer_svg =
            defer_svg && !document.has_document_clipping() && !document.has_active_saved_path();
        let path_preview;
        let document = if document.has_active_saved_path() {
            let fit = ((viewport.width as f32 / viewport.scale - 48.) / viewport.document_width)
                .min((viewport.height as f32 / viewport.scale - 48.) / viewport.document_height)
                .max(0.01)
                * viewport.zoom;
            path_preview = document.saved_path_edit_view(1. / fit);
            &path_preview
        } else {
            document
        };
        let projection;
        let (document, offset, defer_svg) = if self.outline_view {
            let fit = ((viewport.width as f32 / viewport.scale - 48.) / viewport.document_width)
                .min((viewport.height as f32 / viewport.scale - 48.) / viewport.document_height)
                .max(0.01)
                * viewport.zoom;
            projection = document.outline_view(offset, 1. / fit);
            (&projection, [0., 0.], false)
        } else {
            (document, offset, defer_svg)
        };
        let retained_pixel_layer = if pixel_drag.is_none() && offset == [0., 0.] {
            self.retained_pixel_layer(document, viewport)
        } else {
            None
        };
        let pixel_drag = pixel_drag.or_else(|| {
            retained_pixel_layer
                .as_deref()
                .map(|layer| pixel_drag::Request {
                    layer,
                    offset: [0., 0.],
                })
        });
        if document.has_layer_effects("layer-1")
            || document.paint_source().is_some()
            || document
                .visible_strokes()
                .any(|stroke| stroke.eraser || stroke.brush.needs_compositing())
        {
            let started = std::time::Instant::now();
            let mut cache = match self.paint_cache.take() {
                Some(cache) => cache,
                None => paint_cache::PaintCache::new(document.dimensions())?,
            };
            let install =
                !self.paint_cache_installed || cache.dimensions() != document.dimensions();
            self.paint_cache_installed = false;
            let uploads = cache.prepare(document, install)?;
            if install {
                self.install_tiled_preview_uploads_at_scale(
                    document.dimensions(),
                    document.dimensions(),
                    1,
                    &uploads,
                )?;
            } else if !uploads.is_empty() {
                self.update_tiled_preview_uploads(document.dimensions(), &uploads)?;
            }
            self.set_tiled_preview_visible(true);
            self.paint_cache_installed = true;
            if render_metrics_enabled() {
                eprintln!("LumaPaint paint cache replayed={} paper_tiles_rasterized={} uploaded_tiles={} upload_bytes={} prepare_ms={:.2}",cache.replayed,cache.paper_tiles_rasterized,uploads.len(),uploads.iter().map(|u|u.pixels.len()).sum::<usize>(),started.elapsed().as_secs_f64()*1000.);
            }
            self.paint_cache = Some(cache);
        } else {
            if self.paint_cache_installed {
                self.clear_tiled_preview();
            }
            self.paint_cache = None;
        }
        if offset
            .iter()
            .any(|v| !v.is_finite() || v.abs() >= 100_000.0)
        {
            return Err("Invalid vector drag offset".into());
        }
        if let Some(error) = self
            .device_error
            .lock()
            .map_err(|e| e.to_string())?
            .as_ref()
        {
            return Err(error.clone());
        }
        if viewport.width > self.device.limits().max_texture_dimension_2d
            || viewport.height > self.device.limits().max_texture_dimension_2d
        {
            return Err("Viewport exceeds GPU texture limits".into());
        }
        if self.config.width != viewport.width || self.config.height != viewport.height {
            self.config.width = viewport.width;
            self.config.height = viewport.height;
            self.surface.configure(&self.device, &self.config);
            configure_surface_color_management(&self.surface, self.wide_presentation)?;
        }
        drop(prepare_timer);
        drop(prepare_stage);
        let surface_stage = self
            .input_latency
            .as_ref()
            .and_then(|input| input.stage("surface_acquire"));
        let surface_timer = performance::time("surface_acquire_host");
        // Opt-in fault injection exercises the real host retry path without
        // relying on nondeterministic Metal drawable exhaustion during QA.
        if self.diagnostic_surface_timeouts > 0 {
            self.diagnostic_surface_timeouts -= 1;
            performance::count("surface_acquire_injected_timeout", 1);
            self.defer_surface_frame(wgpu::CurrentSurfaceTexture::Timeout);
            return Ok(());
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                configure_surface_color_management(&self.surface, self.wide_presentation)?;
                match self.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(frame)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
                    reason @ (wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded) => {
                        self.defer_surface_frame(reason);
                        return Ok(());
                    }
                    error => return Err(format!("Surface acquisition failed: {error:?}")),
                }
            }
            reason @ (wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded) => {
                self.defer_surface_frame(reason);
                return Ok(());
            }
            error => return Err(format!("Surface acquisition failed: {error:?}")),
        };
        drop(surface_timer);
        drop(surface_stage);
        let encode_stage = self
            .input_latency
            .as_ref()
            .and_then(|input| input.stage("render_encode"));
        let encode_timer = performance::time("render_encode_after_surface_host");
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_setup")),
            performance::time("encode_setup_host"),
        );
        let mut background_viewport = viewport;
        if self.channel != 0 || root_paint::masked_paper(document) || !document.background_visible()
        {
            background_viewport.canvas_color = CanvasColor::Transparent;
        }
        let mut uniforms = Self::uniforms(background_viewport);
        uniforms.appearance[0] += self.channel as f32 * 2.0;
        let grayscale = document.color_mode() == lumapaint_core::document::ColorMode::Grayscale;
        uniforms.document[3] = f32::from(grayscale);
        uniforms.paper = document.paper().packed();
        let t = document.paper().texture_transform;
        uniforms.paper_transform = [t[0], t[1], t[2], t[3]];
        uniforms.paper_offset = [t[4], t[5], 0., 0.];
        uniforms.paper_color = [
            document.paper().color[0] as f32 / 255.,
            document.paper().color[1] as f32 / 255.,
            document.paper().color[2] as f32 / 255.,
            1.,
        ];
        if self.channel != 0 && background_viewport.canvas_color == CanvasColor::Transparent {
            uniforms.appearance[3] = 2.0;
        }
        if self
            .tile_preview
            .as_ref()
            .is_some_and(|preview| preview.document_dimensions != document.dimensions())
        {
            self.tile_preview = None;
        }
        let vector_overlays: Vec<lumapaint_core::document::Selection> = Vec::new();
        let quick_full = document.quick_mask_active().then(|| {
            Selection::new(
                SelectionShape::Rectangle,
                [
                    0.,
                    0.,
                    document.dimensions().0 as f32,
                    document.dimensions().1 as f32,
                ],
            )
        });
        let outline_selections = document
            .selection()
            .or(quick_full.as_ref())
            .into_iter()
            .chain(vector_overlays.iter())
            .map(|selection| {
                selection_bind_group_mode(
                    &self.device,
                    &self.selection_layout,
                    Some(selection),
                    document.quick_mask_active(),
                )
            })
            .collect::<Vec<_>>();
        let tiled_preview_visible = self
            .tile_preview
            .as_ref()
            .is_some_and(|preview| preview.visible);
        let brush_strokes =
            strokes_for_frame(document, tiled_preview_visible, self.paint_cache_installed);
        let stroke_selections: Vec<_> = brush_strokes
            .iter()
            .map(|stroke| {
                selection_bind_group(
                    &self.device,
                    &self.selection_layout,
                    stroke.selection.as_ref(),
                )
            })
            .collect();
        crate::gpu_metrics::write_buffer!(
            self.queue,
            &self.uniforms,
            0,
            bytemuck::bytes_of(&uniforms)
        );
        let surface_view = frame.texture.create_view(&Default::default());
        if (self.channel != 0 || grayscale || self.composite_format != self.config.format)
            && self.channel_target.as_ref().is_none_or(|(texture, _)| {
                texture.width() != viewport.width || texture.height() != viewport.height
            })
        {
            let texture = crate::gpu_metrics::create_texture!(
                self.device,
                &wgpu::TextureDescriptor {
                    texture_binding_view_dimension: None,
                    label: Some("Linear high precision composite"),
                    size: wgpu::Extent3d {
                        width: viewport.width,
                        height: viewport.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.composite_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                }
            );
            let texture_view = texture.create_view(&Default::default());
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Linear high precision composite"),
                layout: &self.svg_bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&texture_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.svg_sampler),
                    },
                ],
            });
            self.channel_target = Some((texture, group));
        }
        if self.channel == 0 && !grayscale && self.composite_format == self.config.format {
            self.channel_target = None;
        }
        let view = self.channel_target.as_ref().map_or_else(
            || frame.texture.create_view(&Default::default()),
            |(texture, _)| texture.create_view(&Default::default()),
        );
        let mut overlays = frame_overlay::document_guides(document, viewport);
        overlays.extend(self.guide_draft.iter().copied());
        if self.selection_overlay_visible {
            if self.image_frame_guides_visible {
                overlays.extend(frame_overlay::graphics_frames(document));
            }
            if let Some(overlay) = self.frame_overlay.or_else(|| {
                document.selected_vector_box().map(|corners| FrameOverlay {
                    corners: corners.map(|p| [p[0] + offset[0], p[1] + offset[1]]),
                    handles: false,
                    baseline: None,
                })
            }) {
                overlays.push(overlay);
            }
        }
        let highlighted = frame_overlay::selected_guides(document, viewport);
        let frame_overlay = (!overlays.is_empty()).then(|| {
            frame_overlay::buffer_highlighted(&self.device, &overlays, &highlighted, viewport)
        });
        self.svg_cache
            .retain(|id, _| document.svg_layers().any(|layer| &layer.id == id));
        let (width, height) = document.dimensions();
        let mut deferred_layers = std::collections::HashSet::new();
        let mut translated_layers = std::collections::HashSet::new();
        let mut partial_layers = std::collections::HashSet::new();
        let mut drag_metrics = VectorDragMetrics::default();
        if offset == [0.0, 0.0] {
            self.drag_cache.clear();
        }
        self.object_cache
            .retain(|id, _| document.visible_svg_layers().any(|layer| &layer.id == id));
        let mut object_layers = std::collections::HashSet::new();
        if let Some(drag) = pixel_drag {
            object_layers.insert(drag.layer);
        } else if self
            .pixel_drag_cache
            .as_ref()
            .is_some_and(|cache| !cache.matches(document))
        {
            self.pixel_drag_cache = None;
        }
        #[cfg(feature = "skia")]
        let mut native_layers = std::collections::HashSet::<String>::new();
        #[cfg(not(feature = "skia"))]
        let native_layers = std::collections::HashSet::<String>::new();
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_native")),
            performance::time("encode_native_host"),
        );
        #[cfg(feature = "skia")]
        {
            self.native_geometry.begin_frame();
            self.native_geometry.synchronize(document);
            if !self.outline_view {
                for layer in document.visible_svg_layers() {
                    if document.has_layer_effects(&layer.id) {
                        continue;
                    }
                    if self.native_geometry.prepare_display(
                        &self.device,
                        &self.queue,
                        layer,
                        viewport,
                        (document.scene_journal(), document.selected_vector_ids()),
                        offset,
                    ) {
                        native_layers.insert(layer.id.clone());
                        object_layers.insert(layer.id.as_str());
                    }
                }
            }
        }
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_mesh")),
            performance::time("encode_mesh_host"),
        );
        let mut mesh_layers = std::collections::HashSet::new();
        self.motion_mesh.begin_frame(
            &document
                .visible_svg_layers()
                .filter(|l| l.motion_scene.is_some())
                .map(|l| l.id.clone())
                .collect(),
        );
        if !self.outline_view && offset == [0., 0.] && !document.has_document_clipping() {
            for layer in document.visible_svg_layers() {
                if !document.has_layer_effects(&layer.id)
                    && self
                        .motion_mesh
                        .prepare(&self.device, &self.queue, layer, viewport)
                {
                    mesh_layers.insert(layer.id.clone());
                    object_layers.insert(layer.id.as_str());
                }
            }
        }
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_glyph")),
            performance::time("encode_glyph_host"),
        );
        let mut glyph_layers = std::collections::HashSet::new();
        if let Some(display) = &mut self.glyph_display {
            let visible = document
                .visible_svg_layers()
                .map(|l| l.id.clone())
                .collect();
            display.begin_frame(&visible);
            if !self.outline_view
                && offset == [0., 0.]
                && !document.has_document_clipping()
                && !document.has_active_saved_path()
            {
                for layer in document.visible_svg_layers() {
                    if !native_layers.contains(&layer.id)
                        && !document.has_layer_effects(&layer.id)
                        && display.prepare(&self.device, &self.queue, layer, viewport)
                    {
                        glyph_layers.insert(layer.id.clone());
                        object_layers.insert(layer.id.as_str());
                    }
                }
            }
        }
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_layers")),
            performance::time("encode_layers_host"),
        );
        let high_zoom = viewport.screen_zoom() > 1.5;
        // Route editable SVG fallbacks directly to the viewport compositor.
        // Otherwise selection guides force a full CPU image (and at high zoom
        // a second viewport image) before the GPU texture is even attempted.
        let workspace_vector_layers: std::collections::HashSet<&str> = document
            .visible_svg_layers()
            .filter(|layer| !object_layers.contains(layer.id.as_str()))
            .filter(|layer| {
                #[cfg(all(feature = "skia", target_os = "macos"))]
                {
                    vector::workspace_gpu::editable_layer(layer)
                }
                #[cfg(not(all(feature = "skia", target_os = "macos")))]
                {
                    let _ = layer;
                    false
                }
            })
            .map(|layer| layer.id.as_str())
            .collect();
        for original in document.visible_svg_layers() {
            if pixel_drag.is_some_and(|drag| drag.layer == original.id) {
                continue;
            }
            if document.has_layer_effects(&original.id) {
                continue;
            }
            if native_layers.contains(&original.id)
                || glyph_layers.contains(&original.id)
                || mesh_layers.contains(&original.id)
            {
                continue;
            }
            if workspace_vector_layers.contains(original.id.as_str()) {
                continue;
            }
            if (original.vector_layer || cfg!(all(feature = "skia", target_os = "macos")))
                && !high_zoom
            {
                let local_selection = self
                    .object_cache
                    .get(&original.id)
                    .and_then(|cache| cache.state.selection(document, original))
                    .unwrap_or_else(|| layer_selected_ids(document, original));
                // Check the already-displayed layer texture BEFORE constructing
                // object runs. Starting a drag must not rasterize stationary
                // layers, or a whole selected layer whose image can just move.
                if offset != [0., 0.]
                    && self.svg_cache.get(&original.id).is_some_and(|cached| {
                        cached.matches_source(document, original)
                            && cached.opacity == original.effective_opacity()
                            && cached.size == (width, height)
                            && retained_drag_selection(
                                document,
                                original,
                                local_selection.is_empty(),
                                cached.fully_contained,
                            )
                            .is_some()
                    })
                {
                    if !local_selection.is_empty() {
                        translated_layers.insert(original.id.as_str());
                        drag_metrics.unit_reuse += 1;
                    }
                    continue;
                }
                // Selecting/deselecting a complete layer only retags its retained
                // image. Unrelated layers keep their caches when selection changes.
                if self
                    .object_cache
                    .get(&original.id)
                    .is_some_and(|cache| cache.runs.iter().all(|run| run.object_id.is_some()))
                    || local_selection.is_empty()
                    || self
                        .object_cache
                        .get(&original.id)
                        .and_then(|cache| cache.state.moves_as_unit(document, original))
                        .unwrap_or_else(|| document.vector_layer_moves_as_unit(original))
                {
                    if let Some(cache) = self.object_cache.get_mut(&original.id) {
                        if cache.matches_content(document, original) && !cache.runs.is_empty() {
                            cache.state.observe(document, original);
                            for run in &mut cache.runs {
                                run.selected = run
                                    .object_id
                                    .as_ref()
                                    .map_or(!local_selection.is_empty(), |id| {
                                        local_selection.contains(id)
                                    });
                            }
                            cache.selected_ids = local_selection.clone();
                        }
                    }
                }
                // Committing a translation (including undo/redo) keeps the image.
                // Only its 16-byte rectangle changes; no text shaping or upload.
                let journal_delta = self
                    .object_cache
                    .get(&original.id)
                    .and_then(|cache| cache.journal_translation(document, original));
                let committed_offset =
                    journal_delta
                        .as_ref()
                        .map(|delta| delta.offset)
                        .or_else(|| {
                            self.object_cache
                                .get(&original.id)
                                .and_then(|cache| cache.translation(document, original))
                        });
                if let Some(delta) = committed_offset {
                    if let Some(cache) = self.object_cache.get_mut(&original.id) {
                        let text_update = cache
                            .runs
                            .iter()
                            .all(|run| run.object_id.is_some())
                            .then(|| {
                                text_copy_plan::plan(
                                    cache.runs.iter().map(|run| text_copy_plan::Key {
                                        id: run.object_id.as_deref().unwrap(),
                                        source: &run.cached.source,
                                        rectangle: run.rectangle,
                                    }),
                                    cache.runs.iter().map(|run| {
                                        let mut rectangle = run.rectangle;
                                        if run.selected {
                                            rectangle[0] += delta[0];
                                            rectangle[1] += delta[1];
                                        }
                                        text_copy_plan::Key {
                                            id: run.object_id.as_deref().unwrap(),
                                            source: &run.cached.source,
                                            rectangle,
                                        }
                                    }),
                                )
                            });
                        let committed = cache.apply_translation(
                            &self.queue,
                            document,
                            original,
                            delta,
                            journal_delta,
                        );
                        drag_metrics.committed_journal_objects += committed.journal_objects;
                        drag_metrics.committed_legacy_objects += committed.legacy_objects;
                        drag_metrics.committed_svg_copy_bytes += committed.svg_copy_bytes;
                        drag_metrics.committed_uniform_bytes += committed.uniform_bytes;
                        if cache.runs.iter().all(|run| run.object_id.is_some()) {
                            if let Some(composite) = self.svg_cache.get_mut(&original.id) {
                                update_retained_text_gpu(
                                    &self.device,
                                    &self.queue,
                                    &composite._texture,
                                    cache
                                        .runs
                                        .iter()
                                        .map(|run| (&run.cached._texture, run.rectangle)),
                                    text_update.as_ref(),
                                    &mut self.text_clear_buffer,
                                );
                                composite.source_identity = Some(
                                    object_cache_state::SourceIdentity::capture(document, original),
                                );
                                composite.source.clear();
                            }
                        }
                    }
                }
                let valid = self.object_cache.get(&original.id).is_some_and(|cache| {
                    cache.matches_content(document, original)
                        && object_selection_matches(&cache.selected_ids, &local_selection, offset)
                        && cache.opacity == original.effective_opacity()
                        && cache.document_size == (width, height)
                });
                // Selection-only redraws must not synchronously rasterize text.
                // The async SVG worker supplies cold content; split runs only
                // when a drag actually needs independent transforms.
                let independent_text = offset == [0., 0.]
                    && original.effective_opacity() == 1.0
                    && original
                        .vector_objects
                        .iter()
                        .all(|object| object.text.is_some());
                if !valid && (!defer_svg || offset != [0., 0.]) && !independent_text {
                    let started = std::time::Instant::now();
                    self.object_cache.remove(&original.id);
                    let cache = self
                        .prepare_object_cache(document, original, !original.vector_layer)
                        .unwrap_or_else(|_| ObjectLayerCache {
                            state: object_cache_state::ObjectCacheState::new(
                                document, original, false,
                            ),
                            objects: original.vector_objects.clone(),
                            source: original.source.clone(),
                            selected_ids: local_selection.clone(),
                            opacity: original.effective_opacity(),
                            document_size: (width, height),
                            runs: Vec::new(),
                            bytes: 0,
                            upload_bytes: 0,
                        });
                    drag_metrics.upload_bytes += cache.upload_bytes;
                    drag_metrics.cache_builds += usize::from(!cache.runs.is_empty());
                    drag_metrics.cache_setup_ms += started.elapsed().as_secs_f64() * 1000.0;
                    self.object_cache.insert(original.id.clone(), cache);
                }
                if offset == [0., 0.]
                    && valid
                    && self
                        .object_cache
                        .get(&original.id)
                        .is_some_and(|cache| cache.runs.iter().all(|run| run.object_id.is_some()))
                    && self
                        .svg_cache
                        .get(&original.id)
                        .is_some_and(|cache| cache.matches_source(document, original))
                {
                    // Present the GPU-composed layer with the original sampling at every zoom.
                    continue;
                }
                if self.object_cache.get(&original.id).is_some_and(|cache| {
                    !cache.runs.is_empty()
                        && (valid || ((!defer_svg || offset != [0., 0.]) && !independent_text))
                }) {
                    object_layers.insert(original.id.as_str());
                    drag_metrics.object_reuse += 1;
                    continue;
                }
            }
            let dragging = offset != [0.0, 0.0];
            if dragging
                && document.vector_layer_moves_as_unit(original)
                && self.svg_cache.get(&original.id).is_some_and(|cached| {
                    cached.fully_contained
                        && cached.matches_source(document, original)
                        && cached.opacity == original.effective_opacity()
                        && cached.size == (width, height)
                })
            {
                translated_layers.insert(original.id.as_str());
                drag_metrics.unit_reuse += 1;
                continue;
            }
            if dragging && original.vector_layer && original.effective_opacity() == 1.0 {
                let cache_valid = self.drag_cache.get(&original.id).is_some_and(|cache| {
                    cache.source == original.source
                        && cache.selected_ids == document.selected_vector_ids()
                        && cache.size == (width, height)
                        && cache.opacity == original.effective_opacity()
                });
                if !cache_valid {
                    self.drag_cache.remove(&original.id);
                    let started = std::time::Instant::now();
                    if let Some(cache) =
                        self.prepare_drag_cache(document, original, (width, height))?
                    {
                        if !cache.runs.is_empty() {
                            drag_metrics.cache_builds += 1;
                            drag_metrics.upload_bytes += cache.bytes;
                        }
                        self.drag_cache.insert(original.id.clone(), cache);
                    }
                    drag_metrics.cache_setup_ms += started.elapsed().as_secs_f64() * 1000.0;
                }
                if self.drag_cache.get(&original.id).is_some_and(|cache| {
                    !cache.runs.is_empty() && drag_runs_are_separate(&cache.runs, offset)
                }) {
                    partial_layers.insert(original.id.as_str());
                    drag_metrics.partial_reuse += 1;
                    continue;
                }
            }
            let preview = if dragging {
                document.translated_vector_layer(original, offset[0], offset[1])?
            } else {
                None
            };
            if preview.is_some() {
                drag_metrics.full_previews += 1;
            }
            let layer = preview.as_ref().unwrap_or(original);
            if self.svg_cache.get(&layer.id).is_some_and(|cached| {
                cached.matches_source(document, layer)
                    && cached.opacity == layer.effective_opacity()
                    && cached.size == (width, height)
            }) {
                continue;
            }
            if defer_svg {
                deferred_layers.insert(layer.id.clone());
                continue;
            }
            let started = std::time::Instant::now();
            if offset == [0., 0.] {
                let prepared = self
                    .frame_raster_cache
                    .prepare_display_layer(layer, width, height)?;
                let text = matches!(&prepared, frame_cache::PreparedDisplayLayer::Text(_));
                drag_metrics.upload_bytes += self.install_prepared_display(document, prepared)?;
                if text
                    && offset != [0., 0.]
                    && self
                        .object_cache
                        .get(&layer.id)
                        .is_some_and(|cache| cache.ready(document, layer))
                {
                    object_layers.insert(original.id.as_str());
                }
            } else {
                let prepared = self
                    .frame_raster_cache
                    .prepare_layer(layer, width, height)?;
                drag_metrics.upload_bytes += prepared.pixels.len();
                self.install_prepared_svg(prepared)?;
            }
            drag_metrics.full_prepare_upload_ms += started.elapsed().as_secs_f64() * 1000.0;
        }
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_workspace")),
            performance::time("encode_workspace_host"),
        );
        let exterior_needed = !workspace_vector_layers.is_empty()
            || document
                .visible_svg_layers()
                .any(|l| document.has_layer_effects(&l.id))
            || high_zoom
            || document
                .visible_svg_layers()
                .filter(|layer| !object_layers.contains(layer.id.as_str()))
                .any(|layer| {
                    (offset != [0.0, 0.0]
                        && layer
                            .vector_objects
                            .iter()
                            .any(|object| document.selected_vector_ids().contains(&object.id)))
                        || self.svg_cache.get(&layer.id).is_none_or(|cached| {
                            !cached.matches_source(document, layer) || !cached.fully_contained
                        })
                });
        if exterior_needed {
            if let Some(prepared) = self.workspace_cache.prepare_with_gpu(
                document,
                viewport,
                offset,
                &object_layers,
                self.effects_display
                    .as_ref()
                    .map(|_| self.device.limits())
                    .as_ref(),
                Some((&self.device, &self.queue, self.effects_display.as_mut())),
            )? {
                let previous = self.workspace_image.take().unwrap_or_default();
                match self.update_workspace_images(previous, prepared) {
                    Ok(images) => self.workspace_image = Some(images),
                    Err(error) => {
                        self.workspace_cache.clear();
                        self.workspace_image = None;
                        return Err(error);
                    }
                }
            }
        } else {
            self.workspace_cache.clear();
            self.workspace_image = None;
        }
        if let Some(preview) = &self.page_preview {
            if let Some(prepared) = self.page_workspace_cache.prepare_with_gpu(
                preview,
                viewport,
                [0., 0.],
                &Default::default(),
                self.effects_display
                    .as_ref()
                    .map(|_| self.device.limits())
                    .as_ref(),
                Some((&self.device, &self.queue, self.effects_display.as_mut())),
            )? {
                let previous = self.page_workspace_image.take().unwrap_or_default();
                self.page_workspace_image = Some(self.update_workspace_images(previous, prepared)?);
            }
        } else {
            self.page_workspace_image = None;
        }
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_brush")),
            performance::time("encode_brush_host"),
        );
        let display_offset = pixel_drag.map_or(offset, |drag| drag.offset);
        let translated_uniforms = if display_offset == [0.0, 0.0]
            || (translated_layers.is_empty()
                && partial_layers.is_empty()
                && object_layers.is_empty())
        {
            None
        } else {
            let mut moved = uniforms;
            moved.document[2] = display_offset[0];
            moved.document[3] = display_offset[1];
            let buffer = crate::gpu_metrics::create_buffer_init!(
                self.device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("Vector drag offset"),
                    contents: bytemuck::bytes_of(&moved),
                    usage: wgpu::BufferUsages::UNIFORM,
                }
            );
            Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Vector drag uniforms"),
                layout: &self.uniform_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            }))
        };
        let active_visible = document.has_active_stroke() && !brush_strokes.is_empty();
        if tiled_preview_visible {
            self.brush_cache.clear();
        }
        let committed_count = if tiled_preview_visible {
            0
        } else {
            brush_strokes.len() - usize::from(active_visible)
        };
        if committed_count > 0 {
            self.cache_committed_brushes(document);
        }
        let active_samples = active_visible.then(|| {
            segments(
                brush_strokes[brush_strokes.len() - 1],
                document.paint_layer_opacity(),
            )
        });
        let active_buffer = active_samples.as_ref().map(|samples| {
            crate::gpu_metrics::create_buffer_init!(
                self.device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("Live brush dabs"),
                    contents: bytemuck::cast_slice(samples),
                    usage: wgpu::BufferUsages::VERTEX,
                }
            )
        });
        let mut brush_buffers: Vec<(&wgpu::Buffer, u32)> = self
            .brush_cache
            .iter()
            .take(committed_count)
            .map(|cached| (&cached.buffer, cached.instances))
            .collect();
        if let (Some(buffer), Some(samples)) = (&active_buffer, &active_samples) {
            brush_buffers.push((buffer, samples.len() as u32));
        }
        // The larger 32-bit mask is only needed for heavily reduced strokes.
        // Keep the usual live-brush path at half the temporary texture size.
        let precise_brush = self.precise_brush_pipeline.is_some()
            && brush_strokes
                .iter()
                .any(|stroke| needs_precise_brush(stroke));
        let brush_mask_format = if precise_brush {
            wgpu::TextureFormat::Rgba32Float
        } else {
            BRUSH_FORMAT
        };
        let brush_mask = (!brush_buffers.is_empty()).then(|| {
            let texture = crate::gpu_metrics::create_texture!(
                self.device,
                &wgpu::TextureDescriptor {
                    texture_binding_view_dimension: None,
                    label: Some("Brush paint mask"),
                    size: wgpu::Extent3d {
                        width: viewport.width,
                        height: viewport.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: brush_mask_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                }
            );
            let mask_view = texture.create_view(&Default::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Brush paint mask"),
                layout: &self.brush_bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&mask_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.brush_sampler),
                    },
                ],
            });
            (texture, mask_view, bind_group)
        });
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_timing")),
            performance::time("encode_timing_host"),
        );
        if let Some(effects) = &self.effects_display {
            effects.collect_timings(&self.device);
        }
        let timing_slot = self.gpu_timing.as_mut().and_then(|timing| {
            for sample in timing.collect(&self.device).into_iter().flatten() {
                performance::count("gpu_frame_nanoseconds", sample.gpu_ns);
                eprintln!("lumapaint-gpu-frame stream={} id={} gpu_ns={} host_ns={}", timing.stream_id, sample.frame_id, sample.gpu_ns, sample.host_ns);
                performance::count("gpu_frame_samples", 1);
            }
            if let Some(summary) = timing.take_summary() {
                eprintln!("lumapaint-gpu-window stream={} samples={} attempts={} completed={} busy={} failed={} gpu={:?} host={:?}", timing.stream_id, summary.samples, summary.attempts, summary.completed, summary.busy, summary.failed, summary.gpu, summary.host);
            }
            let slot = timing.reserve();
            if slot.is_none() {
                performance::count("gpu_timestamp_busy_frames", 1);
            }
            slot
        });
        drop(encode_part);
        let encode_part = (
            self.input_latency
                .as_ref()
                .and_then(|input| input.stage("encode_passes")),
            performance::time("encode_passes_host"),
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                timestamp_writes: timing_slot
                    .map(|slot| self.gpu_timing.as_ref().unwrap().writes(slot, true)),
                label: Some("Preview render pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        // In ordinary RGB painting, references belong above the paper and below
        // current pixels; nearly identical forked cels must not tint the artwork.
        let onion_beneath = self.channel == 0 && !grayscale && !root_paint::masked_paper(document);
        if self.onion_visible && onion_beneath {
            if let Some(skin) = &self.onion_skin {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Onion beneath current artwork"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.onion_underlay_pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_bind_group(1, &skin.bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
        }
        if let Some(preview) = self.tile_preview.as_ref().filter(|preview| preview.visible) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Tile paint preview pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(match &preview.texture {
                PreviewTileTexture::Encoded(_) => &self.tile_pipeline,
                PreviewTileTexture::Extended(texture) => {
                    let _ = texture;
                    &self.linear_tile_pipeline
                }
            });
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_bind_group(1, &preview.linear_bind_group, &[]);
            pass.draw(0..6, 0..1);
        }
        if let Some((_mask, mask_view, mask_bind_group)) = &brush_mask {
            for ((buffer, instances), selection_group) in
                brush_buffers.iter().zip(&stroke_selections)
            {
                let mut mask_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Brush paint pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: mask_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                mask_pass.set_pipeline(if precise_brush {
                    self.precise_brush_pipeline
                        .as_ref()
                        .expect("selected precise brush pipeline")
                } else {
                    &self.brush_pipeline
                });
                mask_pass.set_bind_group(0, &self.bind_group, &[]);
                mask_pass.set_bind_group(1, selection_group, &[]);
                mask_pass.set_vertex_buffer(0, buffer.slice(..));
                mask_pass.draw(0..6, 0..*instances);
                drop(mask_pass);

                let mut composite_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Stroke composite pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                composite_pass.set_pipeline(&self.brush_composite_pipeline);
                composite_pass.set_bind_group(0, mask_bind_group, &[]);
                composite_pass.set_bind_group(1, selection_group, &[]);
                composite_pass.set_bind_group(2, &self.bind_group, &[]);
                composite_pass.draw(0..6, 0..1);
            }
        }
        #[cfg(feature = "skia")]
        self.native_geometry.encode(&mut encoder);
        self.motion_mesh.encode(&mut encoder);
        if let Some(display) = &self.glyph_display {
            display.encode(&mut encoder);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("SVG layer render pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if let Some(images) = &self.page_workspace_image {
                pass.set_pipeline(&self.workspace_pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                for image in images {
                    pass.set_bind_group(1, &image.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                }
            }
            for layer in document.visible_svg_layers() {
                if mesh_layers.contains(&layer.id) {
                    self.motion_mesh.draw(&mut pass, &layer.id);
                    continue;
                }
                if glyph_layers.contains(&layer.id) {
                    self.glyph_display
                        .as_ref()
                        .unwrap()
                        .draw(&mut pass, &layer.id);
                    continue;
                }
                #[cfg(feature = "skia")]
                if native_layers.contains(&layer.id) {
                    self.native_geometry.draw(&mut pass, layer);
                    continue;
                }
                if pixel_drag.is_some_and(|drag| drag.layer == layer.id) {
                    let cache = self.pixel_drag_cache.as_ref().expect("prepared pixel drag");
                    pass.set_pipeline(&self.object_pipeline);
                    for run in &cache.image.runs {
                        pass.set_bind_group(1, &run.cached.bind_group, &[]);
                        pass.set_bind_group(2, &run.geometry, &[]);
                        pass.set_bind_group(
                            0,
                            translated_uniforms.as_ref().unwrap_or(&self.bind_group),
                            &[],
                        );
                        pass.draw(0..6, 0..1);
                    }
                    continue;
                }
                if object_layers.contains(layer.id.as_str()) {
                    if let Some(cache) = self.object_cache.get(&layer.id) {
                        pass.set_pipeline(&self.object_pipeline);
                        for run in &cache.runs {
                            pass.set_bind_group(
                                0,
                                if run.selected {
                                    translated_uniforms.as_ref().unwrap_or(&self.bind_group)
                                } else {
                                    &self.bind_group
                                },
                                &[],
                            );
                            pass.set_bind_group(1, &run.cached.bind_group, &[]);
                            pass.set_bind_group(2, &run.geometry, &[]);
                            pass.draw(0..6, 0..1);
                        }
                    }
                    continue;
                }
                if let Some(image) = self
                    .workspace_image
                    .as_ref()
                    .and_then(|images| images.iter().find(|image| image.source == layer.id))
                {
                    let full_layer = high_zoom
                        || document.has_layer_effects(&layer.id)
                        || workspace_vector_layers.contains(layer.id.as_str());
                    pass.set_pipeline(if full_layer {
                        &self.workspace_full_pipeline
                    } else {
                        &self.workspace_pipeline
                    });
                    pass.set_bind_group(0, &self.bind_group, &[]);
                    pass.set_bind_group(1, &image.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                    if full_layer {
                        continue;
                    }
                }
                if partial_layers.contains(layer.id.as_str()) {
                    if let Some(cache) = self.drag_cache.get(&layer.id) {
                        for run in &cache.runs {
                            pass.set_pipeline(&self.svg_pipeline);
                            pass.set_bind_group(
                                0,
                                if run.selected {
                                    translated_uniforms.as_ref().unwrap_or(&self.bind_group)
                                } else {
                                    &self.bind_group
                                },
                                &[],
                            );
                            pass.set_bind_group(1, &run.cached.bind_group, &[]);
                            pass.draw(0..6, 0..1);
                        }
                    }
                    continue;
                }
                let Some(cached) = self.svg_cache.get(&layer.id) else {
                    continue;
                };
                if deferred_layers.contains(&layer.id) {
                    continue;
                }
                let bind_group = &cached.bind_group;
                pass.set_pipeline(&self.svg_pipeline);
                let uniforms = if translated_layers.contains(layer.id.as_str()) {
                    translated_uniforms.as_ref().unwrap_or(&self.bind_group)
                } else {
                    &self.bind_group
                };
                pass.set_bind_group(0, uniforms, &[]);
                pass.set_bind_group(1, bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
            drop(pass);
            if let Some((_, group)) = &self.channel_target {
                let mut channel_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Channel display"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &surface_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                channel_pass.set_pipeline(&self.channel_pipeline);
                channel_pass.set_bind_group(0, &self.bind_group, &[]);
                channel_pass.set_bind_group(1, group, &[]);
                channel_pass.draw(0..3, 0..1);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Channel independent selection overlays"),
                timestamp_writes: timing_slot
                    .map(|slot| self.gpu_timing.as_ref().unwrap().writes(slot, false)),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if self.onion_visible && !onion_beneath {
                if let Some(skin) = &self.onion_skin {
                    pass.set_pipeline(&self.onion_pipeline);
                    pass.set_bind_group(0, &self.bind_group, &[]);
                    pass.set_bind_group(1, &skin.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                }
            }
            for selection_group in &outline_selections {
                pass.set_pipeline(&self.selection_pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_bind_group(1, selection_group, &[]);
                pass.draw(0..3, 0..1);
            }
            if let Some((buffer, count)) = &frame_overlay {
                pass.set_pipeline(&self.frame_overlay_pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..*count, 0..1);
            }
        }
        if let Some(slot) = timing_slot {
            self.gpu_timing
                .as_ref()
                .unwrap()
                .resolve(slot, &mut encoder);
        }
        drop(encode_part);
        drop(encode_timer);
        drop(encode_stage);
        {
            let _stage = self
                .input_latency
                .as_ref()
                .and_then(|input| input.stage("queue_submit"));
            let _timer = performance::time("queue_submit_host");
            self.queue.submit(Some(encoder.finish()));
        }
        if let Some(slot) = timing_slot {
            self.gpu_timing.as_ref().unwrap().submitted(slot);
        }
        {
            let _stage = self
                .input_latency
                .as_ref()
                .and_then(|input| input.stage("queue_present"));
            let _timer = performance::time("queue_present_host");
            self.queue.present(frame);
        }
        self.presentation_serial = self.presentation_serial.wrapping_add(1);
        if let Some(input) = self.input_latency.as_mut() {
            input.presented(
                timing_slot.map(|slot| self.gpu_timing.as_ref().unwrap().correlation(slot)),
            );
        }
        if let (Some(slot), Some(start)) = (timing_slot, host_frame_start) {
            self.gpu_timing.as_mut().unwrap().record_host(
                slot,
                start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
            );
        }
        #[cfg(feature = "skia")]
        if render_metrics_enabled() {
            let metrics = &self.native_geometry.metrics;
            performance::count("native_geometry_rebuilds", metrics.geometry_builds as u64);
            performance::count("native_bvh_builds", metrics.bvh_builds as u64);
            performance::count("native_bvh_refits", metrics.bvh_refits as u64);
            performance::count("native_svg_generations", metrics.svg_generations as u64);
            performance::count(
                "native_geometry_uploaded_bytes",
                metrics.geometry_upload_bytes,
            );
            performance::count(
                "native_uniform_uploaded_bytes",
                metrics.uniform_upload_bytes as u64,
            );
            performance::count("object_cache_reuses", drag_metrics.object_reuse as u64);
            performance::count("object_cache_builds", drag_metrics.cache_builds as u64);
        }
        if let Some(memory) = self
            .memory_sampler
            .as_mut()
            .and_then(|sampler| sampler.sample())
        {
            eprintln!(
                "lumapaint-process-memory rss_bytes={} peak_rss_bytes={:?}",
                memory.rss_bytes, memory.peak_rss_bytes
            );
            eprintln!(
                "lumapaint-process-published-profile {:?}",
                performance::process_total()
            );
            let (textures, bytes, unknown) = gpu_metrics::cached_texture_capacity();
            #[cfg(feature = "heap-profile")]
            eprintln!(
                "lumapaint-rust-heap {:?}",
                lumapaint_core::heap_profile::snapshot()
            );
            eprintln!("lumapaint-cache-textures count={textures} logical_bytes={bytes} unmeasured={unknown}");
            let (allocations, bytes, allocated, released) = tiled_rgba::pixel_capacity();
            eprintln!("lumapaint-cpu-composite-tiles allocations={allocations} capacity_bytes={bytes} cumulative_allocated_bytes={allocated} cumulative_released_bytes={released}");
        }
        drop(frame_timer);
        if render_metrics_enabled() {
            eprintln!(
                "lumapaint-render-profile {:?}",
                performance::take_and_publish()
            );
        }
        #[cfg(feature = "skia")]
        if render_metrics_enabled() {
            eprintln!(
                "lumapaint-native-preparation {:?}",
                self.native_geometry.metrics
            );
        }
        if (offset != [0.0, 0.0]
            || drag_metrics.committed_journal_objects > 0
            || drag_metrics.committed_legacy_objects > 0)
            && render_metrics_enabled()
        {
            eprintln!(
                "LumaPaint vector-drag object_reuse={} unit_reuse={} partial_reuse={} cache_builds={} full_previews={} upload_bytes={} cache_setup_ms={:.2} full_prepare_upload_ms={:.2} committed_journal_objects={} committed_legacy_objects={} committed_svg_copy_bytes={} committed_uniform_bytes={}",
                drag_metrics.object_reuse,
                drag_metrics.unit_reuse,
                drag_metrics.partial_reuse,
                drag_metrics.cache_builds,
                drag_metrics.full_previews,
                drag_metrics.upload_bytes,
                drag_metrics.cache_setup_ms,
                drag_metrics.full_prepare_upload_ms,
                drag_metrics.committed_journal_objects,
                drag_metrics.committed_legacy_objects,
                drag_metrics.committed_svg_copy_bytes,
                drag_metrics.committed_uniform_bytes,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composed_image_identity_needs_no_svg_copy_and_rejects_stale_or_foreign_state() {
        use lumapaint_core::document::TextSettings;
        use lumapaint_core::vector::VectorText;
        let mut document = Document::default();
        document
            .set_text_object(TextSettings {
                id: None,
                text: VectorText {
                    content: "English 日本語 简体中文".into(),
                    ..Default::default()
                },
                position: [60., 60.],
                color: [0, 0, 0],
            })
            .unwrap();
        let id = document.snapshot().text_objects[0].id.clone();
        document.select_vector_objects(vec![id]).unwrap();
        let token = object_cache_state::SourceIdentity::capture(
            &document,
            document.svg_layers().next().unwrap(),
        );
        assert!(composed_source_matches(
            "",
            Some(token),
            &document,
            document.svg_layers().next().unwrap()
        ));
        let foreign = document.clone();
        assert!(!composed_source_matches(
            "",
            Some(token),
            &foreign,
            foreign.svg_layers().next().unwrap()
        ));
        document.move_selected_vectors(8., 0.).unwrap();
        assert!(!composed_source_matches(
            "",
            Some(token),
            &document,
            document.svg_layers().next().unwrap()
        ));
        let moved = object_cache_state::SourceIdentity::capture(
            &document,
            document.svg_layers().next().unwrap(),
        );
        assert!(composed_source_matches(
            "",
            Some(moved),
            &document,
            document.svg_layers().next().unwrap()
        ));
        document.undo();
        assert!(!composed_source_matches(
            "",
            Some(moved),
            &document,
            document.svg_layers().next().unwrap()
        ));
        let restored = object_cache_state::SourceIdentity::capture(
            &document,
            document.svg_layers().next().unwrap(),
        );
        document.redo();
        assert!(!composed_source_matches(
            "",
            Some(restored),
            &document,
            document.svg_layers().next().unwrap()
        ));
    }

    #[test]
    fn selection_only_redraw_reuses_runs_but_changed_drag_selection_does_not() {
        let old = vec!["long-text".to_string()];
        let new = vec!["other-text".to_string()];
        assert!(object_selection_matches(&old, &new, [0., 0.]));
        assert!(object_selection_matches(&old, &[], [0., 0.]));
        assert!(!object_selection_matches(&old, &new, [1., 0.]));
        assert!(!object_selection_matches(&old, &new, [0., -1.]));
        assert!(object_selection_matches(&old, &old, [10., 5.]));
    }
    #[test]
    fn pasteboard_color_has_independent_linear_uniforms_and_valid_shader() {
        let mut viewport = Viewport::new(800.0, 600.0, 1.0, 1.0, true).unwrap();
        assert_eq!(Renderer::uniforms(viewport).pasteboard, [0.0; 4]);
        viewport.pasteboard_color = Some([255, 128, 0]);
        let uniforms = Renderer::uniforms(viewport);
        assert_eq!(uniforms.pasteboard[0], 1.0);
        assert!((uniforms.pasteboard[1] - 0.21586).abs() < 0.00001);
        assert_eq!(uniforms.pasteboard[2..], [0.0, 1.0]);
        assert_eq!(uniforms.document[2..], [0.0, 0.0]);
        let module = wgpu::naga::front::wgsl::parse_str(concat!(
            include_str!("natural_media.wgsl"),
            "\n",
            include_str!("preview.wgsl")
        ))
        .unwrap();
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn simulation_shader_validates_without_a_gpu() {
        let source = format!(
            "{}\n{}",
            include_str!("selection_common.wgsl"),
            concat!(
                include_str!("natural_media.wgsl"),
                "\n",
                include_str!("brush.wgsl")
            )
        );
        let module = wgpu::naga::front::wgsl::parse_str(&source).unwrap();
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn envelope_sampling_is_distance_based_and_shared_with_gpu() {
        use lumapaint_core::document::{Brush, BrushEnvelope};
        let mut stroke = Stroke {
            tilts: Vec::new(),
            brush: Brush {
                envelope: BrushEnvelope {
                    enabled: true,
                    attack: 10.0,
                    decay: 20.0,
                    sustain: 0.5,
                    hold: 30.0,
                    release: 40.0,
                    dryness: 1.0,
                },
                ..Brush::default()
            },
            points: vec![Point { x: 0.0, y: 20.0 }, Point { x: 200.0, y: 20.0 }],
            pressures: vec![],
            eraser: false,
            clear: false,
            selection: None,
        };
        let cpu = sampled_raster_dabs(&stroke).unwrap();
        let gpu = segments(&stroke, 1.0);
        for (a, b) in cpu.iter().zip(&gpu) {
            assert_eq!(a.weight, b.weight);
            assert_eq!(a.texture, b.texture);
        }
        assert!(gpu
            .iter()
            .filter(|d| d.center_tilt[0] >= 100.0)
            .all(|d| d.weight == 0.0));
        assert!(gpu.iter().any(|d| d.weight > 0.0 && d.texture > 0.0));
        let dense: Vec<_> = (0..=20)
            .map(|i| {
                (
                    Point {
                        x: i as f32 * 10.0,
                        y: 20.0,
                    },
                    1.0,
                    [0.; 2],
                )
            })
            .collect();
        let dense = dabs_along_path(&dense, stroke.brush, 1.0);
        assert_eq!(dense.len(), gpu.len());
        for (a, b) in dense.iter().zip(&gpu) {
            assert!((a.weight - b.weight).abs() < 0.00001);
        }
        stroke.eraser = true;
        assert!(sampled_raster_dabs(&stroke)
            .unwrap()
            .iter()
            .all(|d| d.weight > 0.0 && d.texture == 0.0));
    }

    #[test]
    fn simulation_taper_texture_and_eraser_share_the_tile_sampler() {
        use lumapaint_core::document::{Brush, BrushSimulation};
        let mut stroke = Stroke {
            tilts: Vec::new(),
            eraser: false,
            clear: false,
            selection: None,
            brush: Brush {
                size: 20.0,
                simulation: BrushSimulation::Ink,
                ..Brush::default()
            },
            points: vec![Point { x: 10.0, y: 30.0 }, Point { x: 210.0, y: 30.0 }],
            pressures: vec![1.0, 1.0],
        };
        let ink = sampled_raster_dabs(&stroke).unwrap();
        assert!(ink.first().unwrap().radius < ink[ink.len() / 2].radius * 0.3);
        assert!(ink.last().unwrap().radius < ink[ink.len() / 2].radius * 0.3);
        for simulation in [
            BrushSimulation::Round,
            BrushSimulation::Ink,
            BrushSimulation::Pencil,
            BrushSimulation::DryBrush,
        ] {
            stroke.brush.simulation = simulation;
            let cpu = sampled_raster_dabs(&stroke).unwrap();
            let gpu = segments(&stroke, 1.0);
            assert_eq!(cpu.len(), gpu.len());
            for (cpu, gpu) in cpu.iter().zip(&gpu) {
                assert_eq!(cpu.radius, gpu.radius);
                assert_eq!(cpu.texture, gpu.texture);
                assert_eq!(cpu.weight, gpu.weight);
            }
        }
        stroke.eraser = true;
        stroke.brush.material.enabled = true;
        stroke.brush.envelope.enabled = true;
        assert!(sampled_raster_dabs(&stroke)
            .unwrap()
            .iter()
            .all(|dab| dab.texture == 0.0 && !dab.material.enabled && dab.radius == 10.0));
        assert!(segments(&stroke, 1.0)
            .iter()
            .all(|dab| dab.texture == 0.0 && dab.material[0] == 0.0));
    }

    #[test]
    fn ink_dabs_rotate_with_their_path() {
        use lumapaint_core::document::{Brush, BrushSimulation};
        let mut stroke = Stroke {
            tilts: Vec::new(),
            eraser: false,
            clear: false,
            selection: None,
            brush: Brush {
                size: 20.,
                simulation: BrushSimulation::Ink,
                ..Brush::default()
            },
            points: vec![Point { x: 10., y: 30. }, Point { x: 210., y: 130. }],
            pressures: vec![1., 0.6],
        };
        let original = sampled_raster_dabs(&stroke).unwrap();
        for point in &mut stroke.points {
            (point.x, point.y) = (640. - point.y, point.x);
        }
        let rotated = sampled_raster_dabs(&stroke).unwrap();
        assert_eq!(original.len(), rotated.len());
        for (a, b) in original.iter().zip(&rotated) {
            assert!((b.x - (640. - a.y)).abs() < 0.001);
            assert!((b.y - a.x).abs() < 0.001);
            assert!((b.radius - a.radius).abs() < 0.001);
            assert!((b.weight - a.weight).abs() < 0.001);
            assert_eq!(b.texture, 0.);
        }
    }
    use lumapaint_core::document::Brush;

    #[test]
    fn tiled_preview_renders_only_live_paint_and_keeps_eraser_in_tile() {
        let mut document = Document::default();
        let point = Point { x: 20.0, y: 20.0 };
        document.begin(point, Brush::default()).unwrap();
        document.finish();
        assert_eq!(strokes_for_frame(&document, false, false).len(), 1);
        assert!(strokes_for_frame(&document, true, false).is_empty());

        document.begin(point, Brush::default()).unwrap();
        assert_eq!(strokes_for_frame(&document, false, false).len(), 2);
        assert_eq!(strokes_for_frame(&document, true, false).len(), 1);
        assert!(strokes_for_frame(&document, true, true).is_empty());
        assert_eq!(strokes_for_frame(&document, false, true).len(), 2);
        document.finish();

        document.begin_eraser(point, Brush::default(), 1.0).unwrap();
        assert!(strokes_for_frame(&document, true, false).is_empty());
    }

    #[test]
    fn tile_upload_validation_rejects_partial_bad_batches_before_gpu_writes() {
        let mut document = TiledRasterDocument::new(257, 3).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        let changed = document
            .write_rect("paint", [255, 2, 2, 1], &[200, 0, 0, 255, 0, 0, 200, 255])
            .unwrap()
            .unwrap();
        let uploads = document.prepare_uploads(&changed).unwrap();
        assert!(validate_tile_uploads(257, 3, &uploads).is_ok());
        let batch = ValidatedTileUploads::new((257, 3), uploads.clone()).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.write_count(), 1);
        let write = &batch.writes[0];
        assert_eq!(write.origin, [0, 0]);
        assert_eq!(write.extent, [257, 3]);
        assert_eq!(write.bytes_per_row, 1280);
        assert_eq!(
            &write.pixels[2 * 1280 + 255 * 4..2 * 1280 + 257 * 4],
            &[200, 0, 0, 255, 0, 0, 200, 255]
        );
        let mut invalid = uploads.clone();
        invalid[1].extent = [2, 3];
        assert!(validate_tile_uploads(257, 3, &invalid).is_err());
        assert!(ValidatedTileUploads::new((257, 3), invalid.clone()).is_err());
        invalid[1] = uploads[1].clone();
        invalid[1].pixels.pop();
        assert!(validate_tile_uploads(257, 3, &invalid).is_err());
        assert!(ValidatedTileUploads::new((257, 3), invalid).is_err());
        assert!(
            ValidatedTileUploads::new((257, 3), vec![uploads[0].clone(), uploads[0].clone()])
                .is_err()
        );
    }

    #[test]
    fn tile_uploads_keep_disjoint_runs_separate() {
        let mut document = TiledRasterDocument::new(769, 3).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        let first = document
            .write_rect("paint", [0, 0, 1, 1], &[1, 2, 3, 255])
            .unwrap()
            .unwrap();
        let last = document
            .write_rect("paint", [768, 2, 1, 1], &[4, 5, 6, 255])
            .unwrap()
            .unwrap();
        let mut uploads = document.prepare_uploads(&first).unwrap();
        uploads.extend(document.prepare_uploads(&last).unwrap());
        let batch = ValidatedTileUploads::new((769, 3), uploads).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.write_count(), 2);
        assert_eq!(batch.writes[0].origin, [0, 0]);
        assert_eq!(batch.writes[1].origin, [768, 0]);
    }

    #[test]
    fn tile_dabs_share_gpu_curve_spacing_radius_hardness_and_pressure() {
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: lumapaint_core::document::Brush {
                no_color: false,
                simulation: Default::default(),
                envelope: Default::default(),
                size: 32.0,
                hardness: 0.3,
                color: [20, 80, 200],
                ..Default::default()
            },
            points: vec![
                Point { x: 20.0, y: 20.0 },
                Point { x: 80.0, y: 30.0 },
                Point { x: 120.0, y: 80.0 },
            ],
            pressures: vec![0.2, 0.8, 0.4],
            tilts: Vec::new(),
            selection: None,
        };
        let gpu = segments(&stroke, 1.0);
        let tiled = sampled_raster_dabs(&stroke).unwrap();
        assert_eq!(gpu.len(), tiled.len());
        assert!(tiled.len() > stroke.points.len());
        for (segment, dab) in gpu.iter().zip(&tiled) {
            assert_eq!(
                [dab.x, dab.y],
                [segment.center_tilt[0], segment.center_tilt[1]]
            );
            assert_eq!(dab.radius, segment.radius);
            assert_eq!(dab.hardness, segment.hardness);
            assert_eq!(dab.weight, segment.weight);
        }
        let mut document = TiledRasterDocument::new(128, 128).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        let changed = paint_stroke_into_tiles(&mut document, "paint", &stroke)
            .unwrap()
            .unwrap();
        assert!(!changed.coords.is_empty());
        assert!(document.layers()[0].tiles.allocated_tile_count() > 0);
        document.undo().unwrap();
        assert_eq!(document.layers()[0].tiles.allocated_tile_count(), 0);
        let mask_change = paint_stroke_into_mask(&mut document, "paint", &stroke, 0)
            .unwrap()
            .unwrap();
        assert_eq!(mask_change.coords, changed.coords);
        assert!(document.layers()[0].mask.pixel(20, 20).unwrap() < 255);
        document.undo().unwrap();
        assert_eq!(document.layers()[0].mask.allocated_tile_count(), 0);
    }

    #[test]
    fn spatial_mask_changes_prepare_only_graph_affected_uploads() {
        let mut document = TiledRasterDocument::new(520, 32).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        document
            .write_rect("paint", [250, 4, 20, 1], &[200, 80, 20, 255].repeat(20))
            .unwrap();
        document.set_layer_mask("paint", true, false, 1.0).unwrap();
        document.discard_history();

        let before = document.clone();
        let changed = document
            .write_mask_rect("paint", [255, 4, 2, 1], &[0, 128])
            .unwrap()
            .unwrap();
        let bounded =
            prepare_graph_changed_uploads(&document, &before, &changed, ChangeTarget::Mask)
                .unwrap();
        let full = document.prepare_changed_uploads(&before).unwrap();

        assert_eq!(bounded, full);
        assert_eq!(bounded.len(), 2);
        assert_eq!(bounded[0].coord, TileCoord { x: 0, y: 0 });
        assert_eq!(bounded[1].coord, TileCoord { x: 1, y: 0 });
    }

    #[test]
    fn disabled_spatial_mask_does_not_prepare_output_uploads() {
        let mut document = TiledRasterDocument::new(64, 64).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        document
            .write_rect("paint", [8, 8, 1, 1], &[20, 40, 80, 255])
            .unwrap();
        document.discard_history();
        let before = document.clone();
        let changed = document
            .write_mask_rect("paint", [8, 8, 1, 1], &[0])
            .unwrap()
            .unwrap();

        assert!(
            prepare_graph_changed_uploads(&document, &before, &changed, ChangeTarget::Mask,)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn committed_v1_paint_projects_hidden_pixels_and_layer_settings_without_mutation() {
        use lumapaint_core::document::{Brush, LayerSettings};

        let mut source = Document::default();
        source.begin_selection(Point { x: 10.0, y: 10.0 }, SelectionShape::Rectangle);
        source.extend_selection(Point { x: 40.0, y: 40.0 }, true);
        source
            .begin(
                Point { x: 30.0, y: 30.0 },
                Brush {
                    no_color: false,
                    simulation: Default::default(),
                    envelope: Default::default(),
                    size: 20.0,
                    hardness: 0.5,
                    color: [180, 40, 20],
                    ..Default::default()
                },
            )
            .unwrap();
        source.finish();
        source.deselect();
        source
            .set_layer_settings(LayerSettings {
                id: "layer-1".into(),
                name: "Imported paint".into(),
                opacity: 0.5,
                locked: true,
                alpha_locked: true,
                mask_enabled: true,
                mask_inverted: false,
                mask_density: 0.5,
            })
            .unwrap();
        source.toggle_visibility();
        let source_revision = source.revision();
        let mut projected = project_committed_paint_layer(&source).unwrap();
        let layer = &projected.layers()[0];
        assert_eq!(layer.name, "Imported paint");
        assert!(!layer.visible);
        assert!(layer.locked && layer.alpha_locked);
        assert_eq!(layer.effective_opacity(), 0.25);
        assert!(layer.tiles.pixel(30, 30).unwrap()[3] > 0);
        assert_eq!(layer.tiles.pixel(45, 30), Some([0; 4]));
        assert_eq!(
            projected.composite_tile(lumapaint_core::tiles::TileCoord { x: 0, y: 0 }),
            None
        );
        assert!(projected.undo().unwrap().is_none());
        assert_eq!(source.revision(), source_revision);
        assert_eq!(source.committed_paint_strokes().count(), 1);
    }

    #[test]
    fn doubled_tile_projection_scales_paint_and_stored_selection_together() {
        use lumapaint_core::document::Brush;
        let mut source = Document::default();
        source.begin_selection(Point { x: 10.0, y: 10.0 }, SelectionShape::Rectangle);
        source.extend_selection(Point { x: 40.0, y: 40.0 }, true);
        source
            .begin(
                Point { x: 39.0, y: 30.0 },
                Brush {
                    no_color: false,
                    simulation: Default::default(),
                    envelope: Default::default(),
                    size: 24.0,
                    hardness: 1.0,
                    color: [0, 0, 0],
                    ..Default::default()
                },
            )
            .unwrap();
        source.finish();
        let projected = project_committed_paint_layer_at_scale(&source, 2).unwrap();
        assert_eq!(projected.dimensions(), (1920, 1280));
        let tiles = &projected.layers()[0].tiles;
        assert!(tiles.pixel(76, 60).unwrap()[3] > 0);
        assert_eq!(tiles.pixel(82, 60), Some([0; 4]));
        assert!(project_committed_paint_layer_at_scale(&source, 3).is_err());
    }

    #[test]
    fn appended_stroke_matches_full_projection_at_both_resolutions() {
        use lumapaint_core::document::Brush;
        let mut source = Document::default();
        let brush = Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 32.0,
            hardness: 0.4,
            color: [30, 90, 180],
            ..Default::default()
        };
        source.begin(Point { x: 240.0, y: 240.0 }, brush).unwrap();
        source.extend(Point { x: 300.0, y: 300.0 }).unwrap();
        source.finish();
        let before = source.paint_projection_state();
        for scale in [1, 2] {
            let mut incremental = project_committed_paint_layer_at_scale(&source, scale).unwrap();
            let mut edited = source.clone();
            edited.begin_selection(Point { x: 265.0, y: 220.0 }, SelectionShape::Rectangle);
            edited.extend_selection(Point { x: 330.0, y: 320.0 }, true);
            edited.begin(Point { x: 250.0, y: 300.0 }, brush).unwrap();
            edited.extend(Point { x: 320.0, y: 240.0 }).unwrap();
            edited.finish();
            assert!(before.can_append_one(edited.paint_projection_state()));
            let stroke = edited.committed_paint_strokes().last().unwrap();
            let changed =
                paint_stroke_into_tiles_at_scale(&mut incremental, "layer-1", stroke, scale)
                    .unwrap()
                    .unwrap();
            assert!(!changed.coords.is_empty());
            let rebuilt = project_committed_paint_layer_at_scale(&edited, scale).unwrap();
            assert_eq!(
                incremental.prepare_full_uploads(),
                rebuilt.prepare_full_uploads()
            );
        }
    }

    #[test]
    fn undone_stroke_bounds_cover_every_changed_tile_at_both_resolutions() {
        use lumapaint_core::document::Brush;
        let mut source = Document::default();
        let brush = Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 24.0,
            hardness: 0.25,
            color: [20, 40, 80],
            ..Default::default()
        };
        source.begin(Point { x: 80.0, y: 80.0 }, brush).unwrap();
        source.finish();
        source.begin(Point { x: 255.0, y: 280.0 }, brush).unwrap();
        source.extend(Point { x: 520.0, y: 350.0 }).unwrap();
        source.finish();
        for scale in [1, 2] {
            let before = project_committed_paint_layer_at_scale(&source, scale).unwrap();
            let mut undone = source.clone();
            undone.undo();
            let removed = undone.last_undone_paint_stroke().unwrap();
            let coords =
                stroke_candidate_tile_coords_at_scale(removed, source.dimensions(), scale).unwrap();
            let after = project_committed_paint_layer_at_scale(&undone, scale).unwrap();
            let graph = ProcessingGraph::project_raster(&after).unwrap();
            let output_coords = graph
                .affected_output_tiles(
                    &TileInvalidation {
                        layer_id: after.layers()[0].id.clone(),
                        coords: coords.clone(),
                    },
                    ChangeTarget::Source,
                    after.dimensions(),
                )
                .unwrap();
            let all = after.prepare_changed_uploads(&before).unwrap();
            let bounded = after
                .prepare_changed_uploads_in_coords(&before, &output_coords)
                .unwrap();
            assert!(!all.is_empty());
            assert_eq!(bounded, all);
            assert_eq!(output_coords, coords);
            assert!(!coords.contains(&TileCoord { x: 0, y: 0 }));
        }
    }

    #[test]
    fn appearance_updates_match_full_projection_without_replaying_strokes() {
        use lumapaint_core::document::{Brush, LayerSettings};
        let mut source = Document::default();
        source
            .begin(Point { x: 260.0, y: 260.0 }, Brush::default())
            .unwrap();
        source.finish();
        for scale in [1, 2] {
            let mut edited = source.clone();
            let mut projected = project_committed_paint_layer_at_scale(&edited, scale).unwrap();
            for (opacity, mask_enabled, mask_density, visible, expect_empty) in [
                (0.5, false, 1.0, true, false),
                (0.5, true, 0.4, true, false),
                (0.5, true, 0.4, false, false),
                (0.25, true, 0.4, false, true),
                (0.25, true, 0.4, true, false),
            ] {
                edited
                    .set_layer_settings(LayerSettings {
                        id: "layer-1".into(),
                        name: "Layer 1".into(),
                        opacity,
                        locked: false,
                        alpha_locked: false,
                        mask_enabled,
                        mask_inverted: false,
                        mask_density,
                    })
                    .unwrap();
                if edited.snapshot().layers[0].visible != visible {
                    edited.toggle_visibility();
                }
                let uploads = update_projected_paint_appearance(
                    &mut projected,
                    edited.paint_projection_state(),
                )
                .unwrap();
                assert_eq!(uploads.is_empty(), expect_empty);
                let rebuilt = project_committed_paint_layer_at_scale(&edited, scale).unwrap();
                assert_eq!(
                    projected.prepare_full_uploads(),
                    rebuilt.prepare_full_uploads()
                );
            }
        }
    }

    #[test]
    fn empty_paint_layer_settings_do_not_create_gpu_uploads() {
        use lumapaint_core::document::LayerSettings;
        let mut source = Document::default();
        let mut projected = project_committed_paint_layer_at_scale(&source, 1).unwrap();
        source
            .set_layer_settings(LayerSettings {
                id: "layer-1".into(),
                name: "Layer 1".into(),
                opacity: 0.5,
                locked: false,
                alpha_locked: false,
                mask_enabled: true,
                mask_inverted: false,
                mask_density: 0.5,
            })
            .unwrap();
        let uploads =
            update_projected_paint_appearance(&mut projected, source.paint_projection_state())
                .unwrap();
        assert!(uploads.is_empty());
        assert_eq!(
            projected.prepare_full_uploads(),
            project_committed_paint_layer_at_scale(&source, 1)
                .unwrap()
                .prepare_full_uploads()
        );
    }

    #[test]
    fn partial_drag_cache_is_used_only_while_raster_runs_stay_separate() {
        let bounds = [
            (false, Some([10, 10, 20, 20])),
            (true, Some([40, 10, 50, 20])),
            (false, Some([70, 10, 80, 20])),
        ];
        assert!(bounds_are_separate(&bounds, [0.0, 0.0]));
        assert!(!bounds_are_separate(&bounds, [-25.0, 0.0]));
        assert!(!bounds_are_separate(&bounds, [25.0, 0.0]));
        assert!(bounds_are_separate(&bounds, [0.0, 25.0]));
        let mut pixels = vec![0; 4 * 4 * 4];
        pixels[4 * (2 * 4 + 1) + 3] = 255;
        assert_eq!(alpha_bounds(&pixels, (4, 4)), Some([1, 2, 2, 3]));
    }

    fn separated_drag_document() -> Document {
        use lumapaint_core::vector::{
            FillRule, VectorObject, VectorObjectKind, VectorPaint, VectorPath,
        };
        let mut document = Document::default();
        let layer_id = document.add_vector_layer().unwrap();
        for (id, x, color) in [
            ("moving", 20.0, [255, 0, 0, 255]),
            ("still", 150.0, [0, 0, 255, 255]),
        ] {
            document
                .upsert_vector_object(
                    &layer_id,
                    VectorObject {
                        live_corners: None,
                        rectangle_radii: None,
                        opacity: 1.0,
                        blend_mode: "normal".into(),
                        id: id.into(),
                        name: id.into(),
                        group_path: Vec::new(),
                        clipping_group: None,
                        bounds_reset: false,
                        text: None,
                        path: VectorPath {
                            data: "M 0 0 H 30 V 30 H 0 Z".into(),
                            fill_rule: FillRule::NonZero,
                        },
                        transform: [1.0, 0.0, 0.0, 1.0, x, 20.0],
                        image_frame: None,
                        fill_gradient: None,
                        stroke_gradient: None,
                        fill: Some(VectorPaint {
                            registration: false,
                            color,
                        }),
                        stroke: None,
                        stroke_style: Default::default(),
                        stroke_width: 0.0,
                        visible: true,
                        kind: VectorObjectKind::Rectangle,
                        control_points: vec![[0.0, 0.0], [30.0, 30.0]],
                    },
                )
                .unwrap();
        }
        document
            .select_vector_objects(vec!["moving".into()])
            .unwrap();
        document
    }

    #[test]
    fn retained_drag_reuses_stationary_and_whole_layers_but_rejects_partial_selection() {
        let mut doc = separated_drag_document();
        let layer = doc.svg_layers().next().unwrap();
        assert_eq!(retained_drag_selection(&doc, layer, false, true), None);
        doc.select_vector_objects(vec!["moving".into(), "still".into()])
            .unwrap();
        let layer = doc.svg_layers().next().unwrap();
        assert_eq!(
            retained_drag_selection(&doc, layer, false, true),
            Some(true)
        );
        assert_eq!(retained_drag_selection(&doc, layer, false, false), None);
        doc.select_vector_objects(vec![]).unwrap();
        let layer = doc.svg_layers().next().unwrap();
        assert_eq!(
            retained_drag_selection(&doc, layer, true, false),
            Some(false)
        );
    }
    #[test]
    fn retained_text_pixels_translate_without_reflow() {
        use lumapaint_core::{document::TextSettings, vector::VectorText};
        let mut doc = Document::default();
        doc.set_text_object(TextSettings {
            id: None,
            text: VectorText {
                content: "日本語 English 中文".into(),
                ..Default::default()
            },
            position: [50., 50.],
            color: [50, 60, 100],
        })
        .unwrap();
        let id = doc.snapshot().text_objects[0].id.clone();
        doc.select_vector_objects(vec![id]).unwrap();
        let layer = doc.svg_layers().find(|layer| layer.vector_layer).unwrap();
        assert_eq!(
            retained_drag_selection(&doc, layer, false, true),
            Some(true)
        );
        let raster = vector::rasterize_svg(&layer.source, 960, 640).unwrap();
        let mut shifted = vec![0; raster.pixels.len()];
        for y in 0..633usize {
            for x in 0..947usize {
                let from = (y * 960 + x) * 4;
                let to = ((y + 7) * 960 + x + 13) * 4;
                shifted[to..to + 4].copy_from_slice(&raster.pixels[from..from + 4]);
            }
        }
        let translated = doc
            .translated_vector_layer(layer, 13., 7.)
            .unwrap()
            .unwrap();
        assert_eq!(
            shifted,
            vector::rasterize_svg(&translated.source, 960, 640)
                .unwrap()
                .pixels
        );
    }
    #[test]
    fn separated_vector_drag_runs_match_full_preview_pixels() {
        let document = separated_drag_document();
        let layer_id = document.svg_layers().next().unwrap().id.clone();
        let layer = document
            .svg_layers()
            .find(|layer| layer.id == layer_id)
            .unwrap();
        let runs = document.vector_drag_runs(layer).unwrap();
        let full = document
            .translated_vector_layer(layer, 15.0, 0.0)
            .unwrap()
            .unwrap();
        let expected = vector::rasterize_svg(&full.source, 960, 640)
            .unwrap()
            .pixels;
        let mut combined = vec![0u8; expected.len()];
        for (selected, part) in runs {
            let raster = vector::rasterize_svg(&part.source, 960, 640).unwrap();
            for y in 0..640usize {
                for x in 0..960usize {
                    let source = (y * 960 + x) * 4;
                    if raster.pixels[source + 3] == 0 {
                        continue;
                    }
                    let target_x = x + if selected { 15 } else { 0 };
                    let target = (y * 960 + target_x) * 4;
                    assert_eq!(combined[target + 3], 0);
                    combined[target..target + 4]
                        .copy_from_slice(&raster.pixels[source..source + 4]);
                }
            }
        }
        assert_eq!(combined, expected);
    }

    #[test]
    #[ignore = "Diagnostic CPU benchmark; run explicitly with --ignored --nocapture"]
    fn vector_drag_raster_cost_diagnostic() {
        let document = separated_drag_document();
        let layer = document.svg_layers().next().unwrap();
        let offsets = (0..24).map(|step| [step as f32 * 3.0, 0.0]);
        let started = std::time::Instant::now();
        let mut full_bytes = 0usize;
        for offset in offsets {
            let preview = document
                .translated_vector_layer(layer, offset[0], offset[1])
                .unwrap()
                .unwrap();
            full_bytes += vector::rasterize_svg(&preview.source, 960, 640)
                .unwrap()
                .pixels
                .len();
        }
        let full_time = started.elapsed();
        let started = std::time::Instant::now();
        let cached_bytes: usize = document
            .vector_drag_runs(layer)
            .unwrap()
            .iter()
            .map(|(_, run)| {
                vector::rasterize_svg(&run.source, 960, 640)
                    .unwrap()
                    .pixels
                    .len()
            })
            .sum();
        let cache_time = started.elapsed();
        assert!(cached_bytes < full_bytes);
        eprintln!(
            "24 drag offsets: full CPU raster {:.2} ms, {} MiB; split cache setup {:.2} ms, {} MiB",
            full_time.as_secs_f64() * 1000.0,
            full_bytes / (1024 * 1024),
            cache_time.as_secs_f64() * 1000.0,
            cached_bytes / (1024 * 1024)
        );
    }

    #[test]
    fn prepared_svg_keeps_identity_and_applies_effective_opacity() {
        let layer = SvgLayer {
            motion_scene: None,
            edfx: None,
            id: "layer-1".into(),
            name: "Sample".into(),
            visible: true,
            opacity: 0.5,
            locked: false,
            alpha_locked: false,
            mask_enabled: true,
            mask_inverted: false,
            mask_density: 0.5,
            source: "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><rect width='8' height='8' fill='red'/></svg>".into(),
            paint_layer: false,
            vector_layer: false,
            vector_objects: Vec::new(),
        };
        let prepared = prepare_svg_layer(&layer, 8, 8).unwrap();
        assert_eq!(prepared.id, layer.id);
        assert_eq!(prepared.source, layer.source);
        assert_eq!(prepared.opacity, 0.25);
        assert_eq!(prepared.size, (8, 8));
        assert_eq!(prepared.pixels.len(), 8 * 8 * 4);
        assert_eq!(&prepared.pixels[4 * (4 * 8 + 4)..][..4], &[64, 0, 0, 64]);
    }

    #[test]
    fn brush_curve_interpolation_preserves_endpoints_and_adds_smooth_samples() {
        let points = [
            Point { x: 0.0, y: 10.0 },
            Point { x: 10.0, y: 0.0 },
            Point { x: 20.0, y: 10.0 },
        ];
        let smoothed = smooth_points(&points, &[0.25, 0.5, 1.0], &[]);
        assert!(smoothed.len() > points.len());
        assert_eq!((smoothed[0].0.x, smoothed[0].0.y), (0.0, 10.0));
        assert_eq!(smoothed[0].1, 0.25);
        let last = smoothed.last().unwrap();
        assert!((last.0.x - 20.0).abs() < 0.001);
        assert!((last.0.y - 10.0).abs() < 0.001);
        assert!((last.1 - 1.0).abs() < 0.001);
        assert!(smoothed.iter().any(|point| point.0.y < 1.0));
    }

    #[test]
    fn pressure_responses_share_cpu_gpu_dabs_and_opacity() {
        use lumapaint_core::{
            pressure::{Response, Settings},
            tiles::{TileCoord, TiledRasterDocument},
        };
        let mut stroke = Stroke {
            tilts: Vec::new(),
            brush: lumapaint_core::document::Brush {
                size: 32.,
                ..Default::default()
            },
            points: vec![Point { x: 32., y: 32. }],
            pressures: vec![0.5],
            eraser: false,
            clear: false,
            selection: None,
        };
        stroke.brush.pressure.size = Response {
            minimum: 0.,
            points: [0., 0.1, 0.3, 0.6, 1.],
            ..Response::default()
        };
        let dabs = sampled_raster_dabs(&stroke).unwrap();
        assert!((dabs[0].radius - 4.8).abs() < 1e-5);
        let gpu = segments(&stroke, 1.);
        assert_eq!(gpu[0].radius, dabs[0].radius);
        assert_eq!(gpu[0].weight, dabs[0].weight);
        stroke.brush.pressure.size.enabled = false;
        stroke.brush.pressure.opacity = Response {
            minimum: 0.,
            ..Response::default()
        };
        let mut alphas = vec![];
        for p in [0., 0.25, 0.5, 1.] {
            stroke.pressures = vec![p];
            let mut tiles = TiledRasterDocument::new(64, 64).unwrap();
            tiles.add_layer("ink".into(), "Ink".into()).unwrap();
            paint_stroke_into_tiles(&mut tiles, "ink", &stroke).unwrap();
            let alpha = tiles
                .composite_tile(TileCoord { x: 0, y: 0 })
                .map_or(0, |pixels| {
                    pixels[(32 * lumapaint_core::tiles::TILE_SIZE as usize + 32) * 4 + 3]
                });
            alphas.push(alpha);
        }
        assert_eq!(alphas[0], 0);
        assert!((alphas[1] as i32 - 64).abs() <= 4, "{alphas:?}");
        assert!((alphas[2] as i32 - 128).abs() <= 4, "{alphas:?}");
        assert!(alphas[3] > 250);
        stroke.brush.pressure = Settings::default();
        stroke.brush.pressure.size.minimum = 0.;
        stroke.pressures = vec![0.];
        assert!(sampled_raster_dabs(&stroke)
            .unwrap()
            .iter()
            .all(|d| d.weight == 0.));
        for p in [0., 0.0001, 0.01] {
            stroke.brush.size = 512.;
            stroke.pressures = vec![p];
            let mut tiles = TiledRasterDocument::new(64, 64).unwrap();
            tiles.add_layer("ink".into(), "Ink".into()).unwrap();
            paint_stroke_into_tiles(&mut tiles, "ink", &stroke).unwrap();
        }
    }
    #[test]
    fn pressure_changes_brush_radius_along_the_stroke() {
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: lumapaint_core::document::Brush {
                simulation: Default::default(),
                envelope: Default::default(),
                size: 40.0,
                ..Default::default()
            },
            points: vec![Point { x: 10.0, y: 10.0 }, Point { x: 110.0, y: 10.0 }],
            pressures: vec![0.25, 1.0],
            tilts: Vec::new(),
            selection: None,
        };
        let dabs = segments(&stroke, 1.0);
        assert!(dabs.first().unwrap().radius < 6.0);
        assert!(dabs.last().unwrap().radius > 19.0);
    }

    #[test]
    fn document_center_is_stable_at_retina_and_zoom() {
        let viewport = Viewport::new(800.0, 500.0, 2.0, 2.0, true).unwrap();
        let point = viewport.document_point(400.0, 250.0);
        assert_eq!((point.x, point.y), (480.0, 320.0));
    }

    #[test]
    fn absolute_zoom_reaches_64000_percent_independent_of_fit_and_retina() {
        for scale in [1.0, 2.0] {
            for dimensions in [(960, 640), (8192, 8192)] {
                let viewport = Viewport::new(800.0, 500.0, scale, 1.0, false)
                    .unwrap()
                    .with_document(dimensions.0, dimensions.1, CanvasColor::White)
                    .unwrap();
                let anchor = viewport.document_point(250.0, 170.0);
                let zoomed =
                    viewport.zoom_around(250.0, 170.0, MAX_SCREEN_ZOOM / viewport.fit_zoom());
                assert!((zoomed.screen_zoom() - 640.0).abs() < 0.001);
                let after = zoomed.document_point(250.0, 170.0);
                assert!((after.x - anchor.x).abs() < 0.001);
                assert!((after.y - anchor.y).abs() < 0.001);
                assert!(zoomed.pan_x.abs() > 8192.0);
                assert!(zoomed.with_pan(zoomed.pan_x, zoomed.pan_y).is_ok());
                let one_to_one = viewport.with_screen_zoom(1.0);
                let p = one_to_one.document_point(250.0, 170.0);
                let q = one_to_one.document_point(251.0, 170.0);
                assert!((q.x - p.x - 1.0).abs() < 0.001);
            }
        }
        assert!(Viewport::new(800.0, 500.0, 1.0, 64000.0, false).is_ok());
        assert!(Viewport::new(800.0, 500.0, 1.0, 64001.0, false).is_err());
    }

    #[test]
    fn pan_offset_moves_document_and_pointer_mapping_together() {
        let viewport = Viewport::new(800.0, 500.0, 2.0, 2.0, true)
            .unwrap()
            .with_pan(40.0, -20.0)
            .unwrap();
        let point = viewport.document_point(440.0, 230.0);
        assert!((point.x - WIDTH * 0.5).abs() < 0.001);
        assert!((point.y - HEIGHT * 0.5).abs() < 0.001);
    }

    #[test]
    fn zoom_around_keeps_clicked_document_point_under_pointer() {
        let viewport = Viewport::new(800.0, 500.0, 2.0, 1.0, true)
            .unwrap()
            .with_pan(35.0, -18.0)
            .unwrap();
        let anchor = (270.0, 190.0);
        let before = viewport.document_point(anchor.0, anchor.1);
        let zoomed = viewport.zoom_around(anchor.0, anchor.1, 1.25);
        let after = zoomed.document_point(anchor.0, anchor.1);
        assert!((before.x - after.x).abs() < 0.001);
        assert!((before.y - after.y).abs() < 0.001);
        assert_eq!(zoomed.zoom, 1.25);
    }

    #[test]
    fn custom_document_size_controls_pointer_mapping() {
        let viewport = Viewport::new(800.0, 500.0, 1.0, 1.0, false)
            .unwrap()
            .with_document(434, 418, CanvasColor::White)
            .unwrap();
        let point = viewport.document_point(400.0, 250.0);
        assert_eq!((point.x, point.y), (217.0, 209.0));
    }

    #[test]
    fn retina_dimensions_preserve_logical_size() {
        let viewport = Viewport::new(641.5, 300.0, 2.0, 1.0, false).unwrap();
        assert_eq!((viewport.width, viewport.height), (1283, 600));
        assert_eq!(viewport.scale, 2.0);
    }

    #[test]
    fn tile_resolution_accounts_for_fit_zoom_and_retina_scale() {
        let base = Viewport::new(1024.0, 768.0, 1.0, 960.0 / 976.0, false).unwrap();
        let reduced = Viewport::new(1024.0, 768.0, 1.0, 0.5, false).unwrap();
        let retina = Viewport::new(512.0, 384.0, 2.0, 1.0, false).unwrap();
        assert_eq!(base.recommended_tile_preview_scale(), 1);
        assert_eq!(reduced.recommended_tile_preview_scale(), 1);
        assert_eq!(retina.recommended_tile_preview_scale(), 1);
        assert_eq!(base.compatible_tile_preview_scale(), Some(1));
        assert_eq!(reduced.compatible_tile_preview_scale(), None);
        assert_eq!(retina.compatible_tile_preview_scale(), Some(1));
        let enlarged = Viewport::new(1024.0, 768.0, 1.0, 2.0, false).unwrap();
        assert_eq!(enlarged.recommended_tile_preview_scale(), 2);
        assert_eq!(enlarged.compatible_tile_preview_scale(), Some(2));
    }

    #[test]
    fn invalid_and_oversized_viewports_are_rejected_before_allocation() {
        for width in [0.0, -1.0, f64::NAN, f64::INFINITY, 8193.0] {
            assert!(Viewport::new(width, 300.0, 1.0, 1.0, false).is_err());
        }
        assert!(Viewport::new(5000.0, 300.0, 2.0, 1.0, false).is_err());
        assert!(Viewport::new(300.0, 300.0, 0.0, 1.0, false).is_err());
        assert!(Viewport::new(300.0, 300.0, 1.0, 0.0, false).is_err());
    }

    #[test]
    fn svg_validation_rasterizes_vector_content() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><circle cx="20" cy="10" r="8" fill="#538fd2"/></svg>"##;
        let pixels = rasterize_svg(svg, WIDTH as u32, HEIGHT as u32).unwrap();
        assert_eq!(pixels.len(), WIDTH as usize * HEIGHT as usize * 4);
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
        assert!(validate_svg("not svg").is_err());
    }
}

#[cfg(test)]
mod gpu_tests;

#[cfg(test)]
mod clipboard_pixel_tests {
    use super::*;
    #[test]
    fn cut_clears_only_selected_pixels_and_allows_repainting() {
        use lumapaint_core::document::{
            Brush, Point, Selection, SelectionOperation, SelectionRegion, SelectionShape,
        };
        let mut selection = Selection::new(SelectionShape::Rectangle, [8., 8., 24., 24.]);
        selection.regions.push(SelectionRegion {
            paint: None,
            points: Vec::new(),
            radius: 0.,
            shape: SelectionShape::Ellipse,
            bounds: [16., 16., 8., 8.],
            operation: SelectionOperation::Subtract,
        });
        let mut document = TiledRasterDocument::new(64, 64).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        document
            .write_rect("paint", [0, 0, 64, 64], &vec![255; 64 * 64 * 4])
            .unwrap();
        let stroke = Stroke {
            eraser: true,
            clear: true,
            brush: Brush::default(),
            points: vec![Point { x: 0., y: 0. }],
            pressures: vec![1.],
            tilts: Vec::new(),
            selection: Some(selection),
        };
        paint_stroke_into_tiles(&mut document, "paint", &stroke).unwrap();
        assert_eq!(document.layers()[0].tiles.pixel(10, 10).unwrap(), [0; 4]);
        assert_eq!(document.layers()[0].tiles.pixel(20, 20).unwrap(), [255; 4]);
        assert_eq!(document.layers()[0].tiles.pixel(40, 40).unwrap(), [255; 4]);
        document.undo().unwrap();
        assert_eq!(document.layers()[0].tiles.pixel(10, 10).unwrap(), [255; 4]);
        document.redo().unwrap();
        assert_eq!(document.layers()[0].tiles.pixel(10, 10).unwrap(), [0; 4]);
        let mut paint = stroke.clone();
        paint.clear = false;
        paint.eraser = false;
        paint.selection = None;
        paint.points = vec![Point { x: 10., y: 10. }];
        paint_stroke_into_tiles(&mut document, "paint", &paint).unwrap();
        assert!(document.layers()[0].tiles.pixel(10, 10).unwrap()[3] > 0);
        let png = vector::clipboard_png(1, 1, vec![128, 0, 0, 128]).unwrap();
        assert_eq!(vector::clipboard_png_size(&png).unwrap(), (1, 1));
    }
}

#[cfg(test)]
mod svg_upload_tests {
    use super::{changed_svg_rect, svg_rect_source};
    #[test]
    fn rectangles_restore_exact_pixels_including_cleared_and_edge_pixels() {
        let stride = 8 * 4;
        for changes in [
            vec![(1, 2), (5, 4)],
            vec![(7, 5)],
            vec![(0, 0), (7, 5)],
            vec![(3, 2)],
        ] {
            let mut old = vec![0; stride * 6];
            let mut new = old.clone();
            let (x, y) = changes[0];
            old[y * stride + x * 4] = 255;
            for &(x, y) in &changes {
                new[y * stride + x * 4 + 3] = 1;
            }
            let rect = changed_svg_rect(&old, &new, stride).unwrap();
            let source = svg_rect_source(&new, stride, rect);
            let [x, y, w, h] = rect;
            assert_eq!(source.len(), (h - 1) * stride + w * 4);
            assert_eq!(source.as_ptr(), new[y * stride + x * 4..].as_ptr());
            for row in 0..h {
                let start = (y + row) * stride + x * 4;
                old[start..start + w * 4]
                    .copy_from_slice(&source[row * stride..row * stride + w * 4]);
            }
            assert_eq!(old, new);
            assert_eq!(changed_svg_rect(&old, &new, stride), None);
        }
    }
    #[test]
    fn small_edit_uploads_only_its_rectangle_and_missing_cache_uploads_all() {
        let old = vec![0; 1024 * 1024 * 4];
        let mut new = old.clone();
        for y in 500..520 {
            for x in 400..430 {
                new[(y * 1024 + x) * 4 + 3] = 255;
            }
        }
        let rect = changed_svg_rect(&old, &new, 4096).unwrap();
        assert_eq!(rect, [400, 500, 30, 20]);
        assert_eq!(svg_rect_source(&new, 4096, rect).len(), 19 * 4096 + 120);
        assert_eq!(changed_svg_rect(&[], &new, 4096), Some([0, 0, 1024, 1024]));
    }
}

#[cfg(test)]
mod object_translation_tests {
    use super::*;
    use lumapaint_core::document::TextSettings;
    use lumapaint_core::vector::VectorText;
    #[test]
    fn committed_translation_reuses_geometry_but_rejects_content_or_shape_changes() {
        let mut document = Document::default();
        document
            .set_text_object(TextSettings {
                id: None,
                text: VectorText {
                    content: "日本語 English 简体中文\n".into(),
                    ..Default::default()
                },
                position: [40., 50.],
                color: [0, 0, 0],
            })
            .unwrap();
        let first = document.svg_layers().next().unwrap().vector_objects[0].clone();
        let mut second = first.clone();
        second.id = "second".into();
        second.transform[4] = 200.;
        let old = vec![first, second];
        let selected = old
            .iter()
            .map(|object| object.id.clone())
            .collect::<Vec<_>>();
        let mut moved = old.clone();
        for object in &mut moved {
            object.transform[4] += 12.;
            object.transform[5] -= 4.;
        }
        assert_eq!(
            uniform_object_translation(&old, &moved, &selected),
            Some([12., -4.])
        );
        assert_eq!(
            uniform_object_translation(&moved, &old, &selected),
            Some([-12., 4.])
        );
        let mut changed = moved.clone();
        changed[0].text.as_mut().unwrap().font_size = 80.;
        assert_eq!(uniform_object_translation(&old, &changed, &selected), None);
        changed = moved.clone();
        changed[0].transform[0] = 2.;
        assert_eq!(uniform_object_translation(&old, &changed, &selected), None);
        changed = moved.clone();
        changed[0].transform[4] += 1.;
        assert_eq!(uniform_object_translation(&old, &changed, &selected), None);
        assert_eq!(
            uniform_object_translation(&old, &moved, &selected[..1]),
            None
        );
        moved.reverse();
        assert_eq!(uniform_object_translation(&old, &moved, &selected), None);
    }
}

mod effects_display;
mod layer_effects_gpu;
pub mod screentone;

/// Adjust premultiplied renderer pixels without changing alpha or model source data.
pub fn apply_layer_effects(
    pixels: &mut [u8],
    effects: &lumapaint_core::layer_effects::LayerEffects,
) {
    if !effects.enabled {
        return;
    }
    if layer_effects_gpu::apply(pixels, effects) {
        return;
    }
    apply_layer_effects_cpu(pixels, effects);
}
// Only workspace revisions may identify immutable raster sources.
fn apply_layer_effects_source(
    pixels: &mut [u8],
    effects: &lumapaint_core::layer_effects::LayerEffects,
    revision: u64,
) {
    if effects.enabled && !layer_effects_gpu::apply_source(pixels, effects, Some(revision)) {
        apply_layer_effects_cpu(pixels, effects);
    }
}

fn apply_layer_effects_cpu(
    pixels: &mut [u8],
    effects: &lumapaint_core::layer_effects::LayerEffects,
) {
    let prepared = (pixels.len() >= 256).then(|| effects.prepare());
    for p in pixels.as_chunks_mut::<4>().0 {
        if p[3] == 0 {
            continue;
        }
        let alpha = u32::from(p[3]);
        let straight =
            [0, 1, 2].map(|i| ((u32::from(p[i]) * 255 + alpha / 2) / alpha).min(255) as u8);
        let pixel = [straight[0], straight[1], straight[2], p[3]];
        let adjusted = prepared
            .as_ref()
            .map_or_else(|| effects.apply(pixel), |e| e.apply(pixel));
        for i in 0..3 {
            p[i] = ((u32::from(adjusted[i]) * alpha + 127) / 255) as u8;
        }
    }
}

pub mod paint_bucket;

pub mod selection_tools;

pub mod retouch;

#[cfg(test)]
mod effects_plan_tests {
    #[test]
    fn prepared_batches_match_reference_premultiplied_pixels_and_small_samples() {
        use lumapaint_core::layer_effects::LayerEffects;
        let mut e = LayerEffects {
            enabled: true,
            values: [1.2, 25., -35., 20., 10., -15., 30., -20., 25., -15.],
            ..Default::default()
        };
        e.curves = std::array::from_fn(|_| {
            vec![[0., 0.], [0.12, 0.22], [0.4, 0.33], [0.75, 0.88], [1., 1.]]
        });
        e.mixer[0] = [30., 25., -15.];
        e.grading = [[30., 20., -5.], [210., 10., 5.], [300., 15., 0.]];
        for count in [1, 64, 8192] {
            let mut pixels: Vec<u8> = (0..count as u32)
                .flat_map(|i| {
                    let v = i.wrapping_mul(2654435761);
                    let a = [0u8, 1, 64, 128, 255][i as usize % 5];
                    [v as u8, (v >> 8) as u8, (v >> 16) as u8]
                        .map(|c| (u16::from(c) * u16::from(a) / 255) as u8)
                        .into_iter()
                        .chain([a])
                })
                .collect();
            let mut expected = pixels.clone();
            for p in expected.as_chunks_mut::<4>().0 {
                let a = u32::from(p[3]);
                if a == 0 {
                    continue;
                }
                let adjusted = e.apply([
                    ((u32::from(p[0]) * 255 + a / 2) / a).min(255) as u8,
                    ((u32::from(p[1]) * 255 + a / 2) / a).min(255) as u8,
                    ((u32::from(p[2]) * 255 + a / 2) / a).min(255) as u8,
                    p[3],
                ]);
                for c in 0..3 {
                    p[c] = ((u32::from(adjusted[c]) * a + 127) / 255) as u8;
                }
            }
            super::apply_layer_effects(&mut pixels, &e);
            assert!(pixels == expected, "batch length={count}");
        }
    }
}

#[cfg(test)]
mod animation_tests;

#[cfg(test)]
mod brush_settings_tests;

pub fn process_rss_bytes() -> Option<u64> {
    process_memory::current_rss()
}

#[cfg(all(test, feature = "skia"))]
mod motion_raster_tests {
    use super::*;
    use lumapaint_core::{
        document::TextSettings,
        motion::{self, Clip},
        vector::{VectorObject, VectorText},
    };

    fn artwork() -> (Document, String, String) {
        let mut doc = Document::default();
        let shape = doc.add_vector_layer().unwrap();
        let object:VectorObject=serde_json::from_value(serde_json::json!({"id":"motion-shape","name":"Motion shape","path":{"data":"M20 20H120V100H20Z","fillRule":"nonZero"},"kind":"rectangle","controlPoints":[[20,20],[120,100]],"transform":[1,0,0,1,0,0],"fill":{"color":[200,40,60,255]},"stroke":null,"strokeWidth":0,"visible":true})).unwrap();
        doc.upsert_vector_object(&shape, object).unwrap();
        doc.set_text_object(TextSettings {
            id: None,
            text: VectorText {
                content: "Motion 日本語 中文".into(),
                font_size: 24.,
                box_width: 220.,
                ..Default::default()
            },
            position: [20., 40.],
            color: [20, 60, 220],
        })
        .unwrap();
        let text = doc
            .svg_layers()
            .find(|l| l.vector_objects.iter().any(|o| o.text.is_some()))
            .unwrap()
            .id
            .clone();
        (doc, shape, text)
    }
    fn frame(doc: &Document, layer: &str, frame: u32) -> Vec<u8> {
        let mut preview = doc.clone_for_rendering();
        preview.evaluate_animation_with_outlines(doc, frame, Some(&text_outlines::outline));
        let pixels = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rasterize_svg(
                &preview.svg_layers().find(|l| l.id == layer).unwrap().source,
                128,
                128,
            )
        }))
        .unwrap_or_else(|_| {
            panic!(
                "Motion raster panic at frame {frame}: {}",
                doc.animation().tracks[layer].motions[0].preset
            )
        })
        .unwrap();
        pixels
    }
    #[test]
    fn motion_wipe_has_empty_half_and_complete_raster_and_native_round_trip() {
        let (mut doc, layer, _) = artwork();
        doc.set_motion_clip(
            &layer,
            Clip {
                id: "wipe".into(),
                preset: "mask-wipe".into(),
                duration: 60,
                curve: Some(motion::Curve::Linear),
                ..Default::default()
            },
        )
        .unwrap();
        let count = |pixels: Vec<u8>| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 0)
                .count()
        };
        let start = count(frame(&doc, &layer, 0));
        let middle = count(frame(&doc, &layer, 29));
        let end = count(frame(&doc, &layer, 59));
        assert_eq!(start, 0);
        assert!(middle > 0 && middle < end, "{start} {middle} {end}");
        let bytes = lumapaint_formats::native::encode_state(&doc.document_state()).unwrap();
        let loaded = lumapaint_formats::native::decode(&bytes).unwrap();
        assert_eq!(frame(&doc, &layer, 29), frame(&loaded, &layer, 29));
    }
    #[test]
    fn every_reference_program_rasterizes_and_text_outlines_are_visible() {
        let (source, shape, text) = artwork();
        let mut unchanged = Vec::new();
        for preset in &motion::catalog().presets {
            let mut doc = source.clone();
            let layer = if preset.category.starts_with("tx-")
                || preset.operations.iter().any(|op| {
                    matches!(
                        op,
                        motion::Operation::Counter
                            | motion::Operation::TextSwap
                            | motion::Operation::Typewriter
                            | motion::Operation::Scramble
                    )
                }) {
                &text
            } else {
                &shape
            };
            doc.set_motion_clip(
                layer,
                Clip {
                    id: "clip".into(),
                    preset: preset.id.clone(),
                    duration: 60,
                    distance: 30.,
                    particle_count: 8,
                    alternate_text: "Next 次 中文".into(),
                    ..Default::default()
                },
            )
            .unwrap();
            let pixels = frame(&doc, layer, 29);
            let start = frame(&doc, layer, 0);
            let end = frame(&doc, layer, 59);
            let reaction = frame(&doc, layer, 17);
            if start == pixels && pixels == end && pixels == reaction {
                unchanged.push(preset.id.clone());
            }
            assert_eq!(pixels.len(), 128 * 128 * 4, "{}", preset.id);
            if preset.id == "tx-outline-draw" {
                assert!(
                    pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                    "text outline should draw at half time"
                );
            }
        }
        assert!(
            unchanged.is_empty(),
            "Programs with no visible motion: {unchanged:?}"
        );
    }
}

#[cfg(all(test, feature = "skia"))]
mod detailed_motion_tests {
    use super::*;
    use lumapaint_core::{
        document::TextSettings,
        motion::{AxisMotion, Clip},
        vector::VectorText,
    };
    fn text_document(content: &str, family: &str) -> (Document, String) {
        let mut doc = Document::default();
        doc.set_text_object(TextSettings {
            id: None,
            text: VectorText {
                content: content.into(),
                font_family: family.into(),
                font_size: 72.,
                box_width: 600.,
                ..Default::default()
            },
            position: [40., 50.],
            color: [30, 60, 180],
        })
        .unwrap();
        let layer = doc.svg_layers().next().unwrap().id.clone();
        (doc, layer)
    }
    fn source_at(doc: &Document, layer: &str, frame: u32) -> (String, Vec<u8>) {
        let mut preview = doc.clone_for_rendering();
        preview.evaluate_animation(doc, frame);
        let source = preview
            .svg_layers()
            .find(|l| l.id == layer)
            .unwrap()
            .source
            .clone();
        let pixels = rasterize_svg(&source, 256, 192).unwrap();
        (source, pixels)
    }
    #[test]
    fn extruded_text_has_solid_sidewalls_and_preserves_native_artwork() {
        let (mut doc, layer) = text_document("OB8 永", "Arial");
        doc.set_motion_clip(
            &layer,
            Clip {
                id: "solid".into(),
                extruded: true,
                bevel_width: 2.,
                preset: "tx-layered-depth".into(),
                duration: 60,
                mesh_depth: 20.,
                ..Default::default()
            },
        )
        .unwrap();
        let original = serde_json::to_value(doc.document_state()).unwrap();
        let render = |doc: &Document| {
            let mut preview = doc.clone_for_rendering();
            preview.evaluate_animation_with_outlines(doc, 17, Some(&text_outlines::outline));
            let svg = preview.svg_layers().find(|l| l.id == layer).unwrap();
            let scene = svg.motion_scene.as_ref().unwrap();
            assert!(
                scene
                    .surfaces
                    .iter()
                    .flat_map(|s| s.triangles.iter().flatten())
                    .any(|v| v.color.is_some()),
                "actual glyph outlines must produce sides: {:?}",
                svg.vector_objects
                    .iter()
                    .map(|o| (
                        o.text.is_some(),
                        o.path.data.len(),
                        o.blend_mode.clone(),
                        o.fill,
                        lumapaint_core::bezier::cubic_contours(&o.path.data).map(|c| c
                            .iter()
                            .map(|(p, closed)| (
                                p.len(),
                                *closed,
                                lumapaint_core::bezier::flattened(p).len()
                            ))
                            .collect::<Vec<_>>())
                    ))
                    .collect::<Vec<_>>()
            );
            assert!(scene.surfaces.iter().all(|s| s.triangles.len() < 32768));
            rasterize_svg(&svg.source, 256, 192).unwrap()
        };
        let first = render(&doc);
        assert!(first.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        let mut plain = doc.clone();
        plain
            .set_motion_clip(
                &layer,
                Clip {
                    id: "solid".into(),
                    extruded: true,
                    preset: "tx-layered-depth".into(),
                    duration: 60,
                    mesh_depth: 20.,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            first != render(&plain),
            "actual glyph bevel must change the rendered image"
        );
        let saved = lumapaint_formats::native::encode_state(&doc.document_state()).unwrap();
        let loaded = lumapaint_formats::native::decode(&saved).unwrap();
        assert_eq!(first, render(&loaded));
        assert_eq!(
            original,
            serde_json::to_value(doc.document_state()).unwrap()
        );
        assert!(doc.svg_layers().all(|l| l.motion_scene.is_none()));
    }
    #[test]
    #[ignore = "writes visual comparison fixtures; requires LUMAPAINT_BEVEL_QA_OUTPUT"]
    fn bevel_visual_comparison_frames() {
        let directory =
            std::path::PathBuf::from(std::env::var("LUMAPAINT_BEVEL_QA_OUTPUT").unwrap());
        std::fs::create_dir_all(&directory).unwrap();
        for (preset, content, duration, extruded) in [
            ("tx-motext-falloff", "立体文字", 82, true),
            ("tx-layered-depth", "奥行き", 96, false),
        ] {
            let (mut doc, layer) = text_document(content, "sans-serif");
            doc.set_motion_clip(
                &layer,
                Clip {
                    id: "comparison".into(),
                    preset: preset.into(),
                    duration,
                    extruded,
                    bevel_width: 2.,
                    mesh_depth: 12.,
                    copies: 12,
                    rotation_x: 0.,
                    rotation_y: 0.,
                    angle: 150.,
                    frequency: 2.,
                    ..Default::default()
                },
            )
            .unwrap();
            for (index, frame) in [0, duration / 8, duration * 3 / 8, duration - 1]
                .into_iter()
                .enumerate()
            {
                let mut preview = doc.clone_for_rendering();
                preview.evaluate_animation_with_outlines(
                    &doc,
                    frame,
                    Some(&text_outlines::outline),
                );
                let svg = preview.svg_layers().find(|l| l.id == layer).unwrap();
                let pixels = rasterize_svg(&svg.source, 512, 384).unwrap();
                image::save_buffer(
                    directory.join(format!("{preset}-{index}.png")),
                    &pixels,
                    512,
                    384,
                    image::ColorType::Rgba8,
                )
                .unwrap();
                std::fs::write(directory.join(format!("{preset}-{index}.svg")), &svg.source)
                    .unwrap();
                assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
            }
        }
    }
    #[test]
    fn mixed_script_fallback_preserves_variable_axes() {
        for size in [24., 48.] {
            let (mut doc, layer) = text_document("Motion ffi e\u{301} 日本語 中文", "sans-serif");
            let mut state = doc.document_state();
            state.svg_layers[0].vector_objects[0]
                .text
                .as_mut()
                .unwrap()
                .font_size = size;
            doc = Document::from_document_state(state).unwrap();
            doc.set_motion_clip(
                &layer,
                Clip {
                    id: "probe".into(),
                    preset: "tx-width-stretch".into(),
                    duration: 60,
                    ..Default::default()
                },
            )
            .unwrap();
            let (a, p) = source_at(&doc, &layer, 0);
            let (b, q) = source_at(&doc, &layer, 17);
            assert!(a.contains("font-variation-settings:"));
            assert!(b.contains("font-variation-settings:"));
            assert_ne!(
                p, q,
                "mixed-script wdth at {size}px must alter actual glyphs"
            );
        }
    }
    #[test]
    fn variable_axes_change_real_glyphs_and_survive_native_save() {
        for (family, content, tag, from, to) in [
            ("LumaPaint Roboto Flex", "VARIATION ABC", "wght", 200., 900.),
            ("LumaPaint Roboto Flex", "WIDE ABC", "wdth", 75., 125.),
            ("LumaPaint Roboto Flex", "SLANT ABC", "slnt", 0., -10.),
            ("LumaPaint Noto Sans JP", "永日語", "wght", 200., 900.),
        ] {
            let (mut doc, layer) = text_document(content, family);
            doc.set_motion_clip(
                &layer,
                Clip {
                    id: "axis".into(),
                    preset: "tx-thin-to-bold-in".into(),
                    duration: 60,
                    variable_font: family.into(),
                    font_axes: vec![AxisMotion {
                        tag: tag.into(),
                        from,
                        to,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
            let (a, first) = source_at(&doc, &layer, 0);
            let (b, last) = source_at(&doc, &layer, 59);
            assert!(a.contains("font-variation-settings"));
            assert!(a.contains(&format!("'{tag}' {from}")));
            assert!(b.contains(&format!("'{tag}' {to}")));
            eprintln!(
                "{family} {tag} ink {} -> {}",
                first.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count(),
                last.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count()
            );
            assert!(first != last, "{family} {tag} must vary real pixels");
            let mut preview = doc.clone_for_rendering();
            preview.evaluate_animation(&doc, 29);
            assert!(preview.svg_layers().next().unwrap().vector_objects[0]
                .text
                .as_ref()
                .unwrap()
                .runs
                .iter()
                .all(|r| r.style.scale_x == 1. && r.style.scale_y == 1. && !r.style.bold));
            let saved = lumapaint_formats::native::encode_state(&doc.document_state()).unwrap();
            let loaded = lumapaint_formats::native::decode(&saved).unwrap();
            assert_eq!(
                source_at(&doc, &layer, 29).1,
                source_at(&loaded, &layer, 29).1
            );
        }
    }
    #[test]
    fn kanji_draws_ordered_centerlines_and_reports_unavailable_characters() {
        let (mut doc, layer) = text_document("永日", "LumaPaint Noto Sans JP");
        doc.set_motion_clip(
            &layer,
            Clip {
                id: "stroke".into(),
                preset: "tx-kanji-stroke-order".into(),
                duration: 120,
                ..Default::default()
            },
        )
        .unwrap();
        let (start, a) = source_at(&doc, &layer, 0);
        let (mid, b) = source_at(&doc, &layer, 29);
        let (end, c) = source_at(&doc, &layer, 119);
        assert!(!start.contains("stroke-dasharray"));
        assert!(mid.contains("CC BY-SA 3.0"));
        assert!(end.contains(&lumapaint_core::motion::kanji::glyph('永').unwrap().strokes[0].path));
        assert_eq!(a.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count(), 0);
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert!(end.contains("stroke-dashoffset=\"0\""));
        for content in ["\u{323af}", "永\u{e0100}"] {
            let (mut unsupported, layer) = text_document(content, "LumaPaint Noto Sans JP");
            let before = serde_json::to_value(unsupported.document_state()).unwrap();
            assert!(unsupported
                .set_motion_clip(
                    &layer,
                    Clip {
                        id: "missing".into(),
                        preset: "tx-kanji-stroke-order".into(),
                        ..Default::default()
                    }
                )
                .is_err());
            assert_eq!(
                before,
                serde_json::to_value(unsupported.document_state()).unwrap()
            );
        }
    }
}

pub mod selection_menu;

#[cfg(feature = "skia")]
pub mod object_conversion;
