#[cfg(not(target_os = "ios"))]
include!("desktop.rs");

#[cfg(target_os = "ios")]
mod ipad;
#[cfg(target_os = "ios")]
pub mod project_file;

#[cfg(target_os = "ios")]
#[tauri::mobile_entry_point]
pub fn run() {
    ipad::run();
}
