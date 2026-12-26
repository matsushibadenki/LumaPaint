//! Exercise the production brush shaders on an offscreen GPU texture.
//! Run explicitly with: cargo test -p lumapaint-renderer gpu_brush -- --ignored --nocapture
use super::*;
use lumapaint_core::document::{Brush, SelectionRegion};
#[cfg(test)]
use lumapaint_formats::native::NativeDocumentCodec;

const W: u32 = 1024;
const H: u32 = 768;

#[test]
#[ignore = "requires a real GPU"]
fn gpu_vector_srgb_red_reaches_display_p3_without_color_shift() {
    let gpu = Gpu::new();
    let (layout, vector_pipeline) = create_svg_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        wgpu::TextureFormat::Rgba16Float,
    );
    let final_pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &layout,
        wgpu::TextureFormat::Rgba16Float,
        include_str!("channel_p3.wgsl"),
        "P3 vector test",
    );
    let tex = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &[255, 0, 0, 255],
    );
    let sample = gpu.device.create_sampler(&Default::default());
    let group = |view: &wgpu::TextureView| {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sample),
                },
            ],
        })
    };
    let image = tex.create_view(&Default::default());
    let vector_group = group(&image);
    let target = || {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    };
    let linear = target();
    let p3 = target();
    let linear_view = linear.create_view(&Default::default());
    let p3_view = p3.create_view(&Default::default());
    let final_group = group(&linear_view);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for (view, pipeline, bind, vertices) in [
        (&linear_view, &vector_pipeline, &vector_group, 6),
        (&p3_view, &final_pipeline, &final_group, 3),
    ] {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &gpu.uniforms, &[]);
        pass.set_bind_group(1, bind, &[]);
        pass.draw(0..vertices, 0..1);
    }
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &p3,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: W / 2,
                y: H / 2,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = readback.slice(..).get_mapped_range().unwrap();
    for (c, expected) in [0.82259287f32, 0.03319951, 0.01708535, 1.0]
        .iter()
        .enumerate()
    {
        let actual =
            half::f16::from_bits(u16::from_le_bytes([bytes[c * 2], bytes[c * 2 + 1]])).to_f32();
        assert!(
            (actual - expected).abs() < 0.002,
            "vector P3 channel {c}: {actual} != {expected}"
        );
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn gpu_extended_tile_upload_preserves_out_of_gamut_and_alpha() {
    use crate::extended_tile::{ExtendedTileTexture, LinearTileUpload};
    use lumapaint_formats::{DocumentImporter, ImportOptions};
    let psd = include_bytes!(
        "../../lumapaint-formats/tests/fixtures/lp-photoshop-2026-multi-icc-three-visible.psd"
    );
    let imported = lumapaint_formats::psd::PsdImporter
        .import(psd, ImportOptions { allow_lossy: true })
        .unwrap();
    let transform = lumapaint_formats::color::IccToExtendedLinearSrgb::new(
        imported.raster.icc_profile.as_deref().unwrap(),
    )
    .unwrap();
    let mut converted = vec![0.0; 8];
    transform
        .convert_premultiplied(&[0, 255, 0, 255, 0, 128, 0, 128], &mut converted)
        .unwrap();
    let gpu = Gpu::new();
    let paint_layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&gpu.uniform_layout), Some(&gpu.selection_layout)],
            immediate_size: 0,
        });
    let frame_layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&gpu.uniform_layout)],
            immediate_size: 0,
        });
    let _selection_p3 = create_selection_pipeline_with_source(
        &gpu.device,
        &paint_layout,
        wgpu::TextureFormat::Rgba16Float,
        include_str!("selection_p3.wgsl"),
    );
    let _frame_p3 = frame_overlay::pipeline_with_source(
        &gpu.device,
        &frame_layout,
        wgpu::TextureFormat::Rgba16Float,
        include_str!("frame_overlay_p3.wgsl"),
    );
    let _onion_p3 = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &gpu.texture_layout,
        wgpu::TextureFormat::Rgba16Float,
        include_str!("onion_skin_p3.wgsl"),
        "P3 onion test",
    );
    let texture = ExtendedTileTexture::new(&gpu.device, &gpu.queue, 2, 1).unwrap();
    texture
        .upload(
            &gpu.queue,
            &[LinearTileUpload {
                origin: [0, 0],
                extent: [2, 1],
                row_pixels: 2,
                pixels: converted.clone(),
            }],
        )
        .unwrap();
    assert!(texture
        .upload(
            &gpu.queue,
            &[LinearTileUpload {
                origin: [0, 0],
                extent: [1, 1],
                row_pixels: 1,
                pixels: vec![f32::NAN, 0.0, 0.0, 1.0],
            }]
        )
        .is_err());
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: texture.texture(),
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 2,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = buffer.slice(..).get_mapped_range().unwrap();
    let expected = converted;
    for (i, want) in expected.iter().enumerate() {
        let actual =
            half::f16::from_bits(u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]])).to_f32();
        assert!(
            (actual - want).abs() < 0.001,
            "component {i}: {actual} != {want}"
        );
    }
    drop(bytes);
    buffer.unmap();
    let pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &gpu.texture_layout,
        wgpu::TextureFormat::Rgba16Float,
        include_str!("tile_linear.wgsl"),
        "extended tile composition test",
    );
    let view = texture.texture().create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &gpu.texture_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let target = output.create_view(&Default::default());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.1,
                        g: 0.1,
                        b: 0.1,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &gpu.uniforms, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..6, 0..1);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &output,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: W / 2 + 200,
                y: H / 2,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = buffer.slice(..).get_mapped_range().unwrap();
    for c in 0..3 {
        let actual =
            half::f16::from_bits(u16::from_le_bytes([bytes[c * 2], bytes[c * 2 + 1]])).to_f32();
        let want = expected[c + 4] + 0.1 * (1.0 - expected[7]);
        assert!(
            (actual - want).abs() < 0.003,
            "linear blend component {c}: {actual} != {want}"
        );
    }
    drop(bytes);
    buffer.unmap();
    let wide_pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &gpu.texture_layout,
        wgpu::TextureFormat::Rgba16Float,
        include_str!("channel_p3.wgsl"),
        "P3 presentation test",
    );
    let source = output.create_view(&Default::default());
    let wide_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &gpu.texture_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let p3 = gpu.device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let p3_view = p3.create_view(&Default::default());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &p3_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&wide_pipeline);
        pass.set_bind_group(0, &gpu.uniforms, &[]);
        pass.set_bind_group(1, &wide_group, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &p3,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: W / 2 + 200,
                y: H / 2,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = buffer.slice(..).get_mapped_range().unwrap();
    let rgb = [
        expected[4] + 0.1 * (1.0 - expected[7]),
        expected[5] + 0.1 * (1.0 - expected[7]),
        expected[6] + 0.1 * (1.0 - expected[7]),
    ];
    let want = [
        0.82259287 * rgb[0] + 0.17753395 * rgb[1],
        0.03319951 * rgb[0] + 0.966_783_5 * rgb[1],
        0.01708535 * rgb[0] + 0.07239572 * rgb[1] + 0.910_301_5 * rgb[2],
    ];
    for c in 0..3 {
        let actual =
            half::f16::from_bits(u16::from_le_bytes([bytes[c * 2], bytes[c * 2 + 1]])).to_f32();
        assert!(
            (actual - want[c]).abs() < 0.003,
            "P3 component {c}: {actual} != {}",
            want[c]
        );
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn gpu_onion_overlay_matches_surface_formats_and_keeps_half_alpha() {
    let gpu = Gpu::new();
    for (format, wide) in [
        (wgpu::TextureFormat::Rgba8UnormSrgb, false),
        (wgpu::TextureFormat::Bgra8UnormSrgb, false),
        (wgpu::TextureFormat::Rgba16Float, false),
        (wgpu::TextureFormat::Rgba16Float, true),
    ] {
        let (layout, _) = create_svg_pipeline(&gpu.device, &gpu.uniform_layout, format);
        let pipeline = create_textured_layer_pipeline(
            &gpu.device,
            &gpu.uniform_layout,
            &layout,
            format,
            if wide {
                include_str!("onion_skin_p3.wgsl")
            } else {
                include_str!("onion_skin.wgsl")
            },
            "Onion surface test",
        );
        let texture = gpu.device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            if wide {
                &[128, 0, 0, 128]
            } else {
                &[0, 0, 128, 128]
            },
        );
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(
                        &gpu.device.create_sampler(&Default::default()),
                    ),
                },
            ],
        });
        let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = output.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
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
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &gpu.uniforms, &[]);
            pass.set_bind_group(1, &bind, &[]);
            pass.draw(0..6, 0..1);
        }
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &output,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: W / 2,
                    y: H / 2,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = readback.slice(..).get_mapped_range().unwrap();
        if wide {
            let expected = [
                0.82259287 * (128.0 / 255.0),
                0.03319951 * (128.0 / 255.0),
                0.01708535 * (128.0 / 255.0),
                128.0 / 255.0,
            ];
            for (c, want) in expected.iter().enumerate() {
                let actual =
                    half::f16::from_bits(u16::from_le_bytes([pixels[c * 2], pixels[c * 2 + 1]]))
                        .to_f32();
                assert!(
                    (actual - want).abs() < 0.004,
                    "P3 onion component {c}: {actual} != {want}"
                );
            }
        } else if format == wgpu::TextureFormat::Rgba16Float {
            let blue = u16::from_le_bytes([pixels[4], pixels[5]]);
            let alpha = u16::from_le_bytes([pixels[6], pixels[7]]);
            assert!(blue.abs_diff(0x3804) <= 4, "linear half-blue: {blue:x}");
            assert!(alpha.abs_diff(0x3804) <= 2, "half-alpha: {alpha:x}");
            assert_eq!(&pixels[..4], [0, 0, 0, 0]);
        } else {
            let blue = if format == wgpu::TextureFormat::Bgra8UnormSrgb {
                0
            } else {
                2
            };
            assert!(
                pixels[blue].abs_diff(188) <= 2,
                "{format:?}: {:?}",
                &pixels[..4]
            );
            assert!(pixels[3].abs_diff(128) <= 1);
        }
        drop(pixels);
        readback.unmap();
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn gpu_rgba16f_accumulates_low_alpha_and_presents_without_channel_conversion() {
    let gpu = Gpu::new();
    let (layout, composite) = create_brush_composite(
        &gpu.device,
        wgpu::TextureFormat::Rgba16Float,
        &gpu.selection_layout,
        &gpu.uniform_layout,
    );
    let descriptor = |format, usage| wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    };
    // Linear red with an optical-density increment of exactly 1/256.
    let density = gpu.device.create_texture_with_data(
        &gpu.queue,
        &descriptor(
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        ),
        wgpu::util::TextureDataOrder::LayerMajor,
        bytemuck::cast_slice(&[0x3c00u16, 0, 0, 0x1c00]),
    );
    let accumulation = gpu.device.create_texture(&descriptor(
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    ));
    let (baseline_layout, baseline_pipeline) = create_brush_composite(
        &gpu.device,
        wgpu::TextureFormat::Rgba8Unorm,
        &gpu.selection_layout,
        &gpu.uniform_layout,
    );
    let baseline = gpu.device.create_texture(&descriptor(
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    ));
    let baseline_view = baseline.create_view(&Default::default());
    let baseline_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &baseline_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &density.create_view(&Default::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(
                    &gpu.device.create_sampler(&Default::default()),
                ),
            },
        ],
    });
    let output = gpu.device.create_texture(&descriptor(
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    ));
    let sampler = gpu.device.create_sampler(&Default::default());
    let density_view = density.create_view(&Default::default());
    let accumulation_view = accumulation.create_view(&Default::default());
    let output_view = output.create_view(&Default::default());
    let bind = |view: &wgpu::TextureView| {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        })
    };
    let unrestricted_selection = selection_bind_group(&gpu.device, &gpu.selection_layout, None);
    let density_group = bind(&density_view);
    let present_group = bind(&accumulation_view);
    let presentation = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &layout,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        include_str!("channel.wgsl"),
        "Float presentation regression",
    );
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &accumulation_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&composite);
        pass.set_bind_group(0, &density_group, &[]);
        pass.set_bind_group(1, &unrestricted_selection, &[]);
        pass.set_bind_group(2, &gpu.uniforms, &[]);
        for _ in 0..512 {
            pass.draw(0..6, 0..1);
        }
    }
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&presentation);
        pass.set_bind_group(0, &gpu.uniforms, &[]);
        pass.set_bind_group(1, &present_group, &[]);
        pass.draw(0..3, 0..1);
    }
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &baseline_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&baseline_pipeline);
        pass.set_bind_group(0, &baseline_group, &[]);
        pass.set_bind_group(1, &unrestricted_selection, &[]);
        pass.set_bind_group(2, &gpu.uniforms, &[]);
        for _ in 0..512 {
            pass.draw(0..6, 0..1);
        }
    }
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 512,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        output.size(),
    );
    encoder.copy_texture_to_buffer(
        baseline.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 256,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        baseline.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .expect("GPU buffer mapped after successful map callback");
    let expected = 1. - (-2.0f32).exp();
    let float_error = (f32::from(bytes[3]) / 255. - expected).abs();
    let byte_error = (f32::from(bytes[259]) / 255. - expected).abs();
    assert!(
        float_error < byte_error * 0.5,
        "float {:?}, byte {:?}",
        &bytes[..4],
        &bytes[256..260]
    );
    assert!(bytes[3] > 190, "float {:?}", &bytes[..4]);
    assert_eq!((bytes[1], bytes[2]), (0, 0));
    let alpha = f32::from(bytes[3]) / 255.;
    let encoded_red = ((1.055 * alpha.powf(1. / 2.4) - 0.055) * 255.).round() as u8;
    assert!(
        bytes[0].abs_diff(encoded_red) <= 2,
        "presentation {:?}",
        &bytes[..4]
    );
}

struct Gpu {
    device: wgpu::Device,
    uniform_layout: wgpu::BindGroupLayout,
    queue: wgpu::Queue,
    brush: wgpu::RenderPipeline,
    brush_format: wgpu::TextureFormat,
    composite: wgpu::RenderPipeline,
    uniforms: wgpu::BindGroup,
    texture_layout: wgpu::BindGroupLayout,
    selection_layout: wgpu::BindGroupLayout,
    outline: wgpu::RenderPipeline,
}

impl Gpu {
    fn new() -> Self {
        Self::new_with_viewport(1.0, 960.0 / 976.0)
    }

    fn new_with_viewport(scale: f32, zoom: f32) -> Self {
        Self::new_with_precision(scale, zoom, true)
    }

