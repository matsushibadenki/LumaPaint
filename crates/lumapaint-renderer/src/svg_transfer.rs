//! Transfer large SVG worker results without retaining unnecessary CPU rasters.
use crate::{frame_cache::PreparedDisplayLayer, performance, PreparedSvgLayer};

/// Tightly packed RGBA rows of a document-space rectangle. Omitted pixels are zero.
pub struct SvgRows {
    pub(crate) origin: [u32; 2],
    pub(crate) width: u32,
    pub(crate) bytes: Vec<u8>,
}

/// The GPU queue belonging to the canvas which requested this raster job.
pub struct SvgWorkerUploader {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

pub struct WorkerSvgTexture {
    pub(super) device: wgpu::Device,
    pub(super) texture: wgpu::Texture,
}

impl SvgWorkerUploader {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
        }
    }

    /// Called after margin compaction. Only large, still-dense buffers are promoted.
    pub fn upload_dense(
        &self,
        prepared: PreparedDisplayLayer,
    ) -> Result<PreparedDisplayLayer, String> {
        let PreparedDisplayLayer::Full(layer) = prepared else {
            return Ok(prepared);
        };
        if layer.pixels.len() <= SVG_COMPARISON_BUDGET {
            return Ok(PreparedDisplayLayer::Full(layer));
        }
        let (width, height) = layer.size;
        if u64::from(width) * u64::from(height) != (layer.pixels.len() / 4) as u64
            || !layer.pixels.len().is_multiple_of(4)
        {
            return Err("Invalid prepared SVG pixels".into());
        }
        let texture = upload_svg_rows(
            &self.device,
            &self.queue,
            layer.size,
            [0, 0],
            width,
            &layer.pixels,
        )?;
        // Start the transfer before rasterizing the next layer. Only this new
        // texture is populated; stale jobs cannot overwrite a displayed texture.
        self.queue.submit([]);
        Ok(PreparedDisplayLayer::Texture(layer.with_pixels(
            WorkerSvgTexture {
                device: self.device.clone(),
                texture,
            },
        )))
    }
}

impl<P> PreparedSvgLayer<P> {
    fn with_pixels<Q>(self, pixels: Q) -> PreparedSvgLayer<Q> {
        PreparedSvgLayer {
            id: self.id,
            source: self.source,
            opacity: self.opacity,
            fully_contained: self.fully_contained,
            size: self.size,
            pixels,
        }
    }
}

impl PreparedDisplayLayer {
    /// Compact large rasters before queuing them for installation on the UI thread.
    pub fn compact_for_transfer(self) -> Self {
        let Self::Full(layer) = self else {
            return self;
        };
        let (width, height) = layer.size;
        // Smaller images remain eligible for the renderer's comparison-pixel cache.
        if layer.pixels.len() <= SVG_COMPARISON_BUDGET
            || width == 0
            || u64::from(width) * u64::from(height) != (layer.pixels.len() / 4) as u64
            || !layer.pixels.len().is_multiple_of(4)
        {
            return Self::Full(layer);
        }
        let stride = width as usize * 4;
        let zero = vec![0; stride];
        let mut rows = layer.pixels.chunks_exact(stride);
        let top = rows
            .clone()
            .position(|row| row != zero)
            .unwrap_or(height as usize);
        let end = rows
            .rposition(|row| row != zero)
            .map_or(top, |last| last + 1);
        let band = &layer.pixels[top * stride..end * stride];
        let mut left = width as usize;
        let mut right = 0;
        for row in band.chunks_exact(stride) {
            let (pixels, _) = row.as_chunks::<4>();
            if let Some(x) = pixels[..left].iter().position(|p| *p != [0; 4]) {
                left = x;
            }
            if let Some(x) = pixels[right..].iter().rposition(|p| *p != [0; 4]) {
                right += x + 1;
            }
            if left == 0 && right == width as usize {
                break;
            }
        }
        // For an empty image keep a valid stride and upload no rows.
        let (left, right) = if band.is_empty() {
            (0, width as usize)
        } else {
            (left, right)
        };
        let packed_width = right - left;
        let byte_count = packed_width * 4 * (end - top);
        if byte_count > layer.pixels.len() / 2 {
            return Self::Full(layer);
        }
        let mut bytes = Vec::with_capacity(byte_count);
        for row in band.chunks_exact(stride) {
            bytes.extend_from_slice(&row[left * 4..right * 4]);
        }
        Self::Rows(layer.with_pixels(SvgRows {
            origin: [left as u32, top as u32],
            width: packed_width as u32,
            bytes,
        }))
    }
}

pub(super) const SVG_COMPARISON_BUDGET: usize = 32 * 1024 * 1024;

pub(super) fn svg_texture_descriptor(width: u32, height: u32) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("SVG layer texture"),
        size: wgpu::Extent3d {
            width,
            height,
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
}

pub(super) fn upload_svg_rows(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: (u32, u32),
    origin: [u32; 2],
    packed_width: u32,
    pixels: &[u8],
) -> Result<wgpu::Texture, String> {
    let (width, height) = size;
    let limit = device.limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > limit || height > limit {
        return Err("Invalid prepared SVG dimensions".into());
    }
    let [left, top] = origin;
    if packed_width == 0 || left > width || packed_width > width - left {
        return Err("Invalid prepared SVG columns".into());
    }
    let stride = packed_width as usize * 4;
    let bytes = pixels.len();
    let rows = bytes / stride;
    if !bytes.is_multiple_of(stride) || top > height || rows > (height - top) as usize {
        return Err("Invalid prepared SVG rows".into());
    }
    // A fresh WebGPU texture reads as transparent outside the uploaded rectangle.
    let texture =
        crate::gpu_metrics::create_texture!(device, &svg_texture_descriptor(width, height));
    performance::count("svg_texture_creations", 1);
    if rows > 0 {
        crate::gpu_metrics::write_texture!(
            queue,
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: left,
                    y: top,
                    z: 0
                },
                ..texture.as_image_copy()
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(packed_width * 4),
                rows_per_image: None
            },
            wgpu::Extent3d {
                width: packed_width,
                height: rows as u32,
                depth_or_array_layers: 1
            }
        );
        performance::count("svg_uploaded_bytes", bytes as u64);
    }
    Ok(texture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_svg_packs_all_channels_at_the_document_offset() {
        let (width, height) = (2049, 4096);
        let mut pixels = vec![0; width * height * 4];
        let start = ((height - 3) * width + width - 3) * 4;
        pixels[start + 8] = 7;
        pixels[start + width * 8 + 3] = 1;
        let prepared = PreparedDisplayLayer::Full(PreparedSvgLayer {
            id: "sparse".into(),
            source: String::new(),
            opacity: 1.,
            fully_contained: true,
            size: (width as u32, height as u32),
            pixels,
        });
        let PreparedDisplayLayer::Rows(layer) = prepared.compact_for_transfer() else {
            panic!("expected compact raster");
        };
        assert_eq!(layer.pixels.origin, [2046, 4093]);
        assert_eq!(layer.pixels.width, 3);
        let mut expected = [0; 36];
        expected[8] = 7;
        expected[27] = 1;
        assert_eq!(layer.pixels.bytes, expected);
    }
}
