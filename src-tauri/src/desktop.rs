mod cel_previews;
mod diagnostic_jobs;
mod document_previews;
mod edfx_editor;
mod font_viewer;
#[cfg(any(target_os = "macos", test))]
mod idml_links;
mod image_frames;
mod measurement_units;
mod media_browser;
mod pdf_import;
#[cfg(any(target_os = "macos", test))]
mod psd_import;
mod resource_memory;
mod shortcuts;
#[cfg(any(target_os = "macos", test))]
mod surface_retry;
mod timeline;
mod updater;
#[cfg(any(target_os = "macos", test))]
mod workspace_notifications;
mod workspace_session;
#[tauri::command]
fn file_format_capabilities() -> &'static [lumapaint_formats::io::FileFormat] {
    lumapaint_formats::io::FILE_FORMATS
}

use std::sync::atomic::{AtomicU8, Ordering};
use tauri::Manager;

const EXIT_RUNNING: u8 = 0;
const EXIT_APPROVED: u8 = 1;
const EXIT_FINISHED: u8 = 2;

struct ExitCoordinator {
    state: AtomicU8,
}

impl ExitCoordinator {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(EXIT_RUNNING),
        }
    }

    fn request(&self, confirm: impl FnOnce() -> bool) -> bool {
        if self.state.load(Ordering::Acquire) >= EXIT_APPROVED {
            return true;
        }
        if !confirm() {
            return false;
        }
        self.state.store(EXIT_APPROVED, Ordering::Release);
        true
    }

    fn finish(&self, cleanup: impl FnOnce()) {
        if self.state.swap(EXIT_FINISHED, Ordering::AcqRel) != EXIT_FINISHED {
            cleanup();
        }
    }
}

static EXIT: ExitCoordinator = ExitCoordinator::new();
#[tauri::command]
fn runtime_info() -> lumapaint_core::RuntimeInfo {
    lumapaint_core::runtime_info()
}

