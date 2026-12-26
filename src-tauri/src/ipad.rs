//! A single iPad artwork. UIKit hosts the Metal surface, while WebView commands
//! carry only viewport geometry, brush settings and pointer samples.
use lumapaint_core::document::{Brush, Document};
use lumapaint_formats::native::NativeDocumentCodec;
use lumapaint_renderer::{wgpu, Renderer, Viewport};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject, MainThreadMarker};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, path::PathBuf};
use tauri::{async_runtime, Manager, State, WebviewWindow};

thread_local! {
    static CANVAS: RefCell<Option<Canvas>> = const { RefCell::new(None) };
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    dark: bool,
}

impl Area {
    fn viewport(&self, document: &Document) -> Result<Viewport, String> {
        if ![self.x, self.y]
            .into_iter()
            .all(|value| (0.0..=8192.0).contains(&value))
        {
            return Err("Invalid canvas origin".into());
        }
        let (width, height) = document.dimensions();
        Viewport::new(self.width, self.height, self.scale, 1.0, self.dark)?.with_document(
            width,
            height,
            document.canvas_color(),
        )
    }

    fn rect(&self) -> NSRect {
        NSRect::new(
            NSPoint::new(self.x, self.y),
            NSSize::new(self.width, self.height),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    x: f32,
    y: f32,
    pressure: f32,
    tilt: Option<[f32; 2]>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Edit {
    Layout {
        area: Area,
    },
    Begin {
        sample: Sample,
        size: f32,
        color: [u8; 3],
        eraser: bool,
        #[serde(rename = "pressureOpacity")]
        pressure_opacity: bool,
    },
    Extend {
        samples: Vec<Sample>,
    },
    Finish,
    Cancel,
    Undo,
    Redo,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct History {
    can_undo: bool,
    can_redo: bool,
}

#[derive(Default)]
struct Edits(async_runtime::Mutex<()>);

struct Canvas {
    document: Document,
    renderer: Renderer,
    layer: Retained<AnyObject>,
    viewport: Viewport,
    saved_revision: u64,
}

impl Canvas {
    fn new(
        webview: tauri::webview::PlatformWebview,
        document: Document,
        area: &Area,
    ) -> Result<Self, String> {
        let _main = MainThreadMarker::new().ok_or("Canvas requires the main thread")?;
        let viewport = area.viewport(&document)?;
        // SAFETY: Tauri supplies a live WKWebView in a main-thread callback.
        // The layer is retained by both this canvas and its parent.
        let view = unsafe { webview.inner().cast::<AnyObject>().as_ref() }
            .ok_or("WebView is unavailable")?;
        let layer: Retained<AnyObject> = unsafe { msg_send![class!(CAMetalLayer), new] };
        let parent: Retained<AnyObject> = unsafe { msg_send![view, layer] };
        unsafe {
            let _: () = msg_send![&*layer, setFrame: area.rect()];
            let _: () = msg_send![&*layer, setContentsScale: area.scale];
            let _: () = msg_send![&*parent, addSublayer: &*layer];
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        // SAFETY: `layer` is a retained CAMetalLayer. Renderer is dropped before it.
        let renderer = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
                Retained::as_ptr(&layer).cast_mut().cast(),
            ))
        }
        .map_err(|error| error.to_string())
        .and_then(|surface| pollster::block_on(Renderer::new(&instance, surface, viewport)));
        if renderer.is_err() {
            unsafe {
                let _: () = msg_send![&*layer, removeFromSuperlayer];
            }
        }
        Ok(Self {
            saved_revision: document.revision(),
            document,
            layer,
            renderer: renderer?,
            viewport,
        })
    }

    fn apply(&mut self, edit: Edit) -> Result<(), String> {
        match edit {
            Edit::Layout { area } => {
                self.viewport = area.viewport(&self.document)?;
                // Avoid implicit Core Animation while resizing in Split View.
                unsafe {
                    let _: () = msg_send![class!(CATransaction), begin];
                    let _: () = msg_send![class!(CATransaction), setDisableActions: true];
                    let _: () = msg_send![&*self.layer, setFrame: area.rect()];
                    let _: () = msg_send![&*self.layer, setContentsScale: area.scale];
                    let _: () = msg_send![class!(CATransaction), commit];
                }
            }
            Edit::Begin {
                sample,
                size,
                color,
                eraser,
                pressure_opacity,
            } => {
                if !sample.valid() {
                    return Err("Invalid stroke sample".into());
                }
                let point = self.viewport.document_point(sample.x, sample.y);
                let mut brush = Brush {
                    size,
                    color,
                    ..Brush::default()
                };
                brush.pressure.opacity.enabled = pressure_opacity;
                self.document
                    .begin_with_tip(point, brush, sample.pressure, sample.tilt, eraser)?;
            }
            Edit::Extend { samples } => {
                if samples.len() > 64 || samples.iter().any(|sample| !sample.valid()) {
                    return Err("Invalid stroke samples".into());
                }
                for sample in samples {
                    let point = self.viewport.document_point(sample.x, sample.y);
                    self.document
                        .extend_with_tip(point, sample.pressure, sample.tilt)?;
                }
            }
            Edit::Finish => self.document.finish(),
            Edit::Cancel => self.document.cancel_stroke(),
            Edit::Undo => self.document.undo(),
            Edit::Redo => self.document.redo(),
        }
        Ok(())
    }
}

impl Sample {
    fn valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && (0.0..=1.0).contains(&self.pressure)
            && self.tilt.is_none_or(lumapaint_core::pressure::valid_tilt)
    }
}

fn load(path: &std::path::Path) -> Result<Document, String> {
    let mut document = if path.try_exists().map_err(|error| error.to_string())? {
        crate::project_file::read(path)?
    } else {
        Document::default()
    };
    lumapaint_svg::attach(&mut document);
    Ok(document)
}

#[tauri::command]
async fn ipad_edit(
    window: WebviewWindow,
    edits: State<'_, Edits>,
    edit: Edit,
) -> Result<History, String> {
    let _serialization = edits.0.lock().await;
    let directory = window
        .app_handle()
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let path = directory.join("Artwork.lumapaint");
    let (send, mut receive) = async_runtime::channel(1);
    let load_path = path.clone();
    window
        .with_webview(move |webview| {
            let result = CANVAS.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.is_none() {
                    let Edit::Layout { area } = &edit else {
                        return Err("Canvas is not ready".to_string());
                    };
                    *slot = Some(Canvas::new(webview, load(&load_path)?, area)?);
                }
                let canvas = slot.as_mut().unwrap();
                canvas.apply(edit)?;
                let save = (canvas.document.revision() != canvas.saved_revision)
                    .then(|| canvas.document.clone_for_recovery());
                let render = canvas.renderer.render(canvas.viewport, &canvas.document);
                let (can_undo, can_redo) = canvas.document.history_availability();
                Ok((History { can_undo, can_redo }, save, render))
            });
            let _ = send.try_send(result);
        })
        .map_err(|error| error.to_string())?;
    let (history, save, render) = receive.recv().await.ok_or("Canvas is unavailable")??;
    if let Some(mut document) = save {
        let revision = document.revision();
        async_runtime::spawn_blocking(move || save_artwork(directory, path, &mut document))
            .await
            .map_err(|error| error.to_string())??;
        window
            .run_on_main_thread(move || {
                CANVAS.with(|slot| {
                    if let Some(canvas) = slot.borrow_mut().as_mut() {
                        canvas.saved_revision = revision;
                    }
                })
            })
            .map_err(|error| error.to_string())?;
    }
    render?;
    Ok(history)
}

fn save_artwork(directory: PathBuf, path: PathBuf, document: &mut Document) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    crate::project_file::write(&path, &document.encode()?)
}

pub fn run() {
    tauri::Builder::default()
        .manage(Edits::default())
        .invoke_handler(tauri::generate_handler![ipad_edit])
        .run(tauri::generate_context!())
        .expect("failed to run LumaPaint");
}
