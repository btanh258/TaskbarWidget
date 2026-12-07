fn main() {
    println!("cargo:rerun-if-changed=src/icon.ico");
    println!("cargo:rerun-if-changed=src/app.manifest");
    winresource::WindowsResource::new()
        .set_icon("src/icon.ico")
        .set_manifest_file("src/app.manifest")
        .set("FileDescription", "Taskbar Widget")
        .set("ProductName", "Taskbar Widget")
        .compile()
        .expect("embed Windows resources");
}
