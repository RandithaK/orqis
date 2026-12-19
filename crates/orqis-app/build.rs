fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/..");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Resources");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/runtime/sherpa");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Resources/runtime/sherpa");
    } else if target_os == "linux" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/..");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/orqis-studio");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/Orqis Studio");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/runtime/sherpa");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/orqis-studio/runtime/sherpa");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/Orqis Studio/runtime/sherpa");
    }
}
