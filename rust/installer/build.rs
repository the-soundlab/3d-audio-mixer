use embed_manifest::manifest::{ActiveCodePage, DpiAwareness, ExecutionLevel, Setting, SupportedOS::*};
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    if std::env::var("TARGET").unwrap_or_default().contains("windows") {
        // Like the program (Common Controls v6 for full screen reader
        // support, UTF-8, high DPI). "asInvoker" is important: without it
        // Windows starts every exe named "*installer*" or "Uninstall" with a
        // UAC prompt; administrator rights are only asked for when the
        // chosen folder needs them.
        let manifest = new_manifest("AudioMixer3D.Setup")
            .supported_os(Windows7..=Windows10)
            .active_code_page(ActiveCodePage::Utf8)
            .dpi_awareness(DpiAwareness::PerMonitorV2)
            .long_path_aware(Setting::Enabled)
            .requested_execution_level(ExecutionLevel::AsInvoker);
        if let Err(e) = embed_manifest(manifest) {
            println!("cargo:warning=Failed to embed manifest: {e}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
