//! Which driver draws the window on Linux, and what to say when none can.
//!
//! GPUI takes Vulkan over OpenGL whenever both are there. On a machine with no GPU,
//! which is most virtual ones, both are Mesa's and run on the processor, and the
//! Vulkan of Mesa 22 and 23 leaves an X11 window black where OpenGL draws it. It is
//! the last step that fails: the same driver draws the same window into a picture
//! without a fault. GPUI has no setting for this, so the choice goes to the loader,
//! through the environment it reads: hideGit starts itself again with no Vulkan
//! driver to find.
//!
//! Only once GPUI says that it took a software one, so a real GPU costs nothing.

use std::env;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use gpui::{GpuSpecs, Window};

/// `vulkan` keeps the software driver that GPUI picked. hideGit sets it to `opengl`
/// for the process that takes its place, and to `vulkan` when that had no OpenGL.
pub const DRIVER: &str = "HIDEGIT_SOFTWARE_DRIVER";

/// Where the Vulkan loader is told what to load, by its name since 1.3.207 and the
/// one before. A file with nothing in it leaves no driver.
const LOADER: [&str; 2] = ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"];

/// Any of these is somebody's own choice, and it stands.
const CHOSEN: [&str; 6] = [
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "VK_ADD_DRIVER_FILES",
    "VK_LOADER_DRIVERS_SELECT",
    "VK_LOADER_DRIVERS_DISABLE",
    "GPUI_DEVICE_ID",
];

/// Starts again with OpenGL when the window got Vulkan without a GPU. Called before
/// the window has anything in it, so there is nothing to lose. Comes back when all
/// is well, or when it could not be done.
pub fn prefer_opengl(window: &Window) {
    let chosen = CHOSEN.iter().any(|name| env::var_os(name).is_some())
        || env::var_os(DRIVER).is_some_and(|driver| driver == "vulkan");
    if chosen
        || !window
            .gpu_specs()
            .is_some_and(|gpu| is_software_vulkan(&gpu))
    {
        return;
    }
    tracing::info!("there is no GPU: starting again with OpenGL rather than Vulkan");
    let mut command = again("opengl");
    command.envs(LOADER.map(|name| (name, "/dev/null")));
    replace(command);
}

/// Goes back to Vulkan if OpenGL was hideGit's idea and there is none.
pub fn give_vulkan_back() {
    if env::var_os(DRIVER).is_some_and(|driver| driver == "opengl")
        && LOADER
            .iter()
            .all(|name| env::var_os(name).is_some_and(|value| value == "/dev/null"))
    {
        tracing::info!("there is no OpenGL either: starting again with Vulkan");
        let mut command = again("vulkan");
        for name in LOADER {
            command.env_remove(name);
        }
        replace(command);
    }
}

/// wgpu names the driver of a Vulkan device and leaves it empty for OpenGL.
fn is_software_vulkan(gpu: &GpuSpecs) -> bool {
    gpu.is_software_emulated && !gpu.driver_name.is_empty()
}

fn again(driver: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap_or_else(|_| "hidegit".into()));
    command.args(env::args_os().skip(1)).env(DRIVER, driver);
    command
}

/// The process keeps its number, so nothing that waits for it notices.
fn replace(mut command: Command) {
    let error = command.exec();
    tracing::warn!(%error, "hideGit could not start again");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_vulkan_on_the_processor_is_passed_over() {
        let gpu = |software, driver: &str| GpuSpecs {
            is_software_emulated: software,
            device_name: "llvmpipe (LLVM 15.0.6, 256 bits)".to_owned(),
            driver_name: driver.to_owned(),
            driver_info: String::new(),
        };
        assert!(is_software_vulkan(&gpu(true, "llvmpipe")));
        assert!(!is_software_vulkan(&gpu(true, "")), "that is OpenGL");
        assert!(!is_software_vulkan(&gpu(false, "radv")));
    }
}
