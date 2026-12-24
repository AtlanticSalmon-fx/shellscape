//! Give the Windows program its icon and version details (Explorer, Start
//! menu, "Properties"). The icon is drawn by scripts/make-icons.py.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/icons/shellscape.ico");
    // Resources need a Windows host's resource compiler; cross-compiled
    // checks from Linux go without.
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("../../packaging/icons/shellscape.ico")
        .set("ProductName", "Shellscape")
        .set("FileDescription", "Shellscape")
        .compile()
        .expect("embed the Windows icon");
}
