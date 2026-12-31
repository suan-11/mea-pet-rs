#[cfg(feature = "cubism")]
#[path = "build/deferred_blends.rs"]
mod deferred_blends;

#[cfg(not(feature = "cubism"))]
fn main() {
    println!("cargo:rerun-if-env-changed=MEAPET_CUBISM_SDK_DIR");
}

#[cfg(feature = "cubism")]
fn main() {
    use std::env;
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    println!("cargo:rerun-if-env-changed=MEAPET_CUBISM_SDK_DIR");
    println!("cargo:rerun-if-changed=csrc/meapet_live2d.h");
    println!("cargo:rerun-if-changed=csrc/live2d_shim.cpp");
    println!("cargo:rerun-if-changed=csrc/gl_loader.cpp");
    println!("cargo:rerun-if-changed=csrc/include/GL/glew.h");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("CARGO_CFG_TARGET_OS");
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").expect("CARGO_CFG_TARGET_ARCH");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();

    let sdk_dir = resolve_sdk_dir(&manifest_dir);
    let core_include = sdk_dir.join("Core").join("include");
    let framework_src = sdk_dir.join("Framework").join("src");
    let stb_include = sdk_dir
        .join("Samples")
        .join("OpenGL")
        .join("thirdParty")
        .join("stb");
    let shaders_dir = framework_src
        .join("Rendering")
        .join("OpenGL")
        .join("Shaders")
        .join("Standard");

    for (label, path) in [
        (
            "Core/include/Live2DCubismCore.h",
            core_include.join("Live2DCubismCore.h"),
        ),
        (
            "Framework/src/CubismFramework.cpp",
            framework_src.join("CubismFramework.cpp"),
        ),
        (
            "Samples/OpenGL/thirdParty/stb/stb_image.h",
            stb_include.join("stb_image.h"),
        ),
        ("Framework OpenGL Standard shaders", shaders_dir.clone()),
    ] {
        assert!(
            path.exists(),
            "Live2D Cubism Native SDK missing `{label}` at `{}`.\n\
             Set `MEAPET_CUBISM_SDK_DIR` or extract CubismSdkForNative into `<workspace>/third_party/CubismSdkForNative`.",
            path.display()
        );
    }

    // Generate embedded_shaders.hpp from Framework Standard GLSL shaders so runtime
    // requires zero external FrameworkShaders/ files next to the executable.
    generate_embedded_shaders(&shaders_dir, &out_dir.join("embedded_shaders.hpp"));

    // Collect Cubism Framework C++ sources (excluding non-OpenGL renderers).
    let mut framework_sources = Vec::new();
    collect_framework_cpp(&framework_src, &framework_src, &mut framework_sources);
    framework_sources.sort();
    assert!(
        !framework_sources.is_empty(),
        "No Cubism Framework .cpp files found under {}",
        framework_src.display()
    );

    let use_static_crt = target_features.split(',').any(|f| f.trim() == "crt-static");

    // 1. Build Cubism Framework static library (third-party code; suppress upstream warnings).
    let mut fw_build = cc::Build::new();
    fw_build
        .cpp(true)
        .warnings(false)
        .include(manifest_dir.join("csrc").join("include"))
        .include(&core_include)
        .include(&framework_src)
        // Route all OpenGL calls through our unified `<GL/glew.h>` + `gl_loader.cpp`
        // table on both Windows and Linux (avoiding the SDK's duplicate WIN_GL proc table
        // while `_MSC_VER` in CubismJson still selects Windows helpers automatically).
        .define("CSM_TARGET_LINUX_GL", None);

    if target_os == "windows" {
        fw_build.define("WIN32_LEAN_AND_MEAN", None);
        fw_build.define("NOMINMAX", None);
        if target_env == "msvc" {
            fw_build.static_crt(use_static_crt);
            fw_build.flag("/EHsc");
            fw_build.flag("/std:c++14");
            fw_build.flag("/utf-8");
        }
    } else {
        fw_build.flag("-std=c++14");
    }

    let gl = framework_src.join("Rendering/OpenGL");
    let generated = if target_os == "windows" {
        fw_build.include(&gl);
        deferred_blends::generate(&gl, &out_dir)
    } else {
        Vec::new()
    };
    for src in &framework_sources {
        if let Some((_, file)) = generated.iter().find(|(name, _)| *src == gl.join(name)) {
            fw_build.file(file);
        } else {
            fw_build.file(src);
        }
    }
    fw_build.compile("cubism_framework");

    // 2. Build our thin C++ shim + GL loader.
    let mut shim_build = cc::Build::new();
    shim_build
        .cpp(true)
        .include(manifest_dir.join("csrc"))
        .include(manifest_dir.join("csrc").join("include"))
        .include(&out_dir)
        .include(&core_include)
        .include(&framework_src)
        .include(&stb_include)
        .define("CSM_TARGET_LINUX_GL", None)
        .file(manifest_dir.join("csrc").join("gl_loader.cpp"))
        .file(manifest_dir.join("csrc").join("live2d_shim.cpp"));

    if target_os == "windows" {
        shim_build.define("WIN32_LEAN_AND_MEAN", None);
        shim_build.define("NOMINMAX", None);
        if target_env == "msvc" {
            shim_build.static_crt(use_static_crt);
            shim_build.flag("/EHsc");
            shim_build.flag("/std:c++14");
            shim_build.flag("/utf-8");
        }
    } else {
        shim_build.flag("-std=c++14");
        shim_build.flag("-Wall");
        shim_build.flag("-Wextra");
    }
    shim_build.compile("meapet_live2d_shim");

    // 3. Link Live2DCubismCore static library + system OpenGL libraries.
    match target_os.as_str() {
        "windows" => {
            let win_arch = match target_arch.as_str() {
                "x86_64" => "x86_64",
                "x86" => "x86",
                other => panic!("Unsupported Windows architecture for Cubism Core: {other}"),
            };
            if target_env == "gnu" {
                // MinGW cannot use the static MSVC CRT. Use the SDK's C ABI import
                // library and stage the matching DLL beside the Windows executable.
                let dll_dir = sdk_dir.join("Core/dll/windows").join(win_arch);
                let import = dll_dir.join("Live2DCubismCore.lib");
                assert!(
                    dll_dir.join("Live2DCubismCore.dll").is_file(),
                    "Missing Cubism Core DLL"
                );
                println!("cargo:rerun-if-changed={}", import.display());
                fs::copy(import, out_dir.join("libLive2DCubismCore.dll.a"))
                    .expect("copy Cubism Native import library");
                println!("cargo:rustc-link-search=native={}", out_dir.display());
                println!("cargo:rustc-link-lib=dylib=Live2DCubismCore");
                println!("cargo:rustc-link-lib=opengl32");
                return;
            }
            let crt_suffix = if use_static_crt { "MT" } else { "MD" };
            let lib_base = format!("Live2DCubismCore_{crt_suffix}");
            let lib_file = format!("{lib_base}.lib");
            let base_dir = sdk_dir
                .join("Core")
                .join("lib")
                .join("windows")
                .join(win_arch);
            let toolset_dir = ["143", "142", "141"]
                .iter()
                .map(|ts| base_dir.join(ts))
                .find(|dir| dir.join(&lib_file).exists())
                .unwrap_or_else(|| {
                    panic!(
                        "Could not find `{lib_file}` in `{}` (checked toolsets 143/142/141)",
                        base_dir.display()
                    )
                });
            println!("cargo:rustc-link-search=native={}", toolset_dir.display());
            println!("cargo:rustc-link-lib=static={lib_base}");
            println!("cargo:rustc-link-lib=opengl32");
        }
        "linux" => {
            let lib_dir = match target_arch.as_str() {
                "x86_64" => sdk_dir
                    .join("Core")
                    .join("lib")
                    .join("linux")
                    .join("x86_64"),
                "aarch64" => sdk_dir
                    .join("Core")
                    .join("lib")
                    .join("experimental")
                    .join("linux")
                    .join("arm64"),
                other => panic!("Unsupported Linux architecture for Cubism Core: {other}"),
            };
            let lib_path = lib_dir.join("libLive2DCubismCore.a");
            assert!(
                lib_path.exists(),
                "Could not find Linux Cubism Core static library at `{}`",
                lib_path.display()
            );
            println!("cargo:rustc-link-search=native={}", lib_dir.display());
            println!("cargo:rustc-link-lib=static=Live2DCubismCore");
            println!("cargo:rustc-link-lib=GL");
            println!("cargo:rustc-link-lib=dl");
            println!("cargo:rustc-link-lib=m");
        }
        other => {
            panic!("Unsupported target_os `{other}` for `meapet-live2d-sys` `cubism` feature");
        }
    }

    fn resolve_sdk_dir(manifest_dir: &Path) -> PathBuf {
        if let Ok(val) = env::var("MEAPET_CUBISM_SDK_DIR") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .join("third_party")
            .join("CubismSdkForNative")
    }

    fn collect_framework_cpp(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(dir).unwrap_or_else(|e| {
            panic!("Failed to read directory `{}`: {e}", dir.display());
        });
        for entry in entries {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                let rel = path.strip_prefix(root).expect("relative path");
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if matches!(
                    rel_str.as_str(),
                    "Rendering/D3D9"
                        | "Rendering/D3D11"
                        | "Rendering/Metal"
                        | "Rendering/Vulkan"
                        | "Rendering/OpenGL/Shaders"
                ) {
                    continue;
                }
                collect_framework_cpp(root, &path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("cpp") {
                out.push(path);
            }
        }
    }

    fn generate_embedded_shaders(shaders_dir: &Path, out_path: &Path) {
        let mut files: Vec<PathBuf> = fs::read_dir(shaders_dir)
            .expect("read shaders_dir")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        assert!(
            !files.is_empty(),
            "No shader files found in {}",
            shaders_dir.display()
        );

        let mut f = fs::File::create(out_path).expect("create embedded_shaders.hpp");
        writeln!(f, "#pragma once").unwrap();
        writeln!(f, "#include <cstddef>").unwrap();
        writeln!(f, "struct MeapetEmbeddedShader {{").unwrap();
        writeln!(f, "    const char* virtual_path;").unwrap();
        writeln!(f, "    const unsigned char* data;").unwrap();
        writeln!(f, "    std::size_t size;").unwrap();
        writeln!(f, "}};\n").unwrap();

        let mut table_entries = Vec::new();
        for (idx, path) in files.iter().enumerate() {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .expect("utf8 shader filename");
            let bytes = fs::read(path).expect("read shader file");
            let sym = format!("kMeapetShader_{idx}");
            writeln!(f, "static const unsigned char {sym}[] = {{").unwrap();
            for chunk in bytes.chunks(16) {
                write!(f, "    ").unwrap();
                for b in chunk {
                    write!(f, "0x{b:02X}, ").unwrap();
                }
                writeln!(f).unwrap();
            }
            writeln!(f, "}};\n").unwrap();
            table_entries.push((format!("FrameworkShaders/{file_name}"), sym, bytes.len()));
        }

        writeln!(
            f,
            "static const MeapetEmbeddedShader kMeapetEmbeddedShaders[] = {{"
        )
        .unwrap();
        for (vpath, sym, len) in &table_entries {
            writeln!(f, "    {{ \"{vpath}\", {sym}, {len} }},").unwrap();
        }
        writeln!(f, "}};").unwrap();
        writeln!(
            f,
            "static const std::size_t kMeapetEmbeddedShaderCount = {};",
            table_entries.len()
        )
        .unwrap();
    }
}
