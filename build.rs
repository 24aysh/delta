//! Gives the program its icon and version on Windows. There is nothing to do elsewhere.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/delta.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/delta.ico")
            .set("ProductName", "Delta")
            .set("FileDescription", "Delta");
        // Delta works without an icon as well.
        if let Err(e) = resource.compile() {
            println!("cargo:warning=delta.exe gets no icon: {e}");
        }
    }
}