    fn new_with_precision(scale: f32, zoom: f32, prefer_high_precision: bool) -> Self {
        pollster::block_on(async {
            let instance = wgpu::Instance::default();
            let adapter = instance
                .request_adapter(&Default::default())
                .await
                .expect("GPU adapter required");
            eprintln!("GPU regression adapter: {:?}", adapter.get_info());
            let (brush_format, brush_features) = if prefer_high_precision {
                brush_format_for_adapter(&adapter)
            } else {
                (BRUSH_FORMAT, wgpu::Features::empty())
            };
            eprintln!("Brush accumulation format: {brush_format:?}");
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    default_queue: wgpu::QueueDescriptor::default(),
                    required_features: brush_features,
                    ..Default::default()
                })
                .await
                .unwrap();
            let uniform_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: None,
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
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                // The default case has fit = 1 and translation = (32,64).
                contents: bytemuck::bytes_of(&Uniforms {
                    paper: [0.; 4],
                    paper_color: [0.; 4],
                    paper_transform: [1., 0., 0., 1.],
                    paper_offset: [0.; 4],
                    pasteboard: [0.0; 4],
                    viewport: [W as f32, H as f32, scale, zoom],
                    appearance: [0.0; 4],
                    document: [960.0, 640.0, 0.0, 0.0],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let uniforms = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &uniform_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            let selection_layout = create_selection_layout(&device);
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&uniform_layout), Some(&selection_layout)],
                immediate_size: 0,
            });
            let brush = create_brush_pipeline(&device, &layout, brush_format);
            let outline =
                create_selection_pipeline(&device, &layout, wgpu::TextureFormat::Rgba8UnormSrgb);
            let (texture_layout, composite) = create_brush_composite(
                &device,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                &selection_layout,
                &uniform_layout,
            );
            Self {
                device,
                uniform_layout,
                queue,
                brush,
                brush_format,
                composite,
                uniforms,
                texture_layout,
                selection_layout,
                outline,
            }
        })
    }

    fn render(&self, strokes: &[Stroke]) -> Vec<u8> {
        self.render_with_outline(strokes, None)
    }

    fn render_with_outline(&self, strokes: &[Stroke], outline: Option<&Selection>) -> Vec<u8> {
        self.render_with_outline_mode(strokes, outline, false)
    }
    fn render_with_outline_mode(
        &self,
        strokes: &[Stroke],
        outline: Option<&Selection>,
        quick: bool,
    ) -> Vec<u8> {
        let all: Vec<_> = strokes
            .iter()
            .flat_map(|stroke| segments(stroke, 1.0))
            .collect();
        let lengths: Vec<_> = strokes
            .iter()
            .map(|s| segments(s, 1.0).len() as u32)
            .collect();
        let buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&all),
                usage: wgpu::BufferUsages::VERTEX,
            });
        let size = wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        };
        let texture = |format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let paint = texture(
            self.brush_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let output = texture(
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let paint_view = paint.create_view(&Default::default());
        let output_view = output.create_view(&Default::default());
        let sampler = self.device.create_sampler(&Default::default());
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&paint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut start = 0;
        for (index, count) in lengths.iter().enumerate() {
            let selection = selection_bind_group(
                &self.device,
                &self.selection_layout,
                strokes[index].selection.as_ref(),
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &paint_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.brush);
                pass.set_bind_group(0, &self.uniforms, &[]);
                pass.set_bind_group(1, &selection, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..6, start..start + count);
                start += count;
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &output_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: if index == 0 {
                                wgpu::LoadOp::Clear(wgpu::Color::WHITE)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.composite);
                pass.set_bind_group(0, &group, &[]);
                pass.set_bind_group(1, &selection, &[]);
                pass.set_bind_group(2, &self.uniforms, &[]);
                pass.draw(0..6, 0..1);
            }
        }
        if let Some(selection) = outline {
            let group = selection_bind_group_mode(
                &self.device,
                &self.selection_layout,
                Some(selection),
                quick,
            );
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &output_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.outline);
            pass.set_bind_group(0, &self.uniforms, &[]);
            pass.set_bind_group(1, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (W * H * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(W * 4),
                    rows_per_image: Some(H),
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let result = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback")
            .to_vec();
        readback.unmap();
        result
    }

    fn render_tiled_strokes(&self, strokes: &[Stroke]) -> Vec<u8> {
        self.render_tiled_strokes_at_scale(strokes, 1)
    }

    fn render_tiled_strokes_at_scale(&self, strokes: &[Stroke], scale: u32) -> Vec<u8> {
        self.render_raster_strokes(strokes, scale, false)
    }

    fn render_pixel_strokes(&self, strokes: &[Stroke]) -> Vec<u8> {
        self.render_raster_strokes(strokes, 1, true)
    }

    fn render_raster_strokes(&self, strokes: &[Stroke], scale: u32, pixel_layer: bool) -> Vec<u8> {
        let width = 960 * scale;
        let height = 640 * scale;
        let mut document = TiledRasterDocument::new(width, height).unwrap();
        document.add_layer("paint".into(), "Paint".into()).unwrap();
        for stroke in strokes {
            paint_stroke_into_tiles_at_scale(&mut document, "paint", stroke, scale).unwrap();
            document.discard_history();
        }
        let texture = TileTexture::new(&self.device, &self.queue, width, height).unwrap();
        texture
            .upload(&self.queue, &document.prepare_full_uploads())
            .unwrap();
        // Additional pixel layers use a premultiplied RGBA image and the SVG
        // compositor, instead of the background layer's tile shader/sampler.
        let image = pixel_layer.then(|| {
            let mut pixels = vec![0; (width * height * 4) as usize];
            for upload in document.prepare_full_uploads() {
                for y in 0..upload.extent[1] as usize {
                    let from = y * upload.bytes_per_row as usize;
                    let to = ((upload.origin[1] as usize + y) * width as usize
                        + upload.origin[0] as usize)
                        * 4;
                    let count = upload.extent[0] as usize * 4;
                    pixels[to..to + count].copy_from_slice(&upload.pixels[from..from + count]);
                }
            }
            self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    texture_binding_view_dimension: None,
                    label: Some("Pixel layer brush comparison"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &pixels,
            )
        });
        let (layout, _) = create_svg_pipeline(
            &self.device,
            &self.uniform_layout,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let pipeline = create_textured_layer_pipeline(
            &self.device,
            &self.uniform_layout,
            &layout,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            if pixel_layer {
                include_str!("svg.wgsl")
            } else {
                include_str!("tile.wgsl")
            },
            "Tiled comparison",
        );
        let tile_view = image
            .as_ref()
            .unwrap_or(texture.texture())
            .create_view(&Default::default());
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tile_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let output = self.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = output.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Tiled brush comparison"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &self.uniforms, &[]);
            pass.set_bind_group(1, &group, &[]);
            pass.draw(0..6, 0..1);
        }
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(W * H * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(W * 4),
                    rows_per_image: Some(H),
                },
            },
            wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback")
            .to_vec();
        readback.unmap();
        pixels
    }
}

fn figure_eight(brush: Brush, count: usize) -> Stroke {
    let points = (0..=count * 240)
        .map(|i| {
            let t = std::f32::consts::TAU * i as f32 / 240.0 + std::f32::consts::FRAC_PI_2;
            Point {
                x: 480.0 + 240.0 * t.sin(),
                y: 320.0 + 180.0 * (2.0 * t).sin(),
            }
        })
        .collect();
    Stroke {
        eraser: false,
        clear: false,
        brush,
        points,
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    }
}

