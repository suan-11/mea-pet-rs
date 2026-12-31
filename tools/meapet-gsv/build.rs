fn main() {
    // knf-rs-sys includes the native fbank implementation.
    if std::env::var("TARGET").is_ok_and(|t| t.ends_with("windows-gnu")) {
        // MinGW must see libstdc++ after the static knf archive.
        println!("cargo:rustc-link-arg=-lstdc++");
    }
}
