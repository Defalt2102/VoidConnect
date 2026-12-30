fn main() {
    // Media Foundation is missing on many Windows Servers. Loaded late, the program runs there too.
    // Only Microsoft's linker knows how.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for d in ["mfplat.dll", "mf.dll", "mfreadwrite.dll"] { println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{d}"); }
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    let mut r = winresource::WindowsResource::new();
    r.set_icon("../assets/icon.ico").set("ProductName", "VoidConnect Receiver").set("FileDescription", "VoidConnect Receiver");
    r.compile().expect("resources");
}
