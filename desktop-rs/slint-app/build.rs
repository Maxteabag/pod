fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The generated nested Slint component tree needs room on the initial
    // thread, especially in debug builds. Reserve the usual 8 MiB desktop
    // stack on MSVC. Windows commits the pages on demand.
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc") {
        println!("cargo:rustc-link-arg-bin=clarp-slint=/STACK:8388608");
    }
}
