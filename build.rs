//! Gives the program its icon on Windows, where it is part of the program's
//! file.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=packaging/specks.ico");
    #[cfg(windows)]
    {
        let mut about = winresource::WindowsResource::new();
        about.set_icon("packaging/specks.ico").set("ProductName", "Specks").set("FileDescription", "Specks");
        // Where there is nothing to do it with, the program is as good
        // without.
        if let Err(e) = about.compile() {
            println!("cargo::warning=no icon: {e}");
        }
    }
}
