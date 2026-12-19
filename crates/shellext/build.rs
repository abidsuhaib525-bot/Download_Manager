//! Linker config for the in-proc COM server DLL.
//!
//! The standard COM exports (DllGetClassObject, DllCanUnloadNow,
//! DllRegisterServer, DllUnregisterServer) are intentionally public entry
//! points; LNK4104 only asks for a .def PRIVATE annotation, which is noise here.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/ignore:4104");
}
