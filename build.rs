fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=build/windows/icon.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        // The version comes from Cargo.toml.
        winresource::WindowsResource::new()
            .set_icon("build/windows/icon.ico")
            .set("ProductName", "Converter")
            .set("FileDescription", "Converter")
            .set("LegalCopyright", "Copyright (c) 2026 ethanilott")
            .compile()?;
    }
    Ok(())
}