pub fn run() {
    let exit_code = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::Updates::default())
        .register_asynchronous_uri_scheme_protocol("media", |_context, request, responder| {
            media_browser::serve(request, responder)
        })
        .register_asynchronous_uri_scheme_protocol("cel-preview", |_context, request, responder| {
            cel_previews::serve(request, responder)
        })
        .register_asynchronous_uri_scheme_protocol("lut-preview", |_context, request, responder| {
            lut_editor::serve(request, responder)
        })
        .register_asynchronous_uri_scheme_protocol(
            "document-preview",
            |_context, request, responder| document_previews::serve(request, responder),
        )
        .register_asynchronous_uri_scheme_protocol(
            "pressure-preview",
            |_context, request, responder| brush_pressure::serve(request, responder),
        )
        .setup(|app| {
            if let Err(error) = media_browser::initialize(app.handle()) {
                eprintln!("Media browser: {error}");
            }
            app.manage(resource_memory::Resources::load(app.handle())?);
            app.manage(modal_windows::Modals::default());
            app.manage(edfx_editor::Sessions::default());
            app.manage(pdf_import::Imports::default());
            #[cfg(target_os = "macos")]
            app.manage(psd_import::Gate::default());
            app.manage(measurement_units::MeasurementUnits::load(app.handle()));
            canvas::initialize(app.handle());
            #[cfg(target_os = "macos")]
            {
                use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as Native, Submenu};
                let menu = Menu::default(app.handle())?;
                // The built-in macOS Quit uses NSApplication.terminate: and bypasses ExitRequested.
                // Replace the application submenu with a guarded Quit command.
                if let Some(old) = menu.items()?.first() {
                    menu.remove(old)?;
                }
                let application = Submenu::with_items(
                    app,
                    "LumaPaint",
                    true,
                    &[
                        &Native::about(app, None, None)?,
                        &Native::separator(app)?,
                        &Native::services(app, None)?,
                        &Native::separator(app)?,
                        &Native::hide(app, None)?,
                        &Native::hide_others(app, None)?,
                        &Native::separator(app)?,
                        &MenuItem::with_id(
                            app,
                            "guarded-quit",
                            "Quit LumaPaint",
                            true,
                            Some("CmdOrCtrl+Q"),
                        )?,
                    ],
                )?;
                menu.prepend(&application)?;
                if let Some(item) = menu.get(tauri::menu::WINDOW_SUBMENU_ID) {
                    if let Some(windows) = item.as_submenu() {
                        windows.prepend(&MenuItem::with_id(
                            app,
                            "new-editor-window",
                            "New Window",
                            true,
                            None::<&str>,
                        )?)?;
                    }
                }
                app.set_menu(menu)?;
            }
            Ok(())
        })
        .on_menu_event(|app, event| {
            if event.id().as_ref() == "guarded-quit" {
                app.exit(0);
            } else if event.id().as_ref() == "new-editor-window" {
                if let Err(error) = editor_windows::create(app) {
                    eprintln!("LumaPaint window: {error}");
                }
            }
        })
        .manage(effect_presets::Store::default())
        .manage(text_appearance_presets::Store::default())
        .manage(shortcuts::Store::default())
        .manage(lut_editor::Store::default())
        .invoke_handler(tauri::generate_handler![
            updater::check_for_updates,
            shortcuts::shortcut_catalog,
            shortcuts::save_shortcuts,
            shortcuts::export_shortcuts,
            media_browser::media_scan,
            media_browser::media_interest,
            media_browser::media_cancel_scan,
            media_browser::media_page,
            media_browser::media_pick_folder,
            measurement_units::measurement_unit,
            measurement_units::set_measurement_unit,
            resource_memory::memory_settings,
            resource_memory::save_memory_settings,
            resource_memory::memory_pick_disk,
            runtime_info,
            canvas::edit_pages,
            canvas::edit_guides,
            canvas::edit_layer_groups,
            canvas::ruler_guide,
            canvas::ruler_origin,
            canvas::page_thumbnails,
            pdf_import::pdf_import_context,
            pdf_import::pdf_import_thumbnail,
            pdf_import::pdf_import_apply,
            pdf_import::pdf_import_cancel,
            modal_windows::open_modal_window,
            edfx_editor::edfx_edit,
            edfx_editor::edfx_canvas_apply,
            edfx_editor::edfx_transform_mode,
            modal_windows::modal_context,
            modal_windows::modal_ready,
            modal_windows::modal_busy,
            modal_windows::modal_change,
            modal_windows::close_modal_window,
            editor_windows::new_editor_window,
            editor_windows::editor_window_targets,
            tool_menu::icon_tool_menu,
            canvas::sync_canvas,
            canvas::sync_document_pane_gpu,
            canvas::reset_canvas_pan,
            canvas::crop_action,
            canvas::resize_canvas_menu,
            canvas::set_image_resolution_menu,
            canvas::rotate_image_menu,
            canvas::finish_canvas_path,
            canvas::document_workspace,
            canvas::resync_document_notifications,
            canvas::new_document,
            canvas::switch_document,
            canvas::close_document,
            canvas::edit_document,
            canvas::toggle_layer,
            canvas::set_layer_settings,
            canvas::set_raster_blend_mode,
            canvas::apply_filter,
            canvas::set_layer_effects,
            canvas::set_sparse_mask_linked,
            canvas::create_layer_mask,
            canvas::transform_layer_mask,
            canvas::rasterize_vector_layer,
            canvas::set_paper_simulation,
            canvas::create_screentone_layer,
            canvas::delete_layer,
            canvas::add_paint_layer,
            canvas::add_vector_layer,
            canvas::select_layer,
            canvas::select_layer_target,
            canvas::select_channel,
            canvas::upsert_vector_object,
            canvas::set_text_object,
            canvas::text_fonts,
            font_viewer::font_catalog,
            font_viewer::font_preview,
            canvas::begin_text_edit,
            canvas::update_text_edit,
            canvas::set_text_edit_color,
            canvas::finish_text_edit,
            canvas::select_vector_objects,
            canvas::set_vector_stroke_width,
            canvas::set_vector_stroke_style,
            canvas::stroke_preview,
            canvas::direct_control_info,
            canvas::edit_direct_controls,
            canvas::set_vector_object_visibility,
            canvas::reorder_vector_objects,
            canvas::arrange_selected_vectors,
            canvas::select_arrange_layer,
            canvas::combine_selected_vectors,
            canvas::move_document_to_window,
            canvas::open_document_view,
            canvas::pathfinder_vectors,
            canvas::edit_alignment,
            canvas::make_compound_shape,
            canvas::edit_compound_shape,
            canvas::group_selected_vectors,
            canvas::clipping_path,
            canvas::compound_path,
            canvas::outline_text,
            canvas::convert_objects,
            canvas::saved_path_action,
            canvas::panel_thumbnails,
            canvas::layer_histogram,
            document_previews::document_pane_preview,
            workspace_session::save_document_workspace_view,
            workspace_session::restore_document_workspace,
            canvas::text_writing_mode,
            canvas::outline_view,
            canvas::transform_objects,
            canvas::edit_transform_panel,
            canvas::set_vector_paint,
            canvas::apply_gradient,
            canvas::set_gradient_tool,
            gradient_presets::gradient_library,
            effect_presets::effect_preset_library,
            text_appearance_presets::text_appearance_preset_library,
            text_appearance_presets::transfer_text_appearance_presets,
            swatches::swatch_library,
            color_history::color_history,
            brush_pressure::brush_pressure_preset,
            brush_pressure::brush_pressure_preview,
            lut_editor::lut_editor,
            ai::ai_credentials,
            ai::ai_open_key_page,
            ai::ai_bookmarks,
            ai::ai_generate,
            ai::ai_cancel,
            timeline::timeline,
            timeline::timeline_cel_thumbnails,
            timeline::motion_catalog,
            timeline::motion_fonts,
            canvas::set_vector_appearance,
            canvas::ungroup_selected_vectors,
            canvas::edit_selected_paths,
            canvas::reorder_layers,
            canvas::set_color_mode,
            canvas::set_bit_depth,
            canvas::set_color_profile,
            canvas::set_document_settings,
            canvas::sample_tool_point,
            canvas::tool_preview,
            canvas::tool_options,
            canvas::set_tool_brush,
            canvas::clone_stamp_settings,
            canvas::paint_bucket_settings,
            canvas::selection_tool_settings,
            canvas::set_selection_tool_settings,
            canvas::selection_path_action,
            canvas::vector_selection_action,
            canvas::publication_text_context,
            canvas::publication_text_action,
            canvas::pixel_selection_action,
            canvas::pixel_selection_preview,
            canvas::set_paint_bucket_settings,
            canvas::set_clone_stamp_settings,
            canvas::retouch_settings,
            canvas::set_retouch_settings,
            canvas::set_tool_zoom,
            canvas::numeric_tool,
            canvas::project_action,
            canvas::export_anime_js,
            canvas::drop_files,
            file_format_capabilities,
            canvas::import_svg_layer,
            canvas::import_raster_layer,
            canvas::place_image,
            canvas::image_links,
            canvas::manage_image_links,
            canvas::image_frame_action,
            canvas::finish_raster_import,
            canvas::recovery_info,
            canvas::restore_recovery,
            canvas::delete_recovery,
            canvas::delete_all_recoveries,
            canvas::retry_recovery
        ])
        .on_window_event(|window, event| {
            if window.label().starts_with("modal-") {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if !modal_windows::can_close(window.app_handle(), window.label())
                        || modal_windows::request_edfx_close(window.app_handle(), window.label())
                    {
                        api.prevent_close();
                        return;
                    }
                    modal_windows::detach(window.app_handle(), window.label());
                }
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    modal_windows::detach(window.app_handle(), window.label());
                }
                return;
            }
            if !editor_windows::is_editor(window.label()) {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if modal_windows::focus(window.app_handle(), Some(window.label())) {
                    api.prevent_close();
                    return;
                }
                if !canvas::confirm_window(window.label()) {
                    api.prevent_close();
                    return;
                }
                canvas::close_window(window.label());
            }
            if matches!(event, tauri::WindowEvent::Destroyed) {
                brush_pressure::forget_window(window.label());
                modal_windows::parent_destroyed(window.app_handle(), window.label());
                canvas::close_window(window.label());
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build LumaPaint")
        .run_return(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                EXIT.finish(canvas::shutdown);
            }
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                if modal_windows::focus(app, None) {
                    api.prevent_exit();
                    return;
                }
                if !EXIT.request(canvas::confirm_discard) {
                    api.prevent_exit();
                } else {
                    EXIT.finish(|| {
                        canvas::discard_recoveries();
                        canvas::shutdown();
                    });
                }
            }
        });
    // Also clean up when the native event loop returns without an Exit event.
    // GPU resources must be dropped before the main thread's TLS destructors.
    EXIT.finish(canvas::shutdown);
    std::process::exit(exit_code);
}
mod ai;
#[cfg(any(target_os = "macos", test))]
mod ai_raster;
mod brush_pressure;
mod canvas;
mod color_history;
mod editor_windows;
mod effect_presets;
mod gradient_presets;
mod lut_editor;
mod modal_windows;
#[cfg(any(target_os = "macos", test))]
mod render_queue;
mod swatches;
mod text_appearance_presets;
mod tool_menu;

#[cfg(any(target_os = "macos", test))]
pub mod project_file;
#[cfg(target_os = "macos")]
mod vector_export;

#[cfg(any(target_os = "macos", test))]
mod recovery;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn cancelled_exit_can_be_requested_again() {
        let coordinator = ExitCoordinator::new();
        assert!(!coordinator.request(|| false));
        assert!(coordinator.request(|| true));
        assert!(coordinator.request(|| panic!("approved exits do not prompt twice")));
    }

    #[test]
    fn cleanup_runs_once_across_overlapping_exit_paths() {
        let coordinator = ExitCoordinator::new();
        let cleanups = AtomicUsize::new(0);
        assert!(coordinator.request(|| true));
        coordinator.finish(|| {
            cleanups.fetch_add(1, Ordering::Relaxed);
        });
        coordinator.finish(|| {
            cleanups.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(cleanups.load(Ordering::Relaxed), 1);
    }
}
