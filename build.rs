//! app.manifest'i Windows exe'sine gömer (MSVC bağlayıcısı). mingw ile derlenen exe manifest'siz çalışır;
//! tek fark, çift tıkta konsol penceresinin bir an görünmesidir.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    let target = |key: &str| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        let manifest = format!("{}/app.manifest", target("CARGO_MANIFEST_DIR"));
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{manifest}");
    }
}
