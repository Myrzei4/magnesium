fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    winresource::WindowsResource::new().set_icon("icon.ico").set("FileDescription", "Magnesium").set("ProductName", "Magnesium").set("LegalCopyright", concat!("© 2026 ", env!("CARGO_PKG_AUTHORS"))).compile().unwrap();
}
