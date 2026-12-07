fn main() {
    // Both Windows entry points run the async dispatcher on the main thread.
    // The MSVC default reserves only 1 MiB for it. Reserve address space for
    // nested transport futures, leaving the default commit-on-demand size.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
