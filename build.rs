fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    winresource::WindowsResource::new().set_icon("icon.ico").set("FileDescription", "Viewer").set("ProductName", "Viewer").compile().unwrap();
}