fn brush_pixel_difference(v1: &[u8], tiled: &[u8]) -> (f64, u8, u64, u64) {
    assert_eq!(v1.len(), tiled.len());
    let mut max_diff = 0u8;
    let mut total_diff = 0u64;
    let mut changed = 0u64;
    let mut over_16 = 0u64;
    for (original, projected) in v1.as_chunks::<4>().0.iter().zip(tiled.as_chunks::<4>().0) {
        if original[..3] == [255; 3] && projected[..3] == [255; 3] {
            continue;
        }
        changed += 1;
        for (a, b) in original[..3].iter().zip(&projected[..3]) {
            let delta = a.abs_diff(*b);
            max_diff = max_diff.max(delta);
            total_diff += u64::from(delta);
            over_16 += u64::from(delta > 16);
        }
    }
    assert!(changed > 0, "comparison produced no paint");
    (
        total_diff as f64 / (changed * 3) as f64,
        max_diff,
        over_16,
        changed,
    )
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_pencil_tilt_rotates_the_tip_and_matches_tiled_raster() {
    let gpu = Gpu::new();
    let mut stroke = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            size: 40.0,
            ..Default::default()
        },
        points: vec![Point { x: 250.5, y: 250.5 }],
        pressures: vec![0.8],
        tilts: vec![[1., 0.]],
        selection: None,
    };
    let horizontal = gpu.render(std::slice::from_ref(&stroke));
    let tiled = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
    let (mean, max, _, _) = brush_pixel_difference(&horizontal, &tiled);
    assert!(mean <= 2. && max <= 16, "tile difference: {mean} / {max}");
    let sample = |pixels: &[u8], x: usize, y: usize| pixels[((y + 64) * W as usize + x + 32) * 4];
    assert!(sample(&horizontal, 274, 250) < 200);
    assert!(sample(&horizontal, 250, 274) > 240);
    assert!(
        stroke_candidate_tile_coords_at_scale(&stroke, (960, 640), 2)
            .unwrap()
            .iter()
            .any(|tile| tile.x == 2)
    );

    stroke.tilts[0] = [-1., 0.];
    let vertical = gpu.render(&[stroke]);
    assert!(sample(&vertical, 250, 274) < 200);
    assert!(sample(&vertical, 274, 250) > 240);
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_v1_and_tile_brush_pixel_difference_diagnostic() {
    let gpu = Gpu::new();
    let line = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 24.0,
            hardness: 1.0,
            color: [0, 0, 0],
            ..Default::default()
        },
        points: vec![Point { x: 90.0, y: 120.0 }, Point { x: 500.0, y: 120.0 }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let arc = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 48.0,
            hardness: 0.0,
            color: [30, 90, 180],
            ..Default::default()
        },
        points: vec![
            Point { x: 100.0, y: 340.0 },
            Point { x: 240.0, y: 250.0 },
            Point { x: 400.0, y: 340.0 },
        ],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let crossing = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 32.0,
            hardness: 0.25,
            color: [0, 0, 0],
            ..Default::default()
        },
        points: vec![Point { x: 140.0, y: 470.0 }, Point { x: 450.0, y: 560.0 }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let crossing_back = Stroke {
        eraser: false,
        clear: false,
        points: vec![Point { x: 140.0, y: 560.0 }, Point { x: 450.0, y: 470.0 }],
        ..crossing.clone()
    };
    for (name, strokes) in [
        ("hard", vec![line]),
        ("soft", vec![arc]),
        ("crossing", vec![crossing, crossing_back]),
    ] {
        let v1 = gpu.render(&strokes);
        let tiled = gpu.render_tiled_strokes(&strokes);
        let (mean_diff, max_diff, over_16, changed) = brush_pixel_difference(&v1, &tiled);
        eprintln!(
            "tile-v1 {name}: changed_pixels={changed}, mean_channel_diff={:.2}, max_channel_diff={max_diff}, channels_over_16={over_16}",
            mean_diff,
        );
        assert!(
            max_diff <= 16 && mean_diff <= 2.0,
            "{name} tile preview differs too much from the v1 brush"
        );
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_v1_and_tile_brush_zoom_retina_diagnostic() {
    let hard = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 24.0,
            hardness: 1.0,
            color: [0, 0, 0],
            ..Default::default()
        },
        points: vec![Point { x: 380.0, y: 320.0 }, Point { x: 580.0, y: 320.0 }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let soft = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 48.0,
            hardness: 0.0,
            color: [30, 90, 180],
            ..Default::default()
        },
        points: vec![
            Point { x: 380.0, y: 360.0 },
            Point { x: 480.0, y: 240.0 },
            Point { x: 580.0, y: 360.0 },
        ],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    for (viewport, scale, zoom) in [
        ("half", 1.0, 0.5),
        ("one", 1.0, 960.0 / 976.0),
        ("double", 1.0, 2.0),
        ("retina", 2.0, 1.0),
    ] {
        let gpu = Gpu::new_with_viewport(scale, zoom);
        for (brush, strokes) in [("hard", vec![hard.clone()]), ("soft", vec![soft.clone()])] {
            let v1 = gpu.render(&strokes);
            let tiled = gpu.render_tiled_strokes(&strokes);
            let (mean, max, over_16, changed) = brush_pixel_difference(&v1, &tiled);
            eprintln!("tile-v1 {viewport}/{brush}: changed_pixels={changed}, mean_channel_diff={mean:.2}, max_channel_diff={max}, channels_over_16={over_16}");
            if viewport == "one" {
                assert!(mean <= 2.0 && max <= 16, "{brush} lost 1:1 tile parity");
            }
            if viewport == "double" || viewport == "retina" {
                let high_resolution = gpu.render_tiled_strokes_at_scale(&strokes, 2);
                let (high_mean, max, over_16, changed) =
                    brush_pixel_difference(&v1, &high_resolution);
                eprintln!("tile-v1 {viewport}/{brush}/2x: changed_pixels={changed}, mean_channel_diff={high_mean:.2}, max_channel_diff={max}, channels_over_16={over_16}");
                if viewport == "double" {
                    assert!(
                        high_mean < mean || (mean < 1.0 && high_mean < 1.0),
                        "2x tiles must improve {brush} at 200% zoom (or both stay below one 8-bit level)"
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn gpu_workspace_shared_pixels_preserve_diff_uploads() {
    let gpu = Gpu::new();
    let mut doc = Document::default();
    doc.import_svg(
        "image".into(),
        r##"<svg width="960" height="640"><rect x="200" y="100" width="400" height="300" fill="#404040"/></svg>"##
            .into(),
    )
    .unwrap();
    let id = doc.svg_layers().next().unwrap().id.clone();
    let viewport = Viewport::new(64., 64., 1., 1., false).unwrap();
    let mut cache = workspace::WorkspaceCache::default();
    let initial = cache
        .prepare(&doc, viewport, [0., 0.])
        .unwrap()
        .unwrap()
        .remove(0);
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some("Shared workspace upload regression"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &initial.pixels,
    );
    let mut previous = initial.pixels;
    for step in 0..3 {
        if step == 0 {
            let mut effects = lumapaint_core::layer_effects::LayerEffects {
                enabled: true,
                ..Default::default()
            };
            effects.values[0] = 1.;
            doc.set_layer_effects(&id, effects).unwrap();
        } else if step == 1 {
            doc.undo();
        } else {
            doc.redo();
        }
        let next = cache
            .prepare(&doc, viewport, [0., 0.])
            .unwrap()
            .unwrap()
            .remove(0);
        let dirty = changed_svg_rect(&previous, &next.pixels, 256);
        assert!(
            dirty.is_some(),
            "shared old pixels must survive the next edit"
        );
        assert!(dirty.unwrap()[2] < 64, "exercise padded source rows");
        upload_svg_rect(&gpu.queue, &texture, &next.pixels, 256, dirty);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64 * 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(64),
                },
            },
            wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let actual = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        buffer.unmap();
        let fresh = workspace::WorkspaceCache::default()
            .prepare(&doc, viewport, [0., 0.])
            .unwrap()
            .unwrap()
            .remove(0);
        assert_eq!(&actual, fresh.pixels.as_ref());
        previous = next.pixels;
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn gpu_svg_strided_upload_preserves_padding_and_bottom_right_edges() {
    let gpu = Gpu::new();
    let size = wgpu::Extent3d {
        width: 65,
        height: 7,
        depth_or_array_layers: 1,
    };
    let source: Vec<u8> = (0..65 * 7 * 4).map(|i| (i % 251) as u8).collect();
    for rect in [[2, 1, 3, 4], [64, 6, 1, 1], [62, 4, 3, 3], [0, 0, 65, 7]] {
        let texture = gpu.device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: Some("Strided upload edge regression"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &vec![0; source.len()],
        );
        upload_svg_rect(&gpu.queue, &texture, &source, 260, Some(rect));
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 512 * 7,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(512),
                    rows_per_image: Some(7),
                },
            },
            size,
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let actual = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        buffer.unmap();
        let [x, y, w, h] = rect;
        for row in 0..7 {
            for col in 0..65 {
                let expected = if (x..x + w).contains(&col) && (y..y + h).contains(&row) {
                    &source[row * 260 + col * 4..][..4]
                } else {
                    &[0; 4]
                };
                assert_eq!(
                    &actual[row * 512 + col * 4..][..4],
                    expected,
                    "{rect:?} at {col},{row}"
                );
            }
        }
    }
}

fn save_image(name: &str, pixels: Vec<u8>) {
    if let Ok(dir) = std::env::var("LUMAPAINT_GPU_ARTIFACTS") {
        std::fs::create_dir_all(&dir).unwrap();
        resvg::tiny_skia::Pixmap::from_vec(
            pixels,
            resvg::tiny_skia::IntSize::from_wh(W, H).unwrap(),
        )
        .unwrap()
        .save_png(std::path::Path::new(&dir).join(name))
        .unwrap();
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_tile_upload_updates_edge_and_clears_hidden_content() {
    let gpu = Gpu::new();
    let texture = TileTexture::new(&gpu.device, &gpu.queue, 257, 3).unwrap();
    let mut document = TiledRasterDocument::new(257, 3).unwrap();
    document.add_layer("paint".into(), "Paint".into()).unwrap();
    let changed = document
        .write_rect("paint", [255, 2, 2, 1], &[200, 0, 0, 255, 0, 0, 200, 255])
        .unwrap()
        .unwrap();
    let batch =
        ValidatedTileUploads::new((257, 3), document.prepare_uploads(&changed).unwrap()).unwrap();
    assert_eq!(batch.write_count(), 1);
    texture.upload_validated(&gpu.queue, &batch).unwrap();

    let read = |gpu: &Gpu| {
        let row_pitch = 1280;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tile upload readback"),
            size: u64::from(row_pitch * 3),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: Some(3),
                },
            },
            wgpu::Extent3d {
                width: 257,
                height: 3,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback")
            .to_vec();
        buffer.unmap();
        data
    };
    let pixels = read(&gpu);
    assert_eq!(
        &pixels[(2 * 1280 + 255 * 4) as usize..][..4],
        &[200, 0, 0, 255]
    );
    assert_eq!(
        &pixels[(2 * 1280 + 256 * 4) as usize..][..4],
        &[0, 0, 200, 255]
    );

    let hidden = document
        .set_layer_appearance("paint", false, 1.0)
        .unwrap()
        .unwrap();
    texture
        .upload(&gpu.queue, &document.prepare_uploads(&hidden).unwrap())
        .unwrap();
    let cleared = read(&gpu);
    assert_eq!(&cleared[(2 * 1280 + 255 * 4) as usize..][..8], &[0; 8]);
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_tile_preview_uses_document_coordinates_and_premultiplied_blending() {
    let gpu = Gpu::new();
    let texture = TileTexture::new(&gpu.device, &gpu.queue, 257, 3).unwrap();
    let mut document = TiledRasterDocument::new(257, 3).unwrap();
    document.add_layer("paint".into(), "Paint".into()).unwrap();
    let changed = document
        .write_rect("paint", [255, 2, 2, 1], &[200, 0, 0, 255, 0, 0, 200, 255])
        .unwrap()
        .unwrap();
    texture
        .upload(&gpu.queue, &document.prepare_uploads(&changed).unwrap())
        .unwrap();
    let (layout, _) = create_svg_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    let pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &layout,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        include_str!("tile.wgsl"),
        "Tiled preview test",
    );
    let view = texture.texture().create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let tile_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let viewport = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&Uniforms {
                paper: [0.; 4],
                paper_color: [0.; 4],
                paper_transform: [1., 0., 0., 1.],
                paper_offset: [0.; 4],
                pasteboard: [0.0; 4],
                viewport: [305.0, 51.0, 1.0, 1.0],
                appearance: [0.0; 4],
                document: [257.0, 3.0, 0.0, 0.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
    let viewport_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &gpu.uniform_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: viewport.as_entire_binding(),
        }],
    });
    let render = || {
        let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: 305,
                height: 51,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target = output.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &viewport_group, &[]);
            pass.set_bind_group(1, &tile_group, &[]);
            pass.draw(0..6, 0..1);
        }
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 1280 * 51,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(1280),
                    rows_per_image: Some(51),
                },
            },
            wgpu::Extent3d {
                width: 305,
                height: 51,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback")
            .to_vec();
        readback.unmap();
        pixels
    };
    let pixels = render();
    assert_eq!(
        &pixels[(26 * 1280 + 279 * 4) as usize..][..4],
        &[200, 0, 0, 255]
    );
    assert_eq!(
        &pixels[(26 * 1280 + 280 * 4) as usize..][..4],
        &[0, 0, 200, 255]
    );
    assert_eq!(&pixels[(26 * 1280 + 281 * 4) as usize..][..4], &[0; 4]);

    let hidden = document
        .set_layer_appearance("paint", false, 1.0)
        .unwrap()
        .unwrap();
    texture
        .upload(&gpu.queue, &document.prepare_uploads(&hidden).unwrap())
        .unwrap();
    let hidden_pixels = render();
    assert_eq!(
        &hidden_pixels[(26 * 1280 + 279 * 4) as usize..][..8],
        &[0; 8]
    );
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_composite_selection_clips_holes_and_moves_as_one_region() {
    let gpu = Gpu::new();
    let mut selection = Selection::new(SelectionShape::Rectangle, [200.0, 180.0, 220.0, 220.0]);
    selection.regions.extend([
        SelectionRegion {
            paint: None,
            points: Vec::new(),
            radius: 0.,
            shape: SelectionShape::Ellipse,
            bounds: [340.0, 140.0, 240.0, 260.0],
            operation: SelectionOperation::Add,
        },
        SelectionRegion {
            paint: None,
            points: Vec::new(),
            radius: 0.,
            shape: SelectionShape::Rectangle,
            bounds: [280.0, 240.0, 100.0, 60.0],
            operation: SelectionOperation::Subtract,
        },
        SelectionRegion {
            paint: None,
            points: Vec::new(),
            radius: 0.,
            shape: SelectionShape::Rectangle,
            bounds: [400.0, 0.0, 40.0, 640.0],
            operation: SelectionOperation::Subtract,
        },
    ]);
    for selection in [selection.clone(), selection.translated(60.0, 20.0)] {
        for hardness in [0.0, 1.0] {
            let mut stroke = Stroke {
                eraser: false,
                clear: false,
                brush: Brush {
                    no_color: false,
                    simulation: Default::default(),
                    envelope: Default::default(),
                    size: 512.0,
                    hardness,
                    color: [0, 0, 0],
                    ..Default::default()
                },
                points: vec![Point { x: 80.0, y: 300.0 }, Point { x: 880.0, y: 300.0 }],
                pressures: vec![],
                tilts: Vec::new(),
                selection: None,
            };
            let baseline = gpu.render(std::slice::from_ref(&stroke));
            stroke.selection = Some(selection.clone());
            let pixels = gpu.render(std::slice::from_ref(&stroke));
            for y in (150..440).step_by(3) {
                for x in (180..700).step_by(3) {
                    let offset = (((y + 64) * W + x + 32) * 4) as usize;
                    let expected = if selection.contains(Point {
                        x: x as f32 + 0.5,
                        y: y as f32 + 0.5,
                    }) {
                        baseline[offset]
                    } else {
                        255
                    };
                    assert!(
                        pixels[offset].abs_diff(expected) <= 1,
                        "Composite selection mismatch at {x},{y}"
                    );
                }
            }
            save_image(
                "composite-selection.png",
                gpu.render_with_outline(&[stroke], Some(&selection)),
            );
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_outline_has_no_union_seam_or_fully_subtracted_border() {
    let gpu = Gpu::new();
    let white = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            simulation: Default::default(),
            envelope: Default::default(),
            color: [255, 255, 255],
            ..Brush::default()
        },
        points: vec![Point { x: 10.0, y: 10.0 }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let mut selection = Selection::new(SelectionShape::Rectangle, [100.5, 100.5, 100.0, 200.0]);
    selection.regions.push(SelectionRegion {
        paint: None,
        points: Vec::new(),
        radius: 0.,
        shape: SelectionShape::Rectangle,
        bounds: [200.5, 100.5, 100.0, 200.0],
        operation: SelectionOperation::Add,
    });
    let pixels = gpu.render_with_outline(std::slice::from_ref(&white), Some(&selection));
    for y in 180..300 {
        for x in 230..235 {
            assert_eq!(
                pixels[((y * W + x) * 4) as usize],
                255,
                "Internal union seam"
            );
        }
    }
    assert!(
        pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[0] < 180),
        "Visible outline is missing"
    );
    selection.regions.push(SelectionRegion {
        paint: None,
        points: Vec::new(),
        radius: 0.,
        shape: SelectionShape::Rectangle,
        bounds: [0.0, 0.0, 960.0, 640.0],
        operation: SelectionOperation::Subtract,
    });
    let empty = gpu.render_with_outline(&[white], Some(&selection));
    assert!(
        empty.as_chunks::<4>().0.iter().all(|pixel| pixel[0] == 255),
        "An empty selection must have no outline"
    );
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_clips_brush_footprint_and_survives_reload() {
    let gpu = Gpu::new();
    for shape in [SelectionShape::Rectangle, SelectionShape::Ellipse] {
        for inverted in [false, true] {
            for hardness in [0.0, 1.0] {
                let mut doc = Document::default();
                doc.begin_selection(Point { x: 300.0, y: 200.0 }, shape);
                doc.extend_selection(Point { x: 500.0, y: 400.0 }, true);
                if inverted {
                    doc.invert_selection().unwrap();
                }
                let selection = doc.selection().unwrap().clone();
                doc.begin(
                    Point { x: 80.0, y: 300.0 },
                    Brush {
                        no_color: false,
                        simulation: Default::default(),
                        envelope: Default::default(),
                        size: 512.0,
                        hardness,
                        color: [0, 0, 0],
                        ..Default::default()
                    },
                )
                .unwrap();
                doc.extend(Point { x: 880.0, y: 300.0 }).unwrap();
                doc.finish();
                doc.deselect();
                let strokes: Vec<_> = doc.visible_strokes().cloned().collect();
                let pixels = gpu.render(&strokes);
                let mut unrestricted = strokes.clone();
                unrestricted[0].selection = None;
                let baseline = gpu.render(&unrestricted);
                for y in (180..420).step_by(3) {
                    for x in (280..520).step_by(3) {
                        let selected = selection.contains(Point {
                            x: x as f32 + 0.5,
                            y: y as f32 + 0.5,
                        });
                        let offset = (((y + 64) * W + x + 32) * 4) as usize;
                        let value = pixels[offset];
                        if selected {
                            assert!(
                                value.abs_diff(baseline[offset]) <= 1 && value < 240,
                                "Missing paint: {shape:?}, inverted={inverted} at {x},{y}: {value}"
                            );
                        } else {
                            assert!(value >= 254, "Paint leaked outside selection: {shape:?}, inverted={inverted} at {x},{y}: {value}");
                        }
                    }
                }
                let loaded = Document::decode(&doc.encode().unwrap()).unwrap();
                assert_eq!(
                    pixels,
                    gpu.render(&loaded.visible_strokes().cloned().collect::<Vec<_>>())
                );
                save_image(
                    &format!("selection-{shape:?}-{inverted}-{hardness}.png"),
                    pixels,
                );
            }
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_brush_self_crossing_matches_separate_strokes() {
    let gpu = Gpu::new();
    for size in [8.0, 48.0, 128.0] {
        for hardness in [0.0, 0.5, 1.0] {
            let brush = Brush {
                no_color: false,
                size,
                simulation: Default::default(),
                envelope: Default::default(),
                hardness,
                color: [32, 32, 32],
                ..Default::default()
            };
            let continuous = gpu.render(&[figure_eight(brush, 3)]);
            let separate = gpu.render(&vec![figure_eight(brush, 1); 3]);
            let mut max_diff = 0;
            // Region around all six passes through the crossing; excludes pen lifts.
            for y in 284..484 {
                for x in 412..612 {
                    let offset = (y * W as usize + x) * 4;
                    max_diff = max_diff.max(continuous[offset].abs_diff(separate[offset]));
                }
            }
            eprintln!(
                "size={size} hardness={hardness}: self/separate max RGB difference={max_diff}/255"
            );
            save_image(&format!("continuous-{size}-{hardness}.png"), continuous);
            save_image(&format!("separate-{size}-{hardness}.png"), separate);
            assert!(
                max_diff <= 4,
                "Self crossing must match independently composited strokes: {max_diff}"
            );
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_brush_sampling_density_does_not_change_width() {
    let gpu = Gpu::new();
    for hardness in [0.0, 0.5, 1.0] {
        let brush = Brush {
            no_color: false,
            simulation: Default::default(),
            envelope: Default::default(),
            size: 32.0,
            hardness,
            color: [0, 0, 0],
            ..Default::default()
        };
        let sparse = Stroke {
            eraser: false,
            clear: false,
            brush,
            points: vec![Point { x: 80.0, y: 320.0 }, Point { x: 880.0, y: 320.0 }],
            pressures: vec![],
            tilts: Vec::new(),
            selection: None,
        };
        let dense = Stroke {
            eraser: false,
            clear: false,
            brush,
            points: (0..=800)
                .map(|i| Point {
                    x: 80.0 + i as f32,
                    y: 320.0,
                })
                .collect(),
            pressures: vec![],
            tilts: Vec::new(),
            selection: None,
        };
        let a = gpu.render(&[sparse]);
        let b = gpu.render(&[dense]);
        let mut max_diff = 0;
        let mut max_ripple = 0;
        for y in 360..408 {
            let mut low = 255;
            let mut high = 0;
            for x in 200..800 {
                let offset = (y * W as usize + x) * 4;
                max_diff = max_diff.max(a[offset].abs_diff(b[offset]));
                low = low.min(a[offset]);
                high = high.max(a[offset]);
            }
            max_ripple = max_ripple.max(high - low);
        }
        eprintln!("hardness={hardness}: input density difference={max_diff}, straight edge ripple={max_ripple}");
        assert!(max_diff <= 3);
        assert!(max_ripple <= 3);
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_brush_crossings_follow_normal_alpha_including_repeated_passes() {
    let gpu = Gpu::new();
    let brush = Brush {
        no_color: false,
        simulation: Default::default(),
        envelope: Default::default(),
        size: 64.0,
        hardness: 0.0,
        color: [0, 0, 0],
        ..Default::default()
    };
    let line = |reverse: bool| Stroke {
        eraser: false,
        clear: false,
        brush,
        points: (0..=120)
            .map(|i| {
                let x = 180.0 + i as f32 * 5.0;
                Point {
                    x,
                    y: if reverse {
                        320.0 - (x - 480.0) * 0.6
                    } else {
                        320.0 + (x - 480.0) * 0.6
                    },
                }
            })
            .collect(),
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let a = line(false);
    let b = line(true);
    let mut connected = a.clone();
    // The connecting route is well outside the measured crossing region.
    connected
        .points
        .extend([Point { x: 840.0, y: 560.0 }, Point { x: 120.0, y: 560.0 }]);
    connected.points.extend(b.points.clone());
    let first = gpu.render(std::slice::from_ref(&a));
    let second = gpu.render(std::slice::from_ref(&b));
    let split = gpu.render(&[a.clone(), b.clone()]);
    let joined = gpu.render(&[connected]);
    let repeated = gpu.render(&[a.clone(), b.clone(), a.clone(), b.clone(), a, b]);
    let decode = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let encode = |v: f32| {
        let s = if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round() as u8
    };
    let mut max_formula_diff = 0;
    let mut max_self_diff = 0;
    for y in 354..414 {
        for x in 482..542 {
            let i = (y * W as usize + x) * 4;
            let transmission = decode(first[i]) * decode(second[i]);
            max_formula_diff = max_formula_diff.max(split[i].abs_diff(encode(transmission)));
            max_formula_diff =
                max_formula_diff.max(repeated[i].abs_diff(encode(transmission.powi(3))));
            max_self_diff = max_self_diff.max(split[i].abs_diff(joined[i]));
        }
    }
    eprintln!("crossing alpha reference difference={max_formula_diff}/255, connected/separate={max_self_diff}/255");
    save_image("crossing-one-stroke.png", joined);
    save_image("crossing-two-strokes.png", split);
    save_image("crossing-six-passes.png", repeated);
    assert!(
        max_formula_diff <= 4,
        "Compositing must follow source-over, not maximum coverage"
    );
    assert!(
        max_self_diff <= 4,
        "Pen lifts must not change the crossing profile"
    );
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_vector_drag_translates_cached_content_and_clips_to_document() {
    let gpu = Gpu::new();
    let (layout, pipeline) = create_svg_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    let source = r#"<svg xmlns="http://www.w3.org/2000/svg" width="960" height="640"><rect x="20" y="20" width="20" height="20" fill="red"/></svg>"#;
    let raster = vector::rasterize_svg(source, 960, 640).unwrap();
    assert!(raster.fully_contained);
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: 960,
                height: 640,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &raster.pixels,
    );
    let view = texture.create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&Default::default());
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let render = |offset: [f32; 2]| {
        let buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&Uniforms {
                    paper: [0.; 4],
                    paper_color: [0.; 4],
                    paper_transform: [1., 0., 0., 1.],
                    paper_offset: [0.; 4],
                    pasteboard: [0.0; 4],
                    viewport: [W as f32, H as f32, 1.0, 960.0 / 976.0],
                    appearance: [0.0; 4],
                    document: [960.0, 640.0, offset[0], offset[1]],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let uniforms = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let size = wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        };
        let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = output.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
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
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &uniforms, &[]);
            pass.set_bind_group(1, &group, &[]);
            pass.draw(0..6, 0..1);
        }
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (W * H * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(W * 4),
                    rows_per_image: Some(H),
                },
            },
            size,
        );
        gpu.queue.submit(Some(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback")
            .to_vec();
        readback.unmap();
        data
    };
    let alpha = |image: &[u8], x: u32, y: u32| image[((y * W + x) * 4 + 3) as usize];
    let original = render([0.0, 0.0]);
    let moved = render([100.0, 50.0]);
    assert_eq!(alpha(&original, 62, 94), 255);
    assert_eq!(alpha(&moved, 62, 94), 0);
    assert_eq!(alpha(&moved, 162, 144), 255);
    let clipped = render([-30.0, 0.0]);
    assert_eq!(
        alpha(&clipped, 27, 94),
        0,
        "Do not paint onto the gray workspace"
    );
    assert_eq!(alpha(&clipped, 37, 94), 255);
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_text_frame_overlay_pipeline_is_valid() {
    let gpu = Gpu::new();
    let validation_scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&gpu.uniform_layout)],
            immediate_size: 0,
        });
    let pipeline =
        frame_overlay::pipeline(&gpu.device, &layout, wgpu::TextureFormat::Rgba8UnormSrgb);
    let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let viewport = Viewport {
        pasteboard_color: None,
        width: W,
        height: H,
        scale: 1.0,
        zoom: 1.0,
        dark: false,
        pan_x: 0.0,
        pan_y: 0.0,
        document_width: 960.0,
        document_height: 640.0,
        canvas_color: CanvasColor::White,
    };
    let (buffer, count) = frame_overlay::buffer(
        &gpu.device,
        FrameOverlay {
            corners: [[10., 10.], [400., 10.], [400., 200.], [10., 200.]],
            handles: true,
            baseline: None,
        },
        viewport,
    );
    let view = output.create_view(&Default::default());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &gpu.uniforms, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..count, 0..1);
    }
    gpu.queue.submit(Some(encoder.finish()));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    assert!(pollster::block_on(validation_scope.pop()).is_none());
}

#[test]
#[ignore = "requires a GPU adapter"]
fn gpu_channel_components_and_alpha() {
    let gpu = Gpu::new();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (layout, _) = create_svg_pipeline(&gpu.device, &gpu.uniform_layout, format);
    let pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &layout,
        format,
        include_str!("channel.wgsl"),
        "Channel test",
    );
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let texture = |usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let source = texture(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let output = texture(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    gpu.queue.write_texture(
        source.as_image_copy(),
        &[255, 0, 0, 128],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        size,
    );
    let source_view = source.create_view(&Default::default());
    let output_view = output.create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&Default::default());
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    for (mode, expected) in [
        (0, 127),
        (1, 255),
        (2, 0),
        (3, 0),
        (4, 128),
        (5, 255),
        (6, 0),
        (7, 0),
        (8, 255),
    ] {
        let buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&Uniforms {
                    paper: [0.; 4],
                    paper_color: [0.; 4],
                    paper_transform: [1., 0., 0., 1.],
                    paper_offset: [0.; 4],
                    pasteboard: [0.0; 4],
                    viewport: [1., 1., 1., 1.],
                    appearance: [(mode * 2) as f32, 0., 0., 0.],
                    document: [1., 1., 0., if mode == 0 { 1. } else { 0. }],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let uniforms = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &output_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &uniforms, &[]);
            pass.set_bind_group(1, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            size,
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let bytes = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback");
        for value in &bytes[..3] {
            assert!(
                (i32::from(*value) - expected).abs() <= 1,
                "mode {mode}: {bytes:?}"
            );
        }
        assert_eq!(bytes[3], if mode == 0 { 128 } else { 255 });
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_svg_rect_upload_matches_full_image_after_move_clear_and_undo() {
    let gpu = Gpu::new();
    let (width, height) = (257u32, 7u32);
    let stride = width as usize * 4;
    let empty = vec![0; stride * height as usize];
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some("SVG differential upload regression"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &empty,
    );
    let mut first = empty.clone();
    first[stride + 7 * 4..stride + 7 * 4 + 4].copy_from_slice(&[64, 32, 16, 128]);
    let mut moved = empty.clone();
    moved[6 * stride + 256 * 4..6 * stride + 257 * 4].copy_from_slice(&[1, 0, 0, 1]);
    let mut previous = empty.clone();
    for next in [&first, &moved, &empty, &first, &first] {
        let rect = changed_svg_rect(&previous, next, stride);
        upload_svg_rect(&gpu.queue, &texture, next, stride, rect);
        assert_svg_readback(&gpu, &texture, width, height, next);
        previous.clone_from(next);
    }
}

fn assert_svg_readback(gpu: &Gpu, texture: &wgpu::Texture, width: u32, height: u32, next: &[u8]) {
    let stride = width as usize * 4;
    let pitch = (width * 4).div_ceil(256) as u64 * 256;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("SVG readback"),
        size: pitch * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch as u32),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer
        .slice(..)
        .get_mapped_range()
        .expect("GPU buffer mapped after successful map callback");
    for y in 0..height as usize {
        assert_eq!(
            &data[y * pitch as usize..y * pitch as usize + stride],
            &next[y * stride..(y + 1) * stride]
        );
    }
    drop(data);
    buffer.unmap();
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_large_svg_row_transfer_preserves_every_byte() {
    use frame_cache::PreparedDisplayLayer;
    let gpu = Gpu::new();
    let uploader = frame_cache::SvgWorkerUploader::new(&gpu.device, &gpu.queue);
    let (w, h) = (2049, 4096);
    let mut expected = vec![0; w * h * 4];
    // Exercise the last row, odd row pitch and barely visible edge pixels.
    for index in 0..4 {
        if index == 3 {
            expected[..4].copy_from_slice(&[0, 0, 0, 1]);
            expected[(w - 1) * 4..w * 4].copy_from_slice(&[0, 0, 0, 1]);
        } else if index > 0 {
            let row = if index == 1 { h - 1 } else { 0 };
            expected[(row * w + w / 2) * 4..(row * w + w / 2) * 4 + 4]
                .copy_from_slice(&[1, 0, 1, 1]);
        }
        let image = PreparedSvgLayer {
            id: "test".into(),
            source: String::new(),
            size: (w as u32, h as u32),
            opacity: 1.,
            fully_contained: true,
            pixels: expected.clone(),
        };
        let result = PreparedDisplayLayer::Full(image).compact_for_transfer();
        if index == 3 {
            let result = uploader.upload_dense(result).unwrap();
            assert_eq!(result.pixel_bytes(), 0);
            let PreparedDisplayLayer::Texture(layer) = result else {
                panic!("expected worker texture")
            };
            assert_svg_readback(&gpu, &layer.pixels.texture, w as u32, h as u32, &expected);
            continue;
        }
        let PreparedDisplayLayer::Rows(rows) = uploader.upload_dense(result).unwrap() else {
            panic!("expected compact payload")
        };
        assert_eq!(rows.pixels.bytes.len(), [0, 4, h * 4][index]);
        let texture = upload_svg_rows(
            &gpu.device,
            &gpu.queue,
            rows.size,
            rows.pixels.origin,
            rows.pixels.width,
            &rows.pixels.bytes,
        )
        .unwrap();
        assert_svg_readback(&gpu, &texture, rows.size.0, rows.size.1, &expected);
    }

    // An optional native QA document also exercises the actual source rasterizer.
    if let Some(path) = std::env::var_os("LUMAPAINT_SVG_TRANSFER_DOCUMENT") {
        let document = Document::decode(&std::fs::read(path).unwrap()).unwrap();
        let (w, h) = document.dimensions();
        let mut compared = 0;
        for layer in document.artwork_svg_layers().filter(|layer| layer.visible) {
            let full = prepare_svg_layer(layer, w, h).unwrap();
            let expected = full.pixels.clone();
            let prepared = PreparedDisplayLayer::Full(full).compact_for_transfer();
            let texture = match uploader.upload_dense(prepared).unwrap() {
                PreparedDisplayLayer::Texture(layer) => layer.pixels.texture,
                PreparedDisplayLayer::Rows(rows) => upload_svg_rows(
                    &gpu.device,
                    &gpu.queue,
                    rows.size,
                    rows.pixels.origin,
                    rows.pixels.width,
                    &rows.pixels.bytes,
                )
                .unwrap(),
                _ => continue,
            };
            assert_svg_readback(&gpu, &texture, w, h, &expected);
            compared += 1;
        }
        assert!(compared > 0, "fixture must contain a large SVG layer");
        eprintln!("verified {compared} SVG textures at {w} x {h}");
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_pixel_tile_upload_preserves_untouched_pixels_opacity_and_edge_clears() {
    let gpu = Gpu::new();
    let (width, height) = (257u32, 7u32);
    let stride = width as usize * 4;
    let empty = vec![0; stride * height as usize];
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some("SVG differential upload regression"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &empty,
    );
    let mut first = empty.clone();
    first[stride + 7 * 4..stride + 7 * 4 + 4].copy_from_slice(&[64, 32, 16, 128]);
    let mut moved = empty.clone();
    moved[6 * stride + 256 * 4..6 * stride + 257 * 4].copy_from_slice(&[1, 0, 0, 1]);
    let mut previous = empty.clone();
    for next in [&first, &moved, &empty, &first, &first] {
        let mut uploads = Vec::new();
        for x in 0..2 {
            let tile_width = (width - x * TILE_SIZE).min(TILE_SIZE);
            let mut pixels = vec![0; (TILE_SIZE * TILE_SIZE * 4) as usize];
            let mut changed = false;
            for y in 0..height as usize {
                let start = y * stride + (x * TILE_SIZE * 4) as usize;
                let end = start + tile_width as usize * 4;
                changed |= next[start..end] != previous[start..end];
                let dest = y * TILE_SIZE as usize * 4;
                pixels[dest..dest + tile_width as usize * 4].copy_from_slice(&next[start..end]);
            }
            if changed {
                uploads.push(TileUpload {
                    coord: TileCoord { x, y: 0 },
                    origin: [x * TILE_SIZE, 0],
                    extent: [tile_width, height],
                    bytes_per_row: TILE_SIZE * 4,
                    pixels,
                });
            }
        }
        upload_pixel_tiles(
            &gpu.queue,
            &texture,
            ValidatedTileUploads::new((width, height), uploads).unwrap(),
            0.5,
        );
        let pitch = 1280;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SVG readback"),
            size: pitch * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch as u32),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback");
        for y in 0..height as usize {
            assert_eq!(
                &data[y * pitch as usize..y * pitch as usize + stride],
                &next[y * stride..(y + 1) * stride]
                    .iter()
                    .map(|value| (f32::from(*value) * 0.5).round() as u8)
                    .collect::<Vec<_>>()
            );
        }
        drop(data);
        buffer.unmap();
        previous.clone_from(next);
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_reduced_thin_diagonal_has_continuous_coverage() {
    let gpu = Gpu::new_with_viewport(1., 0.4);
    let stroke = Stroke {
        tilts: Vec::new(),
        brush: Brush {
            size: 1.,
            hardness: 1.,
            color: [0; 3],
            ..Default::default()
        },
        points: vec![Point { x: 200., y: 200. }, Point { x: 760., y: 440. }],
        pressures: vec![1.; 2],
        eraser: false,
        clear: false,
        selection: None,
    };
    let pixels = gpu.render_raster_strokes(&[stroke], 1, false);
    // The middle of the line stays well inside the document at this zoom.
    for x in W / 2 - 80..W / 2 + 80 {
        assert!(
            (H / 2 - 45..H / 2 + 45).any(|y| pixels[((y * W + x) * 4) as usize] < 254),
            "thin diagonal disappeared at column {x}"
        );
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_background_and_pixel_layer_brush_width_match_across_zoom() {
    for (scale, zoom) in [
        (1., 0.2),
        (1., 0.5),
        (1., 960. / 976.),
        (1., 2.),
        (2., 0.5),
        (2., 2.),
    ] {
        let gpu = Gpu::new_with_viewport(scale, zoom);
        for size in [8., 24., 64.] {
            for hardness in [0., 0.5, 1.] {
                for pressure in [0.4, 1.] {
                    let stroke = Stroke {
                        eraser: false,
                        clear: false,
                        brush: Brush {
                            size,
                            hardness,
                            color: [0; 3],
                            ..Default::default()
                        },
                        points: vec![Point { x: 200., y: 320. }, Point { x: 760., y: 320. }],
                        pressures: vec![pressure; 2],
                        tilts: Vec::new(),
                        selection: None,
                    };
                    let direct = gpu.render(std::slice::from_ref(&stroke));
                    let pixel = gpu.render_pixel_strokes(&[stroke]);
                    // Integrate coverage through the middle of a horizontal line.
                    // Measure in physical screen pixels, including soft brush edges.
                    let width = |image: &[u8]| -> f32 {
                        let mut total = 0.;
                        for x in W / 2 - 4..W / 2 + 4 {
                            for y in 0..H {
                                let s = image[((y * W + x) * 4) as usize] as f32 / 255.;
                                let linear = if s <= 0.04045 {
                                    s / 12.92
                                } else {
                                    ((s + 0.055) / 1.055).powf(2.4)
                                };
                                total += 1. - linear;
                            }
                        }
                        total / 8.
                    };
                    let a = width(&direct);
                    let b = width(&pixel);
                    eprintln!("scale={scale} zoom={zoom} size={size} hardness={hardness} pressure={pressure}: background={a:.2}px pixel={b:.2}px");
                    // One document pixel in the raster layer can cover multiple
                    // display pixels at high zoom. Allow that sampling precision,
                    // never a zoom-dependent expansion of the brush itself.
                    let physical_scale = ((W as f32 / scale - 48.) / 960.)
                        .min((H as f32 / scale - 48.) / 640.)
                        * zoom
                        * scale;
                    assert!((a - b).abs() <= physical_scale.max(1.0),
                        "layer-dependent width beyond raster sampling precision: background={a}, pixel={b}");
                }
            }
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_artboard_exterior_pipeline_is_valid() {
    let gpu = Gpu::new();
    let validation_scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (layout, _) = create_svg_pipeline(&gpu.device, &gpu.uniform_layout, format);
    let _pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &layout,
        format,
        include_str!("workspace.wgsl"),
        "Artboard exterior test",
    );
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    assert!(pollster::block_on(validation_scope.pop()).is_none());
}

#[test]
#[ignore = "requires a GPU adapter"]
fn gpu_artboard_exterior_masks_page_pixels() {
    let gpu = Gpu::new();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (layout, _) = create_svg_pipeline(&gpu.device, &gpu.uniform_layout, format);
    let pipeline = create_textured_layer_pipeline(
        &gpu.device,
        &gpu.uniform_layout,
        &layout,
        format,
        include_str!("workspace.wgsl"),
        "Exterior mask test",
    );
    let full_pipeline = create_layer_pipeline_with_fragment(
        &gpu.device,
        &[&gpu.uniform_layout, &layout],
        format,
        include_str!("workspace.wgsl"),
        "Full effects test",
        "fs_full",
    );
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let texture = |usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let source = texture(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let output = texture(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    gpu.queue.write_texture(
        source.as_image_copy(),
        &[255, 0, 0, 128],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        size,
    );
    let source_view = source.create_view(&Default::default());
    let output_view = output.create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&Default::default());
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    for (full, pan, zoom, expected_alpha) in [
        (false, 0.0, 1.0 / 13.0, 0),
        (false, 100.0, 1.0 / 13.0, 128),
        (false, 0.0, 640.0 / 13.0, 128),
        (true, 0.0, 1.0 / 13.0, 128),
        (true, 100.0, 1.0 / 13.0, 128),
        (true, 0.0, 640.0 / 13.0, 128),
    ] {
        let buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&Uniforms {
                    paper: [0.; 4],
                    paper_color: [0.; 4],
                    paper_transform: [1., 0., 0., 1.],
                    paper_offset: [0.; 4],
                    pasteboard: [0.0; 4],
                    viewport: [100., 100., 1., zoom],
                    appearance: [0., pan, 0., 0.],
                    document: [4., 4., 0., 0.],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let uniforms = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &output_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(if full { &full_pipeline } else { &pipeline });
            pass.set_bind_group(0, &uniforms, &[]);
            pass.set_bind_group(1, &group, &[]);
            pass.draw(0..6, 0..1);
        }
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            size,
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let bytes = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback");
        assert_eq!(bytes[3], expected_alpha, "pan {pan}: {bytes:?}");
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn gpu_object_texture_moves_across_artboard_without_reupload() {
    verify_object_texture_moves(false);
}

#[cfg(all(feature = "skia", target_os = "macos"))]
#[test]
#[ignore = "requires a Metal adapter"]
fn gpu_shared_object_texture_moves_across_artboard_without_reupload() {
    verify_object_texture_moves(true);
}

fn verify_object_texture_moves(shared: bool) {
    let gpu = Gpu::new();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (texture_layout, _) = create_svg_pipeline(&gpu.device, &gpu.uniform_layout, format);
    let geometry_layout = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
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
    let pipeline = create_layer_pipeline(
        &gpu.device,
        &[&gpu.uniform_layout, &texture_layout, &geometry_layout],
        format,
        include_str!("object.wgsl"),
        "Object translation regression",
    );
    let mut document = Document::default();
    let id = document.add_vector_layer().unwrap();
    document
        .upsert_vector_object(
            &id,
            lumapaint_core::vector::VectorObject {
                id: "rect".into(),
                name: "Rectangle".into(),
                path: lumapaint_core::vector::VectorPath {
                    data: "M-20 10H40V40H-20Z".into(),
                    fill_rule: Default::default(),
                },
                transform: [1., 0., 0., 1., 0., 0.],
                fill: Some(lumapaint_core::vector::VectorPaint {
                    registration: false,
                    color: [255, 0, 0, 128],
                }),
                stroke: None,
                stroke_width: 0.,
                stroke_style: Default::default(),
                fill_gradient: None,
                stroke_gradient: None,
                image_frame: None,
                live_corners: None,
                rectangle_radii: None,
                opacity: 1.,
                blend_mode: "normal".into(),
                group_path: vec![],
                clipping_group: None,
                bounds_reset: false,
                visible: true,
                kind: lumapaint_core::vector::VectorObjectKind::Path,
                control_points: vec![],
                text: None,
            },
        )
        .unwrap();
    document.select_vector_objects(vec!["rect".into()]).unwrap();
    assert_eq!(document.dimensions(), (960, 640));
    let source = document.svg_layers().next().unwrap().source.clone();
    let (pixels, rectangle) = vector::rasterize_svg_object(&source, (960, 640)).unwrap();
    // This upload and the object rectangle are reused for every drag frame.
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size: wgpu::Extent3d {
                width: rectangle[2] as u32,
                height: rectangle[3] as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &pixels,
    );
    #[cfg(all(feature = "skia", target_os = "macos"))]
    let texture = if shared {
        let (shared_texture, bounds) =
            vector::rasterize_svg_object_shared(&gpu.device, &gpu.queue, &source, (960, 640), 1.0)
                .unwrap();
        assert_eq!(bounds, rectangle);
        shared_texture
    } else {
        texture
    };
    #[cfg(not(all(feature = "skia", target_os = "macos")))]
    assert!(!shared);
    let texture_view = texture.create_view(&wgpu::TextureViewDescriptor {
        swizzle: wgpu::TextureComponentSwizzle::default(),
        format: Some(format),
        ..Default::default()
    });
    let sampler = gpu.device.create_sampler(&Default::default());
    let image = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &texture_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&texture_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let bounds_buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&rectangle),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
    let geometry = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &geometry_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: bounds_buffer.as_entire_binding(),
        }],
    });
    let layer = document.svg_layers().next().unwrap();
    let mut cache = ObjectLayerCache {
        state: object_cache_state::ObjectCacheState::new(&document, layer, true),
        objects: layer.vector_objects.clone(),
        source: layer.source.clone(),
        selected_ids: vec!["rect".into()],
        opacity: 1.,
        document_size: (960, 640),
        bytes: pixels.len(),
        upload_bytes: 0,
        runs: vec![ObjectRun {
            object_id: None,
            selected: true,
            rectangle,
            geometry_buffer: bounds_buffer,
            geometry,
            cached: CachedSvg {
                _capacity_lease: gpu_metrics::CachedTextureLease::new(&texture),
                source_identity: None,
                gpu_effects: false,
                comparison_pixels: Default::default(),
                fully_contained: true,
                source: String::new(),
                opacity: 1.,
                size: (rectangle[2] as u32, rectangle[3] as u32),
                _texture: texture,
                bind_group: image,
            },
        }],
    };
    let retained_source = cache.source.as_ptr();
    let retained_path = cache.objects[0].path.data.as_ptr();
    let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = output.create_view(&Default::default());
    let mut previous_offset = 0.;
    for (action, offset) in [(0, -10.), (0, 40.), (0, 960.), (1, 40.), (2, 960.)] {
        match action {
            0 => {
                document
                    .move_selected_vectors(offset - previous_offset, 0.)
                    .unwrap();
            }
            1 => document.undo(),
            _ => document.redo(),
        }
        let layer = document.svg_layers().next().unwrap();
        let delta = cache.journal_translation(&document, layer).unwrap();
        assert_eq!(delta.offset, [offset - previous_offset, 0.]);
        let metrics =
            cache.apply_translation(&gpu.queue, &document, layer, delta.offset, Some(delta));
        assert_eq!(metrics.journal_objects, 1);
        assert_eq!(metrics.legacy_objects, 0);
        assert_eq!(metrics.svg_copy_bytes, 0);
        assert_eq!(metrics.uniform_bytes, 16);
        assert!(cache.matches_content(&document, layer));
        assert_eq!(cache.source.as_ptr(), retained_source);
        assert_eq!(cache.objects[0].path.data.as_ptr(), retained_path);
        previous_offset = offset;
        let uniforms_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&Uniforms {
                    paper: [0.; 4],
                    paper_color: [0.; 4],
                    paper_transform: [1., 0., 0., 1.],
                    paper_offset: [0.; 4],
                    pasteboard: [0.0; 4],
                    viewport: [W as f32, H as f32, 1., 960. / 976.],
                    appearance: [0.; 4],
                    document: [960., 640., 0., 0.],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let uniforms = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms_buffer.as_entire_binding(),
            }],
        });
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (W * H * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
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
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &uniforms, &[]);
            pass.set_bind_group(1, &cache.runs[0].cached.bind_group, &[]);
            pass.set_bind_group(2, &cache.runs[0].geometry, &[]);
            pass.draw(0..6, 0..1);
        }
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(W * 4),
                    rows_per_image: Some(H),
                },
            },
            wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("GPU buffer mapped after successful map callback");
        let x = (42. + offset) as usize;
        let pixel = (89 * W as usize + x) * 4;
        assert_eq!(data[pixel + 3], 128, "offset {offset}");
        assert!(data[pixel] > 0 && data[pixel + 1] == 0);
        assert_eq!(data[(89 * W as usize + 500) * 4 + 3], 0);
    }
}
#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_path_selection_matches_cpu_for_concave_polygon_brush_and_subtraction() {
    let gpu = Gpu::new();
    let mut doc = Document::default();
    doc.set_path_selection(
        vec![
            Point { x: 200., y: 180. },
            Point { x: 520., y: 180. },
            Point { x: 520., y: 240. },
            Point { x: 300., y: 240. },
            Point { x: 300., y: 420. },
            Point { x: 200., y: 420. },
        ],
        0.,
        lumapaint_core::selection::SelectionMode::Replace,
    )
    .unwrap();
    doc.set_path_selection(
        vec![Point { x: 240., y: 280. }, Point { x: 560., y: 360. }],
        25.,
        lumapaint_core::selection::SelectionMode::Add,
    )
    .unwrap();
    doc.set_path_selection(
        vec![Point { x: 260., y: 300. }],
        12.,
        lumapaint_core::selection::SelectionMode::Subtract,
    )
    .unwrap();
    let selection = doc.selection().unwrap().clone();
    doc.set_path_selection(
        vec![
            Point { x: 220., y: 160. },
            Point { x: 460., y: 160. },
            Point { x: 460., y: 400. },
            Point { x: 220., y: 400. },
        ],
        0.,
        lumapaint_core::selection::SelectionMode::Intersect,
    )
    .unwrap();
    let intersection = doc.selection().unwrap().clone();
    let stroke = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            size: 512.,
            hardness: 1.,
            color: [0; 3],
            ..Default::default()
        },
        points: vec![Point { x: 80., y: 300. }, Point { x: 880., y: 300. }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let baseline = gpu.render(std::slice::from_ref(&stroke));
    let point = |(x, y)| Point { x, y };
    doc.set_path_selection(
        vec![
            (200., 200.),
            (260., 200.),
            (260., 260.),
            (200., 260.),
            (200., 200.),
            (440., 350.),
            (500., 350.),
            (500., 410.),
            (440., 410.),
            (440., 350.),
            (200., 200.),
        ]
        .into_iter()
        .map(point)
        .collect(),
        0.,
        lumapaint_core::selection::SelectionMode::Replace,
    )
    .unwrap();
    let disconnected = doc.selection().unwrap().clone();
    doc.set_path_selection(
        vec![(200., 200.), (300., 300.), (400., 400.)]
            .into_iter()
            .map(point)
            .collect(),
        0.,
        lumapaint_core::selection::SelectionMode::Replace,
    )
    .unwrap();
    let degenerate = doc.selection().unwrap().clone();
    for selection in [
        selection.clone(),
        selection.translated(60., 20.),
        intersection,
        disconnected,
        degenerate,
    ] {
        let mut clipped = stroke.clone();
        clipped.selection = Some(selection.clone());
        let pixels = gpu.render(&[clipped]);
        for y in (150..470).step_by(3) {
            for x in (180..700).step_by(3) {
                let offset = (((y + 64) * W + x + 32) * 4) as usize;
                let expected = if selection.contains(Point {
                    x: x as f32 + 0.5,
                    y: y as f32 + 0.5,
                }) {
                    baseline[offset]
                } else {
                    255
                };
                assert!(
                    pixels[offset].abs_diff(expected) <= 1,
                    "Path selection mismatch at {x},{y}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn gpu_retained_text_frames_match_full_layer_at_multiple_zooms() {
    for opacity in [1.0, 0.5, 0.01, 0.0] {
        retained_text_frames_comparison(opacity, false, false);
        retained_text_frames_comparison(opacity, true, false);
        retained_text_frames_comparison(opacity, true, true);
    }
}

fn retained_text_frames_comparison(opacity: f32, overlap: bool, tiled: bool) {
    use frame_cache::{FrameRasterCache, PreparedDisplayLayer};
    use lumapaint_core::document::TextSettings;
    use lumapaint_core::vector::VectorText;
    let gpu = Gpu::new();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (images, _) = create_svg_pipeline(&gpu.device, &gpu.uniform_layout, format);
    let geometry = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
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
    let pipeline = create_layer_pipeline(
        &gpu.device,
        &[&gpu.uniform_layout, &images, &geometry],
        format,
        include_str!("object.wgsl"),
        "Retained text comparison",
    );
    let mut document = Document::default();
    for (index, y) in [80., if overlap { 90. } else { 240. }]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            let id = document.svg_layers().next().unwrap().id.clone();
            document.select_layer(id).unwrap();
        }
        document
            .set_text_object(TextSettings {
                id: None,
                text: VectorText {
                    content: "English 日本語 简体中文 ffi".into(),
                    font_size: 32.,
                    box_width: 500.,
                    box_height: Some(80.),
                    ..Default::default()
                },
                position: [80., y],
                color: [160, 40, 90],
            })
            .unwrap();
    }
    let mut layer = document.svg_layers().next().unwrap().clone();
    layer.opacity = opacity;
    let layer = &layer;
    let full = prepare_svg_layer(layer, 960, 640).unwrap();
    let PreparedDisplayLayer::Text(prepared) = FrameRasterCache::default()
        .prepare_display_layer(layer, 960, 640)
        .unwrap()
    else {
        panic!("expected independent text")
    };
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let image = |pixels: &[u8], rect: [f32; 4], external: Option<&wgpu::Texture>| {
        let uploaded = external.is_none().then(|| {
            gpu.device.create_texture_with_data(
                &gpu.queue,
                &wgpu::TextureDescriptor {
                    texture_binding_view_dimension: None,
                    label: None,
                    size: wgpu::Extent3d {
                        width: rect[2] as u32,
                        height: rect[3] as u32,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                pixels,
            )
        });
        let texture = external.unwrap_or_else(|| uploaded.as_ref().unwrap());
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &images,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&rect),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bounds = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &geometry,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        (bind, bounds)
    };
    let reference = vec![image(&full.pixels, [0., 0., 960., 640.], None)];
    let uploads: Vec<_> = prepared
        .frames
        .iter()
        .map(|frame| {
            let frame = &frame.frame;
            let width = frame.width as u32;
            let height = (frame.pixels.len() / (frame.width * 4)) as u32;
            let texture = gpu.device.create_texture_with_data(
                &gpu.queue,
                &wgpu::TextureDescriptor {
                    texture_binding_view_dimension: None,
                    label: None,
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &frame.pixels,
            );
            (
                texture,
                [
                    frame.origin.0 as f32,
                    frame.origin.1 as f32,
                    width as f32,
                    height as f32,
                ],
            )
        })
        .collect();
    let composite = gpu.device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: 960,
            height: 640,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    // A reused layer may contain old glyphs anywhere; clearing must remove them.
    let mut stale = gpu.device.create_command_encoder(&Default::default());
    let stale_view = composite.create_view(&Default::default());
    {
        let _pass = stale.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &stale_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 1.,
                        g: 0.,
                        b: 1.,
                        a: 1.,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    gpu.queue.submit([stale.finish()]);
    compose_retained_text_gpu(
        &gpu.device,
        &gpu.queue,
        &composite,
        uploads.iter().map(|(texture, rect)| (texture, *rect)),
        None,
    );
    let retained = vec![image(&[], [0., 0., 960., 640.], Some(&composite))];
    let mut scratch = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 32768,
        usage: wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    }));
    for zoom in [1.0, 0.5, 1.7] {
        let buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&Uniforms {
                    paper: [0.; 4],
                    paper_color: [0.; 4],
                    paper_transform: [1., 0., 0., 1.],
                    paper_offset: [0.; 4],
                    viewport: [W as f32, H as f32, 1., 960. / 976. * zoom],
                    appearance: [0.; 4],
                    document: [960., 640., 0., 0.],
                    pasteboard: [0.; 4],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let uniforms = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let render = |runs: &[(wgpu::BindGroup, wgpu::BindGroup)]| {
            let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: None,
                size: wgpu::Extent3d {
                    width: W,
                    height: H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(W * H * 4),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let view = output.create_view(&Default::default());
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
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
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &uniforms, &[]);
                for (image, bounds) in runs {
                    pass.set_bind_group(1, image, &[]);
                    pass.set_bind_group(2, bounds, &[]);
                    pass.draw(0..6, 0..1);
                }
            }
            encoder.copy_texture_to_buffer(
                output.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(W * 4),
                        rows_per_image: Some(H),
                    },
                },
                wgpu::Extent3d {
                    width: W,
                    height: H,
                    depth_or_array_layers: 1,
                },
            );
            gpu.queue.submit([encoder.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
            gpu.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            rx.recv().unwrap().unwrap();
            let pixels = readback.slice(..).get_mapped_range().unwrap().to_vec();
            readback.unmap();
            pixels
        };
        let first = &prepared.frames[0].frame;
        let base = uploads[0].1;
        let mut previous_x = base[0];
        // Move one frame, delete it, then restore it; leave the other GPU frame untouched.
        for shift in [Some(32u32), None, Some(0)] {
            let mut dirty = vec![[
                previous_x as u32,
                base[1] as u32,
                base[2] as u32,
                base[3] as u32,
            ]];
            let mut expected = full.pixels.clone();
            for row in 0..base[3] as usize {
                let start = ((base[1] as usize + row) * 960 + base[0] as usize) * 4;
                expected[start..start + first.width * 4].fill(0);
            }
            let copies = shift.map(|shift| {
                let rect = [base[0] + shift as f32, base[1], base[2], base[3]];
                dirty.push(rect.map(|value| value as u32));
                previous_x = rect[0];
                for (row, pixels) in first.pixels.chunks_exact(first.width * 4).enumerate() {
                    let start =
                        ((first.origin.1 + row) * 960 + first.origin.0 + shift as usize) * 4;
                    expected[start..start + pixels.len()].copy_from_slice(pixels);
                }
                (&uploads[0].0, rect)
            });
            if performance::enabled() {
                performance::take();
            }
            let plan = text_copy_plan::Plan {
                clears: dirty,
                copies: if shift.is_some() { vec![0] } else { vec![] },
            };
            let incoming = uploads.iter().enumerate().map(|(index, (texture, rect))| {
                if index == 0 {
                    copies.unwrap_or((texture, *rect))
                } else {
                    (texture, *rect)
                }
            });
            if overlap {
                let left = plan.clears.iter().map(|r| r[0]).min().unwrap();
                let top = plan.clears.iter().map(|r| r[1]).min().unwrap();
                let right = plan.clears.iter().map(|r| r[0] + r[2]).max().unwrap();
                let bottom = plan.clears.iter().map(|r| r[1] + r[3]).max().unwrap();
                // Extra columns exercise unaligned row strides and ignored trailing pixels.
                let padded_right = right + 3;
                let padded_left = left - 2;
                let mut patch_pixels = Vec::new();
                for y in top..bottom {
                    patch_pixels.extend_from_slice(
                        &expected[((y * 960 + padded_left) * 4) as usize
                            ..((y * 960 + padded_right) * 4) as usize],
                    );
                }
                let frame = frame_cache::CroppedFrame {
                    pixels: patch_pixels,
                    origin: (padded_left as usize, top as usize),
                    width: (padded_right - padded_left) as usize,
                };
                let uploaded = if tiled {
                    let image = tiled_rgba::TiledRgba::from_rgba(
                        frame.width as u32,
                        bottom - top,
                        &frame.pixels,
                    )
                    .unwrap();
                    image
                        .upload_region(
                            &gpu.queue,
                            &composite,
                            tiled_rgba::Region {
                                x: left - padded_left,
                                y: 0,
                                width: right - left,
                                height: bottom - top,
                            },
                            [left, top],
                        )
                        .unwrap()
                } else {
                    upload_text_patch_gpu(
                        &gpu.queue,
                        &composite,
                        &frame,
                        [left as usize, top as usize, right as usize, bottom as usize],
                    )
                    .unwrap()
                };
                assert_eq!(uploaded, ((right - left) * (bottom - top) * 4) as usize);
                if performance::enabled() && !tiled {
                    let stats = performance::take();
                    assert_eq!(
                        stats.counts.get("text_overlap_patch_uploaded_bytes"),
                        Some(&(uploaded as u64))
                    );
                    assert_eq!(
                        stats
                            .counts
                            .get("retained_text_gpu_full_clears")
                            .copied()
                            .unwrap_or(0),
                        0
                    );
                }
            } else {
                update_retained_text_gpu(
                    &gpu.device,
                    &gpu.queue,
                    &composite,
                    incoming,
                    Some(&plan),
                    &mut scratch,
                );
            }
            if performance::enabled() && !overlap {
                let stats = performance::take();
                assert_eq!(
                    stats
                        .counts
                        .get("retained_text_gpu_full_clears")
                        .copied()
                        .unwrap_or(0),
                    0
                );
                assert_eq!(
                    stats
                        .counts
                        .get("retained_text_gpu_copied_bytes")
                        .copied()
                        .unwrap_or(0),
                    if shift.is_some() {
                        first.pixels.len() as u64
                    } else {
                        0
                    }
                );
                eprintln!("local text update zoom={zoom} shift={shift:?} {stats:?}");
            }
            let mut unused_scratch = None;
            update_retained_text_gpu(
                &gpu.device,
                &gpu.queue,
                &composite,
                uploads.iter().map(|(texture, rect)| (texture, *rect)),
                Some(&text_copy_plan::Plan::default()),
                &mut unused_scratch,
            );
            assert!(
                unused_scratch.is_none(),
                "no-op must not allocate a clearing buffer"
            );
            let reference = if shift == Some(0) {
                &reference
            } else {
                // Same full-layer presentation, with expected pixels prepared on the CPU.
                // The unselected frame must remain unchanged throughout the update sequence.
                &vec![image(&expected, [0., 0., 960., 640.], None)]
            };
            let retained_pixels = render(&retained);
            let reference_pixels = render(reference);
            let mismatches: Vec<_> = retained_pixels
                .iter()
                .zip(&reference_pixels)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .collect();
            assert!(
                mismatches.is_empty(),
                "zoom {zoom}, shift {shift:?}: {} unequal channels; first {:?}",
                mismatches.len(),
                mismatches.first()
            );
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn gpu_tiled_text_replacement_clears_old_bounds_without_materialization() {
    let gpu = Gpu::new();
    let (width, height) = (512, 384);
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    for (crop, origin, color) in [
        ((259, 131), [40, 30], [80, 20, 10, 128]),
        ((131, 259), [130, 10], [5, 50, 30, 100]),
        ((1, 1), [511, 383], [0, 0, 0, 0]),
    ] {
        let rgba = color.repeat(crop.0 as usize * crop.1 as usize);
        let image = tiled_rgba::TiledRgba::from_rgba(crop.0, crop.1, &rgba).unwrap();
        assert_eq!(
            replace_tiled_text_gpu(&gpu.device, &gpu.queue, &target, &image, origin).unwrap(),
            rgba.len()
        );
        // Invalid replacement must leave the valid submitted/staged image intact.
        assert!(
            replace_tiled_text_gpu(&gpu.device, &gpu.queue, &target, &image, [u32::MAX, 0])
                .is_err()
        );
        let stride = width * 4;
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(stride * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = readback.slice(..).get_mapped_range().unwrap();
        for y in 0..height {
            for x in 0..width {
                let inside = x >= origin[0]
                    && x < origin[0] + crop.0
                    && y >= origin[1]
                    && y < origin[1] + crop.1;
                let expected = if inside { color } else { [0; 4] };
                let offset = (y * stride + x * 4) as usize;
                assert_eq!(pixels[offset..offset + 4], expected, "pixel {x},{y}");
            }
        }
        drop(pixels);
        readback.unmap();
    }
}
#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_raster_soft_alpha_matches_native_brush() {
    let gpu = Gpu::new();
    let w = 960u32;
    let h = 640u32;
    let mut mask = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            mask[(y * w + x) as usize] = if x < 320 {
                0
            } else if x < 640 {
                128
            } else {
                255
            };
        }
    }
    let selection = Selection::from_raster(
        lumapaint_core::selection_raster::SelectionRaster::from_pixels(
            [w, h],
            [1., 0., 0., 1., 0., 0.],
            &mask,
        )
        .unwrap(),
    )
    .unwrap();
    let stroke = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            size: 512.,
            hardness: 1.,
            color: [0, 0, 0],
            ..Default::default()
        },
        points: vec![Point { x: 100., y: 300. }, Point { x: 880., y: 300. }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: Some(selection),
    };
    let pixels = gpu.render(std::slice::from_ref(&stroke));
    let native = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
    for x in [200u32, 480, 760] {
        let at = (((300 + 64) * W + x + 32) * 4) as usize;
        assert!(
            pixels[at].abs_diff(native[at]) <= 2,
            "soft selection at {x}: {} vs {}",
            pixels[at],
            native[at]
        );
    }
    assert_eq!(pixels[(((300 + 64) * W + 200 + 32) * 4) as usize], 255);
    let middle = pixels[(((300 + 64) * W + 480 + 32) * 4) as usize];
    assert!(
        (180..=195).contains(&middle),
        "soft selection must cap opacity, got {middle}"
    );
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_quick_mask_overlays_protected_area() {
    let gpu = Gpu::new();
    let selection = Selection::new(SelectionShape::Rectangle, [200., 200., 100., 100.]);
    let stroke = Stroke {
        eraser: false,
        clear: false,
        brush: Brush::default(),
        points: vec![Point { x: 10., y: 10. }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    };
    let pixels = gpu.render_with_outline_mode(&[stroke], Some(&selection), true);
    let at = |x: u32, y: u32| (((y + 64) * W + x + 32) * 4) as usize;
    assert_eq!(
        &pixels[at(250, 250)..at(250, 250) + 4],
        &[255, 255, 255, 255]
    );
    let masked = &pixels[at(400, 250)..at(400, 250) + 4];
    assert_eq!(masked[0], 255);
    assert!(masked[1].abs_diff(188) <= 2 && masked[2].abs_diff(188) <= 2);
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_gray_brush_matches_cpu() {
    let gpu = Gpu::new();
    let mut doc = lumapaint_core::document::Document::default();
    doc.pixel_selection_action(lumapaint_core::document::PixelSelectionRequest {
        action: "quickMask".into(),
        ..Default::default()
    })
    .unwrap();
    doc.quick_mask_pointer(Point { x: 480., y: 300. }, 0, 100., 0.25, 0.3)
        .unwrap();
    doc.quick_mask_pointer(Point { x: 480., y: 300. }, 2, 100., 0.25, 0.3)
        .unwrap();
    let stroke = Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            size: 512.,
            hardness: 1.,
            color: [0, 0, 0],
            ..Default::default()
        },
        points: vec![Point { x: 100., y: 300. }, Point { x: 880., y: 300. }],
        pressures: vec![],
        tilts: Vec::new(),
        selection: doc.selection().cloned(),
    };
    let pixels = gpu.render(std::slice::from_ref(&stroke));
    let native = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
    for x in [440u32, 480, 520] {
        let at = (((300 + 64) * W + x + 32) * 4) as usize;
        assert!(
            pixels[at].abs_diff(native[at]) <= 2,
            "gray mask at {x}: {} vs {}",
            pixels[at],
            native[at]
        );
    }
    let center = pixels[(((300 + 64) * W + 480 + 32) * 4) as usize];
    assert!(center.abs_diff(225) <= 4, "gray stroke alpha cap: {center}");
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on desktop"]
fn gpu_grain_rotation_preserves_pixels() {
    use lumapaint_core::document::BrushSimulation;
    use lumapaint_core::natural_media::{MaterialSettings, Medium, PaperKind, PaperSettings};
    let gpu = Gpu::new();
    for (simulation, material_enabled) in [
        (BrushSimulation::Pencil, false),
        (BrushSimulation::DryBrush, false),
        (BrushSimulation::Round, true),
    ] {
        let brush = Brush {
            simulation,
            size: 60.,
            hardness: 0.6,
            material: MaterialSettings {
                enabled: material_enabled,
                medium: Medium::Oil,
                paper: PaperSettings {
                    enabled: true,
                    kind: PaperKind::Washi,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let original = Stroke {
            eraser: false,
            clear: false,
            brush,
            points: vec![Point { x: 100., y: 250. }, Point { x: 850., y: 250. }],
            pressures: vec![],
            tilts: Vec::new(),
            selection: None,
        };
        let mut rotated = original.clone();
        for p in &mut rotated.points {
            p.x = 960. - p.x;
            p.y = 640. - p.y;
        }
        rotated
            .brush
            .material
            .transform_grain([-1., 0., 0., -1., 960., 640.])
            .unwrap();
        rotated
            .brush
            .material
            .paper
            .transform_texture([-1., 0., 0., -1., 960., 640.])
            .unwrap();
        let before = gpu.render(&[original]);
        let after = gpu.render(&[rotated]);
        for y in 235..266 {
            for x in (130..820).step_by(7) {
                let a = (((y + 64) * W + x + 32) * 4) as usize;
                let b = ((((639 - y) + 64) * W + (959 - x) + 32) * 4) as usize;
                for c in 0..3 {
                    assert!(
                        before[a + c].abs_diff(after[b + c]) <= 5,
                        "{simulation:?} material={material_enabled} at {x},{y}: {} vs {}",
                        before[a + c],
                        after[b + c]
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on desktop"]
fn gpu_transformed_grain_matches_tiled_cpu() {
    use lumapaint_core::document::BrushSimulation;
    let gpu = Gpu::new();
    for simulation in [BrushSimulation::Pencil, BrushSimulation::DryBrush] {
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: Brush {
                simulation,
                size: 60.,
                hardness: 0.6,
                material: lumapaint_core::natural_media::MaterialSettings {
                    grain_transform: [0., -64., 64., 0., 0., 61440.],
                    ..Default::default()
                },
                ..Default::default()
            },
            points: vec![Point { x: 100., y: 250. }, Point { x: 220., y: 250. }],
            pressures: vec![],
            tilts: Vec::new(),
            selection: None,
        };
        let pixels = gpu.render(std::slice::from_ref(&stroke));
        let cpu = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
        let mut max_diff = 0u8;
        let mut total_diff = 0u32;
        let mut count = 0u32;
        for y in [240, 250, 260] {
            for x in (120..205).step_by(9) {
                let at = (((y + 64) * W + x + 32) * 4) as usize;
                for c in 0..3 {
                    let diff = pixels[at + c].abs_diff(cpu[at + c]);
                    max_diff = max_diff.max(diff);
                    total_diff += u32::from(diff);
                    count += 1;
                }
            }
        }
        let mean = total_diff as f32 / count as f32;
        eprintln!("{simulation:?} max {max_diff} mean {mean}");
        assert!(
            max_diff <= 8 && mean <= 5.,
            "{simulation:?}: max {max_diff}, mean {mean}"
        );
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on desktop"]
fn gpu_extreme_grain_with_varying_pressure_matches_cpu() {
    use lumapaint_core::document::BrushSimulation;
    let gpu = Gpu::new();
    let fallback = Gpu::new_with_precision(1.0, 960.0 / 976.0, false);
    for simulation in [BrushSimulation::Pencil, BrushSimulation::DryBrush] {
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: Brush {
                simulation,
                size: 30.,
                hardness: 0.6,
                material: lumapaint_core::natural_media::MaterialSettings {
                    grain_transform: [0., -64., 64., 0., 0., 61440.],
                    ..Default::default()
                },
                ..Default::default()
            },
            points: vec![
                Point { x: 100., y: 250. },
                Point { x: 140., y: 250. },
                Point { x: 180., y: 250. },
                Point { x: 220., y: 250. },
            ],
            pressures: vec![0.05, 0.3, 1., 0.15],
            tilts: Vec::new(),
            selection: None,
        };
        let actual = gpu.render(std::slice::from_ref(&stroke));
        let previous = fallback.render(std::slice::from_ref(&stroke));
        let expected = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut previous_sum = 0u64;
        let mut count = 0u64;
        for y in 236..265 {
            for x in 100..220 {
                let at = (((y + 64) * W + x + 32) * 4) as usize;
                for c in 0..3 {
                    let d = actual[at + c].abs_diff(expected[at + c]);
                    previous_sum += u64::from(previous[at + c].abs_diff(expected[at + c]));
                    max = max.max(d);
                    sum += u64::from(d);
                    count += 1;
                }
            }
        }
        let mean = sum as f64 / count as f64;
        eprintln!(
            "{simulation:?} varying pressure: max {max}, mean {mean:.3}; 16-bit mean {:.3}",
            previous_sum as f64 / count as f64
        );
        assert!(
            max <= 8 && mean <= 2.,
            "{simulation:?}: max {max}, mean {mean}"
        );
        if gpu.brush_format == wgpu::TextureFormat::Rgba32Float {
            assert!(
                sum <= previous_sum,
                "{simulation:?}: 32-bit {sum}, 16-bit {previous_sum}"
            );
        }
    }
}

#[test]
#[ignore = "Performance and reference comparison; run explicitly"]
fn extreme_reduction_dab_spacing_quality_and_time() {
    use lumapaint_core::document::BrushSimulation;
    use std::time::Instant;
    for simulation in [BrushSimulation::Pencil, BrushSimulation::DryBrush] {
        for size in [1.5, 12.] {
            let brush = Brush {
                simulation,
                size,
                hardness: 0.6,
                material: lumapaint_core::natural_media::MaterialSettings {
                    grain_transform: [64., 0., 0., 64., 0., 0.],
                    ..Default::default()
                },
                ..Default::default()
            };
            let points = [
                (Point { x: 10., y: 32. }, 1., [0.; 2]),
                (Point { x: 45., y: 32. }, 1., [0.; 2]),
            ];
            let render = |spacing: f32| {
                let start = Instant::now();
                let segments = dabs_along_path_at_spacing(&points, brush, 1., spacing);
                let count = segments.len();
                let dabs = segments
                    .into_iter()
                    .map(|segment| RasterDab {
                        material: brush.material,
                        texture: segment.texture,
                        texture_scale: 1.,
                        tilt: [0.; 2],
                        x: segment.center_tilt[0],
                        y: segment.center_tilt[1],
                        radius: segment.radius,
                        hardness: segment.hardness,
                        weight: segment.weight,
                    })
                    .collect::<Vec<_>>();
                let mut doc = TiledRasterDocument::new(64, 64).unwrap();
                doc.add_layer("paint".into(), "Paint".into()).unwrap();
                doc.paint_brush_dabs_clipped_in_tiles("paint", &dabs, brush, None, None)
                    .unwrap();
                (
                    doc.prepare_full_uploads()[0].pixels.clone(),
                    start.elapsed(),
                    count,
                )
            };
            let (reference, reference_time, reference_count) = render(1.6 / 64.);
            let (actual, actual_time, actual_count) = render(stroke_dab_spacing(brush, &points));
            let mut max = 0u8;
            let mut sum = 0u64;
            let mut count = 0u64;
            for (a, b) in reference
                .as_chunks::<4>()
                .0
                .iter()
                .zip(actual.as_chunks::<4>().0.iter())
            {
                if a[3] == 0 && b[3] == 0 {
                    continue;
                }
                let diff = a[3].abs_diff(b[3]);
                max = max.max(diff);
                sum += u64::from(diff);
                count += 1;
            }
            let mean = sum as f64 / count as f64;
            eprintln!("{simulation:?} size {size}: reference {reference_count} dabs {reference_time:?}; optimized {actual_count} dabs {actual_time:?}; max {max}, mean {mean:.4}");
            assert!(
                max <= 5 && mean < 1.,
                "{simulation:?}: max {max}, mean {mean}"
            );
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on desktop"]
fn gpu_natural_media_deposition_matches_cpu_for_all_six_materials() {
    use lumapaint_core::natural_media::{MaterialSettings, Medium, PaperKind, PaperSettings};
    let gpu = Gpu::new();
    let strokes: Vec<_> = [
        Medium::Graphite,
        Medium::Charcoal,
        Medium::Pastel,
        Medium::Watercolor,
        Medium::Gouache,
        Medium::Oil,
    ]
    .iter()
    .enumerate()
    .map(|(i, medium)| Stroke {
        eraser: false,
        clear: false,
        brush: Brush {
            size: 60.,
            hardness: 0.6,
            color: [42, 95, 150],
            material: MaterialSettings {
                enabled: true,
                medium: *medium,
                grain_transform: [0., -16., 16., 0., 0., 15360.],
                loading: 0.35,
                paper: PaperSettings {
                    enabled: true,
                    kind: PaperKind::ColdPress,
                    texture_transform: [0., -16., 16., 0., 0., 15360.],
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        },
        points: vec![
            Point {
                x: 100.,
                y: 60. + i as f32 * 100.,
            },
            Point {
                x: 220.,
                y: 60. + i as f32 * 100.,
            },
        ],
        pressures: vec![],
        tilts: Vec::new(),
        selection: None,
    })
    .collect();
    let pixels = gpu.render(&strokes);
    let cpu = gpu.render_tiled_strokes(&strokes);
    let mut sums = Vec::new();
    for i in 0..6 {
        let mut sum = 0u32;
        let mut max_diff = 0u8;
        let mut total_diff = 0u32;
        let mut count = 0u32;
        for y in [50, 60, 70] {
            for x in (120..205).step_by(9) {
                let at = (((y + i * 100 + 64) * W + x + 32) * 4) as usize;
                for c in 0..3 {
                    let diff = pixels[at + c].abs_diff(cpu[at + c]);
                    max_diff = max_diff.max(diff);
                    total_diff += u32::from(diff);
                    count += 1;
                }
                sum += pixels[at] as u32;
            }
        }
        let mean = total_diff as f32 / count as f32;
        assert!(
            max_diff <= 12 && mean <= 7.,
            "medium {i}: max {max_diff}, mean {mean}"
        );
        sums.push(sum);
    }
    sums.sort();
    sums.dedup();
    assert!(sums.len() >= 5, "materials should have distinct deposition");
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, W, H);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    std::fs::write("/tmp/lumapaint-natural-media-gpu.png", output).unwrap();
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on desktop"]
fn gpu_extreme_materials_and_papers_match_cpu() {
    use lumapaint_core::natural_media::{MaterialSettings, Medium, PaperKind, PaperSettings};
    use std::time::Instant;
    let gpu = Gpu::new();
    let kinds = [
        PaperKind::ColdPress,
        PaperKind::Rough,
        PaperKind::Canvas,
        PaperKind::Washi,
    ];
    let media = [
        Medium::Graphite,
        Medium::Charcoal,
        Medium::Pastel,
        Medium::Watercolor,
        Medium::Gouache,
        Medium::Oil,
    ];
    let mut strokes = Vec::new();
    for (x, kind) in kinds.iter().enumerate() {
        for (y, medium) in media.iter().enumerate() {
            let left = 100. + x as f32 * 180.;
            let top = 60. + y as f32 * 100.;
            strokes.push(Stroke {
                eraser: false,
                clear: false,
                brush: Brush {
                    size: 12.,
                    hardness: 0.6,
                    color: [42, 95, 150],
                    material: MaterialSettings {
                        enabled: true,
                        medium: *medium,
                        loading: 0.35,
                        grain_transform: [0., -64., 64., 0., 0., 61440.],
                        paper: PaperSettings {
                            enabled: true,
                            kind: *kind,
                            texture_transform: [0., -64., 64., 0., 0., 61440.],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    ..Default::default()
                },
                points: vec![
                    Point { x: left, y: top },
                    Point {
                        x: left + 40.,
                        y: top,
                    },
                ],
                pressures: vec![],
                tilts: Vec::new(),
                selection: None,
            });
        }
    }
    let start = Instant::now();
    let actual = gpu.render(&strokes);
    let gpu_time = start.elapsed();
    let start = Instant::now();
    let expected = gpu.render_tiled_strokes(&strokes);
    let cpu_time = start.elapsed();
    let mut max = 0u8;
    let mut total = 0u64;
    let mut count = 0u64;
    for x in 0..4 {
        for y in 0..6 {
            for dy in [-3i32, 0, 3] {
                for dx in [5, 15, 25, 35] {
                    let px = 100 + x * 180 + dx + 32;
                    let py = (60 + y * 100 + 64) + dy;
                    let at = (py as usize * W as usize + px as usize) * 4;
                    for c in 0..3 {
                        let d = actual[at + c].abs_diff(expected[at + c]);
                        max = max.max(d);
                        total += u64::from(d);
                        count += 1;
                    }
                }
            }
        }
    }
    let mean = total as f64 / count as f64;
    eprintln!("64x 6 materials × 4 papers: max {max}, mean {mean:.3}, GPU {gpu_time:?}, CPU {cpu_time:?} (including setup/readback)");
    assert!(max <= 8 && mean <= 3., "max {max}, mean {mean}");
}

#[test]
#[ignore = "Performance and reference comparison; run explicitly"]
fn extreme_media_and_paper_spacing_quality_and_time() {
    use lumapaint_core::natural_media::{MaterialSettings, Medium, PaperKind, PaperSettings};
    use std::time::{Duration, Instant};
    let papers = [
        PaperKind::ColdPress,
        PaperKind::Rough,
        PaperKind::Canvas,
        PaperKind::Washi,
    ];
    let media = [
        Medium::Graphite,
        Medium::Charcoal,
        Medium::Pastel,
        Medium::Watercolor,
        Medium::Gouache,
        Medium::Oil,
    ];
    let points = [
        (Point { x: 10., y: 32. }, 1., [0.; 2]),
        (Point { x: 45., y: 32. }, 1., [0.; 2]),
    ];
    let mut old_total = Duration::ZERO;
    let mut new_total = Duration::ZERO;
    let mut all_max = 0u8;
    for paper in papers {
        for medium in media {
            let brush = Brush {
                size: 1.5,
                hardness: 0.6,
                material: MaterialSettings {
                    enabled: true,
                    medium,
                    grain_transform: [64., 0., 0., 64., 0., 0.],
                    paper: PaperSettings {
                        enabled: true,
                        kind: paper,
                        texture_transform: [64., 0., 0., 64., 0., 0.],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            };
            let render = |spacing| {
                let start = Instant::now();
                let dabs = dabs_along_path_at_spacing(&points, brush, 1., spacing)
                    .into_iter()
                    .map(|s| RasterDab {
                        material: brush.material,
                        texture: s.texture,
                        texture_scale: 1.,
                        tilt: [0.; 2],
                        x: s.center_tilt[0],
                        y: s.center_tilt[1],
                        radius: s.radius,
                        hardness: s.hardness,
                        weight: s.weight,
                    })
                    .collect::<Vec<_>>();
                let mut doc = TiledRasterDocument::new(64, 64).unwrap();
                doc.add_layer("paint".into(), "Paint".into()).unwrap();
                doc.paint_brush_dabs_clipped_in_tiles("paint", &dabs, brush, None, None)
                    .unwrap();
                (
                    doc.prepare_full_uploads()[0].pixels.clone(),
                    start.elapsed(),
                )
            };
            let (before, t0) = render(1.6 / 64.);
            let (after, t1) = render(stroke_dab_spacing(brush, &points));
            old_total += t0;
            new_total += t1;
            let mut max = 0;
            let mut sum = 0u64;
            let mut count = 0u64;
            for (a, b) in before
                .as_chunks::<4>()
                .0
                .iter()
                .zip(after.as_chunks::<4>().0.iter())
            {
                if a[3] == 0 && b[3] == 0 {
                    continue;
                }
                let diff = a[3].abs_diff(b[3]);
                max = max.max(diff);
                sum += u64::from(diff);
                count += 1;
            }
            let mean = sum as f64 / count.max(1) as f64;
            all_max = all_max.max(max);
            assert!(
                max <= 5 && mean <= 1.,
                "{medium:?}/{paper:?}: max {max}, mean {mean}"
            );
        }
    }
    eprintln!("64x 6 materials × 4 papers: reference {old_total:?}, optimized {new_total:?}, maximum alpha difference {all_max}");
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_transformed_mask_matches_cpu_at_fractional_edges() {
    let gpu = Gpu::new();
    let pixels = (0..64)
        .map(|i| match (i % 8 + i / 8) % 4 {
            0 => 0,
            1 => 64,
            2 => 128,
            _ => 255,
        })
        .collect::<Vec<_>>();
    let base = lumapaint_core::selection_raster::SelectionRaster::from_pixels(
        [8, 8],
        [1., 0., 0., 1., 0., 0.],
        &pixels,
    )
    .unwrap();
    for matrix in [
        [6., 0., 0., 5., 400.25, 260.5],
        [4.8, 3.6, -3., 4., 400.5, 260.25],
        [-6., 0., 1.5, 5., 440.25, 260.5],
    ] {
        let selection = Selection::from_raster(base.clone())
            .unwrap()
            .transformed(matrix)
            .unwrap();
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: Brush {
                size: 512.,
                hardness: 1.,
                color: [0, 0, 0],
                ..Default::default()
            },
            points: vec![Point { x: 100., y: 300. }, Point { x: 880., y: 300. }],
            pressures: vec![],
            tilts: Vec::new(),
            selection: Some(selection),
        };
        let gpu_pixels = gpu.render(std::slice::from_ref(&stroke));
        let cpu_pixels = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
        let mut fractional = 0;
        for y in 245..330 {
            for x in 365..475 {
                let at = (((y + 64) * W + x + 32) * 4) as usize;
                if cpu_pixels[at] > 0 && cpu_pixels[at] < 255 {
                    fractional += 1;
                }
                assert!(
                    gpu_pixels[at].abs_diff(cpu_pixels[at]) <= 2,
                    "mask {matrix:?} at {x},{y}: GPU {} CPU {}",
                    gpu_pixels[at],
                    cpu_pixels[at]
                );
            }
        }
        assert!(
            fractional > 100,
            "fixture must exercise soft interpolated edges"
        );
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_cropped_refinement_and_inverse_match_cpu() {
    let gpu = Gpu::new();
    let mut state = Document::default().document_state();
    state.width = 8192;
    state.height = 8192;
    let mut document = Document::from_document_state(state).unwrap();
    document
        .set_tool_pixel_selection(Some(Selection::new(
            SelectionShape::Rectangle,
            [3000., 2000., 10., 10.],
        )))
        .unwrap();
    for inverse in [false, true] {
        let result = crate::selection_menu::evaluate(
            &document,
            &lumapaint_core::document::PixelSelectionRequest {
                action: "refine".into(),
                feather: Some(2.),
                shift: Some(1.),
                inverse: Some(inverse),
                ..Default::default()
            },
        )
        .unwrap()
        .translated(-2600., -1740.);
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: Brush {
                size: 512.,
                hardness: 1.,
                color: [0, 0, 0],
                ..Default::default()
            },
            points: vec![Point { x: 100., y: 300. }, Point { x: 880., y: 300. }],
            pressures: vec![],
            tilts: Vec::new(),
            selection: Some(result),
        };
        let gpu_pixels = gpu.render(std::slice::from_ref(&stroke));
        let cpu_pixels = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
        let mut fractional = 0;
        for y in 245..285 {
            for x in 385..425 {
                let at = (((y + 64) * W + x + 32) * 4) as usize;
                if cpu_pixels[at] > 0 && cpu_pixels[at] < 255 {
                    fractional += 1;
                }
                assert!(
                    gpu_pixels[at].abs_diff(cpu_pixels[at]) <= 2,
                    "inverse={inverse} at {x},{y}: GPU {} CPU {}",
                    gpu_pixels[at],
                    cpu_pixels[at]
                );
            }
        }
        assert!(fractional > 20);
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_saved_combination_matches_cpu_for_gray_and_geometry() {
    use lumapaint_core::{selection::SelectionMode, selection_raster::SelectionRaster};
    let gpu = Gpu::new();
    let base = Selection::from_raster(
        SelectionRaster::from_pixels(
            [3, 2],
            [1., 0., 0., 1., 400., 260.],
            &[1, 127, 254, 255, 80, 0],
        )
        .unwrap(),
    )
    .unwrap();
    let gray = Selection::from_raster(
        SelectionRaster::from_pixels(
            [3, 2],
            [1., 0., 0., 1., 400., 260.],
            &[128, 64, 200, 100, 230, 255],
        )
        .unwrap(),
    )
    .unwrap();
    let shape = Selection::new(SelectionShape::Rectangle, [401., 260., 1., 2.]);
    for other in [&gray, &shape] {
        for mode in [
            SelectionMode::Add,
            SelectionMode::Subtract,
            SelectionMode::Intersect,
        ] {
            let selection = base.combined(other, mode, (8192, 8192)).unwrap();
            let stroke = Stroke {
                eraser: false,
                clear: false,
                brush: Brush {
                    size: 512.,
                    hardness: 1.,
                    color: [0, 0, 0],
                    ..Default::default()
                },
                points: vec![Point { x: 100., y: 300. }, Point { x: 880., y: 300. }],
                pressures: vec![],
                tilts: Vec::new(),
                selection: Some(selection),
            };
            let actual = gpu.render(std::slice::from_ref(&stroke));
            let expected = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
            let mut fractional = 0;
            for y in 257..265 {
                for x in 397..406 {
                    let at = (((y + 64) * W + x + 32) * 4) as usize;
                    if expected[at] > 0 && expected[at] < 255 {
                        fractional += 1;
                    }
                    assert!(
                        actual[at].abs_diff(expected[at]) <= 2,
                        "mode={mode:?} at {x},{y}: GPU {} CPU {}",
                        actual[at],
                        expected[at]
                    );
                }
            }
            assert!(fractional > 0);
        }
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on the desktop host"]
fn gpu_selection_large_compressed_mask_keeps_exact_indices_and_interpolation() {
    use lumapaint_core::selection_raster::SelectionRaster;
    let gpu = Gpu::new();
    let mask =
        SelectionRaster::from_coverage([8192, 4096], [1., 0., 0., 1., 0., 0.], |x, y| {
            match (x, y) {
                (400, 260) => 64,
                (7000, 3000) => 127,
                (7001, 3000) => 254,
                _ => 0,
            }
        })
        .unwrap();
    assert!(mask.runs.iter().any(|r| r[0] > 16_777_216));
    for (dx, dy) in [(0., 0.), (-6600., -2740.)] {
        let selection = Selection::from_raster(mask.clone())
            .unwrap()
            .transformed([1., 0., 0., 1., dx + 0.25, dy + 0.25])
            .unwrap();
        let stroke = Stroke {
            eraser: false,
            clear: false,
            brush: Brush {
                size: 32.,
                hardness: 1.,
                color: [0, 0, 0],
                ..Default::default()
            },
            points: vec![Point { x: 390., y: 261. }, Point { x: 415., y: 261. }],
            pressures: vec![],
            tilts: Vec::new(),
            selection: Some(selection),
        };
        let actual = gpu.render(std::slice::from_ref(&stroke));
        let expected = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
        let mut fractional = 0;
        for y in 257..265 {
            for x in 397..406 {
                let at = (((y + 64) * W + x + 32) * 4) as usize;
                if expected[at] > 0 && expected[at] < 255 {
                    fractional += 1;
                }
                assert!(
                    actual[at].abs_diff(expected[at]) <= 2,
                    "offset {dx},{dy} at {x},{y}: GPU {} CPU {}",
                    actual[at],
                    expected[at]
                );
            }
        }
        assert!(fractional > 0);
    }
}

#[test]
#[ignore = "Requires an available GPU; run explicitly on desktop"]
fn gpu_custom_pressure_response_matches_cpu() {
    use lumapaint_core::pressure::{Response, Settings};
    let gpu = Gpu::new();
    let stroke = Stroke {
        tilts: Vec::new(),
        brush: Brush {
            size: 40.,
            hardness: 0.6,
            pressure: Settings {
                size: Response {
                    minimum: 0.02,
                    points: [0., 0.1, 0.3, 0.6, 1.],
                    ..Response::default()
                },
                opacity: Response {
                    enabled: true,
                    minimum: 0.,
                    points: [0., 0.5, 0.75, 0.9, 1.],
                },
                ..Settings::default()
            },
            ..Brush::default()
        },
        points: vec![
            Point { x: 100., y: 180. },
            Point { x: 140., y: 180. },
            Point { x: 180., y: 180. },
            Point { x: 220., y: 180. },
        ],
        pressures: vec![0., 0.2, 0.65, 1.],
        eraser: false,
        clear: false,
        selection: None,
    };
    let actual = gpu.render(std::slice::from_ref(&stroke));
    let expected = gpu.render_tiled_strokes(std::slice::from_ref(&stroke));
    let mut max = 0u8;
    let mut sum = 0u64;
    let mut count = 0u64;
    let mut painted = 0;
    for y in 158..203 {
        for x in 90..244 {
            let at = (((y + 64) * W + x + 32) * 4) as usize;
            if actual[at] < 245 {
                painted += 1;
            }
            for c in 0..3 {
                let difference = actual[at + c].abs_diff(expected[at + c]);
                max = max.max(difference);
                sum += u64::from(difference);
                count += 1;
            }
        }
    }
    let mean = sum as f64 / count as f64;
    eprintln!("custom pressure GPU/CPU: max {max}, mean {mean:.3}, painted {painted}");
    assert!(painted > 100);
    assert!(max <= 8 && mean <= 2., "max {max}, mean {mean}");
}
