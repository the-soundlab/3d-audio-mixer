// No console window next to the program.
#![windows_subsystem = "windows"]

mod catalog;
mod features;
mod i18n;
mod paths;
mod player;
mod profiles;
mod settings;
mod tracking;
mod ui;

/// Lower priority for the calling (computing) thread, so the window and
/// screen readers stay responsive while a mix uses the processor.
pub fn lower_thread_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

fn main() {
    // Engine worker threads: all cores but one, below normal priority.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(cores.saturating_sub(1).max(1))
        .start_handler(|_| lower_thread_priority())
        .build_global();
    let _ = wxdragon::main(|_app| {
        ui::start();
    });
}
