// Embeds assets/icon.ico as the exe's icon (Explorer, taskbar, shortcuts). Needs rc.exe from the Windows SDK.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .compile()
        .expect("failed to embed the app icon");
}
