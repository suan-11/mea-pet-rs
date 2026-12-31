use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
            omit_mingw_default_manifest();
        }
        println!("cargo:rerun-if-changed=windows.manifest");
        let windows =
            tauri_build::WindowsAttributes::new().app_manifest(include_str!("windows.manifest"));
        tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
            .expect("build Windows panel resources");
    } else {
        tauri_build::build();
    }
}

// Recent MinGW GCC drivers add a second RT_MANIFEST at the end of an executable
// link. Preserve the driver's other end files (including crtend.o), and apply
// this override only to this package. Older GCC and other linkers need no flag.
fn omit_mingw_default_manifest() {
    println!("cargo:rerun-if-env-changed=RUSTC_LINKER");
    let linker = env::var_os("RUSTC_LINKER").unwrap_or_else(|| "gcc".into());
    let Ok(output) = Command::new(linker).arg("-dumpspecs").output() else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let specs = String::from_utf8_lossy(&output.stdout);
    let mut lines = specs.lines();
    if !lines.any(|line| line == "*endfile:") {
        return;
    }
    const DEFAULT: &str = "%{!shared:%:if-exists(default-manifest.o%s)}";
    let Some(endfile) = lines.next().filter(|line| line.contains(DEFAULT)) else {
        return;
    };
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("panel.specs");
    fs::write(
        &path,
        format!("*endfile:\n{}\n\n", endfile.replace(DEFAULT, "")),
    )
    .expect("write panel linker specs");
    println!("cargo:rustc-link-arg=-specs={}", path.display());
}
