//! Local adaptations for Cubism 5-r.6. Only emit translation units in OUT_DIR.
//! Keep the installed SDK, GLSL and blend formulas intact.
use std::{fs, path::Path};

const SOURCE: &str = "_shaderSets[offset++]->ShaderProgram = LoadShaderProgramFromFile(";
const BIND: &str = "SetShaderSet(*_shaderSets[offset++],";
const USE: &str = "CubismShaderSet* shaderSet = _shaderSets[shaderNameBegin + offset];";
const RELEASE: &str = "void CubismShader_OpenGLES2::ReleaseShaderProgram()";
const DELETE: &str = "if (_shaderSets[i]->ShaderProgram)";

// Preserve the SDK's own ordering, mask type and file names. Only immutable
// recipes live here. The actual GL programs still belong to the SDK instance.
const RECIPES: &str = r#"
namespace {
struct MeaBlendRecipe {
    const char *vertex, *fragment;
    int color, alpha, mask;
    void source(const char *v, const char *f, int c, int a) {
        vertex = v; fragment = f; color = c; alpha = a;
    }
    void bind(int m, bool) { mask = m; }
};
MeaBlendRecipe meaBlend[ShaderNames_ShaderCount] = {};
}
"#;

// Both drawable and offscreen rendering select the shader on the owning GL
// thread. The common PMA, mask, copy and legacy alias programs stay eager.
const PREPARE: &str = r#"
    if (shaderNameBegin >= ShaderNames_NormalAtop && !shaderSet->ShaderProgram) {
        const auto& slot = meaBlend[shaderNameBegin + offset];
        if (!slot.vertex || !slot.fragment)
            throw std::runtime_error("Missing Cubism blend shader recipe");
        shaderSet->ShaderProgram =
            LoadShaderProgramFromFile(slot.vertex, slot.fragment, slot.color, slot.alpha);
        if (!shaderSet->ShaderProgram)
            throw std::runtime_error("Cubism blend shader compilation failed");
        SetShaderSet(*shaderSet, static_cast<MaskType>(slot.mask), true);
    }
"#;

fn adapt(text: &str) -> Option<String> {
    // Refuse partial rewrites on another SDK revision. All 3 shader source
    // branches, both consumers, and the lifetime rules must match together.
    for (part, count) in [
        (SOURCE, 18),
        (BIND, 6),
        (USE, 2),
        (RELEASE, 1),
        (DELETE, 1),
        ("_shaderSets[shaderNameBegin + offset]", 2),
        ("_shaderSets.PushBack(CSM_NEW CubismShaderSet());", 1),
        ("csmUint32 offset = ShaderNames_NormalAtop;", 4),
        ("CSM_DELETE(_shaderSets[i]);", 2),
    ] {
        if text.matches(part).count() != count {
            return None;
        }
    }
    // Value-initialized slots have program ID zero until first use. Release
    // these allocations too, without trying to delete a nonexistent program.
    let patched = text
        .replace(RELEASE, &format!("{RECIPES}\n{RELEASE}"))
        .replace(SOURCE, "meaBlend[offset++].source(")
        .replace(BIND, "meaBlend[offset++].bind(")
        .replace(USE, &format!("{USE}{PREPARE}"))
        .replace(DELETE, &format!("if (!_shaderSets[i]->ShaderProgram) {{ CSM_DELETE(_shaderSets[i]); continue; }}\n        {DELETE}"));
    Some(format!(
        "// MeaPet: prepare extended blends on first use.\n#include <stdexcept>\n{patched}"
    ))
}

// The SDK checks GL_CURRENT_PROGRAM after every mesh setup. On a threaded GL
// driver each such query may wait for the entire preceding command queue.
// Pass the *just bound* linked program from setup to DrawMeshOpenGL instead.
// Reset before every mesh, even on the same GL thread. Keep the SDK query if
// setup didn't bind a program and leave profile save/restore and offscreens alone.
fn mesh_binding(shader: &str, renderer: &str) -> Option<(String, String)> {
    const DRAW: &str = "void CubismShader_OpenGLES2::SetupShaderProgramForDrawable(";
    const MASK: &str = "void CubismShader_OpenGLES2::SetupShaderProgramForMask(";
    const END: &str = "void CubismShader_OpenGLES2::SetupShaderProgramForOffscreenRenderTarget(";
    const BIND: &str = "glUseProgram(shaderSet->ShaderProgram);";
    const BEGIN: &str = "if (IsGeneratingMask())";
    const GET: &str = "glGetIntegerv(GL_CURRENT_PROGRAM, &currentProgram);";
    let (before, rest) = shader.split_once(DRAW)?;
    let (draw, rest) = rest.split_once(MASK)?;
    let (mask, after) = rest.split_once(END)?;
    for setup in [draw, mask] {
        if setup.matches("glUseProgram(").count() != 1 || !setup.contains(BIND) {
            return None;
        }
    }
    let (prefix, rest) = renderer.split_once(BEGIN)?;
    let (setup, suffix) = rest.split_once(GET)?;
    if rest.contains(BEGIN)
        || renderer.matches(GET).count() != 1
        || !setup.contains("SetupShaderProgramForMask(this, model, index);")
        || !setup.contains("SetupShaderProgramForDrawable(this, model, index);")
        || setup.contains("glUseProgram")
        || !suffix.trim_start().starts_with("if(currentProgram != 0)")
        || !shader.contains("if (!LinkProgram(shaderProgram))")
    {
        return None;
    }
    let track = |s: &str| {
        s.replace(
            BIND,
            &format!("{BIND}\n    meaPetMeshProgram = shaderSet->ShaderProgram;"),
        )
    };
    let shader = format!(
        "thread_local unsigned int meaPetMeshProgram = 0;\n{before}{DRAW}{}{MASK}{}{END}{after}",
        track(draw),
        track(mask),
    );
    let renderer = format!(
        "extern thread_local unsigned int meaPetMeshProgram;\n{prefix}meaPetMeshProgram = 0;\n    \
         {BEGIN}{setup}if (meaPetMeshProgram) currentProgram = static_cast<GLint>(meaPetMeshProgram);\n    \
         else {GET}{suffix}"
    );
    Some((shader, renderer))
}

pub fn generate(gl: &Path, out: &Path) -> Vec<(&'static str, std::path::PathBuf)> {
    const SHADER: &str = "CubismShader_OpenGLES2.cpp";
    const RENDERER: &str = "CubismRenderer_OpenGLES2.cpp";
    let read = |name: &str| {
        let path = gl.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(path)
            .ok()
            .map(|s| s.trim_start_matches('\u{feff}').to_owned())
    };
    let Some(mut shader) = read(SHADER).and_then(|s| adapt(&s)) else {
        println!("cargo:warning=Unrecognized Cubism shader implementation; using stock renderer");
        return Vec::new();
    };
    let mut files = Vec::new();
    if let Some((updated, renderer)) = read(RENDERER).and_then(|r| mesh_binding(&shader, &r)) {
        let path = out.join("meapet_mesh_renderer.cpp");
        fs::write(&path, renderer).expect("write generated Cubism mesh renderer");
        files.push((RENDERER, path));
        shader = updated;
    } else {
        println!("cargo:warning=Using the SDK's per-mesh program query");
    }
    let path = out.join("meapet_blend_shader.cpp");
    fs::write(&path, shader).expect("write generated Cubism GL translation unit");
    files.push((SHADER, path));
    files
}
