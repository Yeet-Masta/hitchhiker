//! Gives the Windows executable its icon and file details (Explorer,
//! the taskbar and the installer show them).

fn main() {
    println!("cargo:rerun-if-changed=../../assets/hitchhiker.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../assets/hitchhiker.ico")
        .set("ProductName", "Hitchhiker")
        .set("FileDescription", "Hitchhiker")
        .set("InternalName", "hitchhiker");
    if let Err(e) = resource.compile() {
        // A missing resource compiler costs the icon, not the build.
        println!("cargo:warning=no icon in the executable: {e}");
    }
}
