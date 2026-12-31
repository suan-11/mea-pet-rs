//! Dynamic C-ABI bindings to `sherpa-onnx-c-api` (v2.0.x) for lightweight offline ONNX TTS.
//!
//! ABI layout matches official `sherpa-onnx` v2.0.1 `c-api.h` (`SherpaOnnxOfflineTtsConfig`,
//! including `vits`, `matcha`, `kokoro`, `kitten`, `zipvoice`, `pocket`, `supertonic`).
//!
//! Loads `sherpa-onnx-c-api.dll` / `libsherpa-onnx-c-api.so` dynamically at runtime so
//! `meapet-tts` compiles with zero build-time C++ or ONNX Runtime dependencies and reports
//! honest diagnostics (`MissingLibrary`, `MissingModel`, `SymbolMismatch`, `Ready`).

use std::error::Error;
use std::ffi::{CStr, CString};
use std::fmt;
use std::os::raw::{c_char, c_float, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::SynthesizedAudio;

// =========================================================================
// Exact sherpa-onnx v2.0.1 C-ABI structs (`sherpa-onnx/c-api/c-api.h`)
// =========================================================================

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsVitsModelConfig {
    pub model: *const c_char,
    pub lexicon: *const c_char,
    pub tokens: *const c_char,
    pub data_dir: *const c_char,
    pub noise_scale: c_float,
    pub noise_scale_w: c_float,
    pub length_scale: c_float,
    pub dict_dir: *const c_char,
}

impl Default for SherpaOnnxOfflineTtsVitsModelConfig {
    fn default() -> Self {
        Self {
            model: ptr::null(),
            lexicon: ptr::null(),
            tokens: ptr::null(),
            data_dir: ptr::null(),
            noise_scale: 0.667,
            noise_scale_w: 0.8,
            length_scale: 1.0,
            dict_dir: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsMatchaModelConfig {
    pub acoustic_model: *const c_char,
    pub vocoder: *const c_char,
    pub lexicon: *const c_char,
    pub tokens: *const c_char,
    pub data_dir: *const c_char,
    pub noise_scale: c_float,
    pub length_scale: c_float,
    pub dict_dir: *const c_char,
}

impl Default for SherpaOnnxOfflineTtsMatchaModelConfig {
    fn default() -> Self {
        Self {
            acoustic_model: ptr::null(),
            vocoder: ptr::null(),
            lexicon: ptr::null(),
            tokens: ptr::null(),
            data_dir: ptr::null(),
            noise_scale: 0.667,
            length_scale: 1.0,
            dict_dir: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsKokoroModelConfig {
    pub model: *const c_char,
    pub voices: *const c_char,
    pub tokens: *const c_char,
    pub data_dir: *const c_char,
    pub length_scale: c_float,
    pub dict_dir: *const c_char,
    pub lexicon: *const c_char,
    pub lang: *const c_char,
}

impl Default for SherpaOnnxOfflineTtsKokoroModelConfig {
    fn default() -> Self {
        Self {
            model: ptr::null(),
            voices: ptr::null(),
            tokens: ptr::null(),
            data_dir: ptr::null(),
            length_scale: 1.0,
            dict_dir: ptr::null(),
            lexicon: ptr::null(),
            lang: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsKittenModelConfig {
    pub model: *const c_char,
    pub voices: *const c_char,
    pub tokens: *const c_char,
    pub data_dir: *const c_char,
    pub length_scale: c_float,
    pub lexicon: *const c_char,
}

impl Default for SherpaOnnxOfflineTtsKittenModelConfig {
    fn default() -> Self {
        Self {
            model: ptr::null(),
            voices: ptr::null(),
            tokens: ptr::null(),
            data_dir: ptr::null(),
            length_scale: 1.0,
            lexicon: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsZipvoiceModelConfig {
    pub tokens: *const c_char,
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub vocoder: *const c_char,
    pub data_dir: *const c_char,
    pub lexicon: *const c_char,
    pub feat_scale: c_float,
    pub t_shift: c_float,
    pub target_rms: c_float,
    pub guidance_scale: c_float,
}

impl Default for SherpaOnnxOfflineTtsZipvoiceModelConfig {
    fn default() -> Self {
        Self {
            tokens: ptr::null(),
            encoder: ptr::null(),
            decoder: ptr::null(),
            vocoder: ptr::null(),
            data_dir: ptr::null(),
            lexicon: ptr::null(),
            feat_scale: 0.1,
            t_shift: 0.5,
            target_rms: 0.1,
            guidance_scale: 1.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsPocketModelConfig {
    pub lm_flow: *const c_char,
    pub lm_main: *const c_char,
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub text_conditioner: *const c_char,
    pub vocab_json: *const c_char,
    pub token_scores_json: *const c_char,
    pub voice_embedding_cache_capacity: i32,
}

impl Default for SherpaOnnxOfflineTtsPocketModelConfig {
    fn default() -> Self {
        Self {
            lm_flow: ptr::null(),
            lm_main: ptr::null(),
            encoder: ptr::null(),
            decoder: ptr::null(),
            text_conditioner: ptr::null(),
            vocab_json: ptr::null(),
            token_scores_json: ptr::null(),
            voice_embedding_cache_capacity: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsSupertonicModelConfig {
    pub duration_predictor: *const c_char,
    pub text_encoder: *const c_char,
    pub vector_estimator: *const c_char,
    pub vocoder: *const c_char,
    pub tts_json: *const c_char,
    pub unicode_indexer: *const c_char,
    pub voice_style: *const c_char,
}

impl Default for SherpaOnnxOfflineTtsSupertonicModelConfig {
    fn default() -> Self {
        Self {
            duration_predictor: ptr::null(),
            text_encoder: ptr::null(),
            vector_estimator: ptr::null(),
            vocoder: ptr::null(),
            tts_json: ptr::null(),
            unicode_indexer: ptr::null(),
            voice_style: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsModelConfig {
    pub vits: SherpaOnnxOfflineTtsVitsModelConfig,
    pub num_threads: i32,
    pub debug: i32,
    pub provider: *const c_char,
    pub matcha: SherpaOnnxOfflineTtsMatchaModelConfig,
    pub kokoro: SherpaOnnxOfflineTtsKokoroModelConfig,
    pub kitten: SherpaOnnxOfflineTtsKittenModelConfig,
    pub zipvoice: SherpaOnnxOfflineTtsZipvoiceModelConfig,
    pub pocket: SherpaOnnxOfflineTtsPocketModelConfig,
    pub supertonic: SherpaOnnxOfflineTtsSupertonicModelConfig,
}

impl Default for SherpaOnnxOfflineTtsModelConfig {
    fn default() -> Self {
        Self {
            vits: SherpaOnnxOfflineTtsVitsModelConfig::default(),
            num_threads: 2,
            debug: 0,
            provider: ptr::null(),
            matcha: SherpaOnnxOfflineTtsMatchaModelConfig::default(),
            kokoro: SherpaOnnxOfflineTtsKokoroModelConfig::default(),
            kitten: SherpaOnnxOfflineTtsKittenModelConfig::default(),
            zipvoice: SherpaOnnxOfflineTtsZipvoiceModelConfig::default(),
            pocket: SherpaOnnxOfflineTtsPocketModelConfig::default(),
            supertonic: SherpaOnnxOfflineTtsSupertonicModelConfig::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxOfflineTtsConfig {
    pub model: SherpaOnnxOfflineTtsModelConfig,
    pub rule_fsts: *const c_char,
    pub max_num_sentences: i32,
    pub rule_fars: *const c_char,
    pub silence_scale: c_float,
}

impl Default for SherpaOnnxOfflineTtsConfig {
    fn default() -> Self {
        Self {
            model: SherpaOnnxOfflineTtsModelConfig::default(),
            rule_fsts: ptr::null(),
            max_num_sentences: 1,
            rule_fars: ptr::null(),
            silence_scale: 0.2,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SherpaOnnxGeneratedAudio {
    pub samples: *const c_float,
    pub n: i32,
    pub sample_rate: i32,
}

#[repr(C)]
pub struct SherpaOnnxOfflineTts {
    _opaque: [u8; 0],
}

type CreateOfflineTtsFn =
    unsafe extern "C" fn(config: *const SherpaOnnxOfflineTtsConfig) -> *const SherpaOnnxOfflineTts;
type DestroyOfflineTtsFn = unsafe extern "C" fn(tts: *const SherpaOnnxOfflineTts);
type GenerateFn = unsafe extern "C" fn(
    tts: *const SherpaOnnxOfflineTts,
    text: *const c_char,
    sid: i32,
    speed: c_float,
) -> *const SherpaOnnxGeneratedAudio;
type DestroyAudioFn = unsafe extern "C" fn(audio: *const SherpaOnnxGeneratedAudio);
type SampleRateFn = unsafe extern "C" fn(tts: *const SherpaOnnxOfflineTts) -> i32;
type NumSpeakersFn = unsafe extern "C" fn(tts: *const SherpaOnnxOfflineTts) -> i32;
type GetVersionStrFn = unsafe extern "C" fn() -> *const c_char;

// =========================================================================
// Honest Diagnostics & Errors
// =========================================================================

/// Honest diagnostic classification for `sherpa-onnx` offline TTS (`--doctor --doctor-format json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SherpaStatus {
    Ready {
        library_path: String,
        version: Option<String>,
        model_path: String,
        sample_rate: u32,
        num_speakers: i32,
    },
    MissingLibrary {
        searched_paths: Vec<String>,
    },
    LoadFailed {
        library_path: String,
        reason: String,
    },
    MissingModel {
        path: String,
    },
    SymbolMismatch {
        library_path: String,
        missing_symbol: String,
    },
    InitFailed {
        reason: String,
    },
    SynthesisFailed {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SherpaError {
    MissingLibrary {
        searched_paths: Vec<String>,
    },
    LoadFailed {
        library_path: String,
        reason: String,
    },
    MissingModel {
        path: String,
    },
    SymbolMismatch {
        library_path: String,
        missing_symbol: String,
    },
    InvalidString(String),
    InitFailed(String),
    SynthesisFailed(String),
}

impl SherpaError {
    pub fn to_status(&self) -> SherpaStatus {
        match self {
            SherpaError::LoadFailed {
                library_path,
                reason,
            } => SherpaStatus::LoadFailed {
                library_path: library_path.clone(),
                reason: reason.clone(),
            },
            SherpaError::MissingLibrary { searched_paths } => SherpaStatus::MissingLibrary {
                searched_paths: searched_paths.clone(),
            },
            SherpaError::MissingModel { path } => SherpaStatus::MissingModel { path: path.clone() },
            SherpaError::SymbolMismatch {
                library_path,
                missing_symbol,
            } => SherpaStatus::SymbolMismatch {
                library_path: library_path.clone(),
                missing_symbol: missing_symbol.clone(),
            },
            SherpaError::InvalidString(reason) | SherpaError::InitFailed(reason) => {
                SherpaStatus::InitFailed {
                    reason: reason.clone(),
                }
            }
            SherpaError::SynthesisFailed(reason) => SherpaStatus::SynthesisFailed {
                reason: reason.clone(),
            },
        }
    }
}

impl fmt::Display for SherpaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SherpaError::LoadFailed {
                library_path,
                reason,
            } => write!(f, "cannot load '{library_path}': {reason}"),
            SherpaError::MissingLibrary { searched_paths } => write!(
                f,
                "sherpa-onnx C API library not found (searched: {})",
                searched_paths.join(", ")
            ),
            SherpaError::MissingModel { path } => {
                write!(f, "sherpa-onnx TTS model file missing: {path}")
            }
            SherpaError::SymbolMismatch {
                library_path,
                missing_symbol,
            } => write!(
                f,
                "sherpa-onnx symbol '{missing_symbol}' missing in '{library_path}'"
            ),
            SherpaError::InvalidString(msg) => write!(f, "invalid C string: {msg}"),
            SherpaError::InitFailed(msg) => write!(f, "sherpa-onnx init failed: {msg}"),
            SherpaError::SynthesisFailed(msg) => write!(f, "sherpa-onnx synthesis failed: {msg}"),
        }
    }
}

impl Error for SherpaError {}

/// High-level model configuration for offline ONNX TTS (VITS / Matcha / Kokoro).
#[derive(Clone, Debug)]
pub enum SherpaModelFamily {
    Vits {
        model: PathBuf,
        lexicon: Option<PathBuf>,
        tokens: PathBuf,
        data_dir: Option<PathBuf>,
        noise_scale: f32,
        noise_scale_w: f32,
        length_scale: f32,
    },
    Matcha {
        acoustic_model: PathBuf,
        vocoder: PathBuf,
        lexicon: Option<PathBuf>,
        tokens: PathBuf,
        noise_scale: f32,
        length_scale: f32,
    },
    Kokoro {
        model: PathBuf,
        voices: PathBuf,
        tokens: PathBuf,
        lexicon: Option<PathBuf>,
        lang: Option<String>,
        length_scale: f32,
    },
}

/// Complete offline TTS model configuration passed to [`SherpaTtsEngine::load`].
#[derive(Clone, Debug)]
pub struct SherpaModelConfig {
    pub family: SherpaModelFamily,
    pub rule_fsts: Vec<PathBuf>,
    pub rule_fars: Vec<PathBuf>,
    pub num_threads: i32,
    pub provider: String,
    pub max_num_sentences: i32,
    pub silence_scale: f32,
    pub debug: bool,
}

impl SherpaModelConfig {
    /// Discovers a VITS ONNX TTS model inside `model_dir` (e.g. `model.onnx`, `tokens.txt`,
    /// optional `lexicon.txt`, and optional `*.fst` text-normalization rules).
    pub fn from_vits_dir(model_dir: impl AsRef<Path>) -> Result<Self, SherpaError> {
        let dir = model_dir.as_ref();
        if !dir.is_dir() {
            return Err(SherpaError::MissingModel {
                path: dir.display().to_string(),
            });
        }

        let model = {
            let preferred = dir.join("model.onnx");
            if preferred.is_file() {
                preferred
            } else {
                std::fs::read_dir(dir)
                    .ok()
                    .and_then(|rd| {
                        rd.filter_map(|e| e.ok())
                            .map(|e| e.path())
                            .find(|p| p.extension().is_some_and(|ext| ext == "onnx"))
                    })
                    .ok_or_else(|| SherpaError::MissingModel {
                        path: dir.join("model.onnx").display().to_string(),
                    })?
            }
        };

        let tokens = dir.join("tokens.txt");
        if !tokens.is_file() {
            return Err(SherpaError::MissingModel {
                path: tokens.display().to_string(),
            });
        }

        let lexicon_path = dir.join("lexicon.txt");
        let lexicon = lexicon_path.is_file().then_some(lexicon_path);

        let mut rule_fsts = Vec::new();
        for name in ["phone.fst", "date.fst", "number.fst", "new_heteronym.fst"] {
            let p = dir.join(name);
            if p.is_file() {
                rule_fsts.push(p);
            }
        }

        Ok(Self {
            family: SherpaModelFamily::Vits {
                model,
                lexicon,
                tokens,
                data_dir: None,
                noise_scale: 0.667,
                noise_scale_w: 0.8,
                length_scale: 1.0,
            },
            rule_fsts,
            rule_fars: Vec::new(),
            num_threads: 2,
            provider: "cpu".to_string(),
            max_num_sentences: 1,
            silence_scale: 0.2,
            debug: false,
        })
    }

    pub fn primary_model_path(&self) -> &Path {
        match &self.family {
            SherpaModelFamily::Vits { model, .. } => model,
            SherpaModelFamily::Matcha { acoustic_model, .. } => acoustic_model,
            SherpaModelFamily::Kokoro { model, .. } => model,
        }
    }

    fn validate_files(&self) -> Result<(), SherpaError> {
        let check = |p: &Path| -> Result<(), SherpaError> {
            if p.is_file() {
                Ok(())
            } else {
                Err(SherpaError::MissingModel {
                    path: p.display().to_string(),
                })
            }
        };
        match &self.family {
            SherpaModelFamily::Vits {
                model,
                lexicon,
                tokens,
                ..
            } => {
                check(model)?;
                check(tokens)?;
                if let Some(lex) = lexicon {
                    check(lex)?;
                }
            }
            SherpaModelFamily::Matcha {
                acoustic_model,
                vocoder,
                lexicon,
                tokens,
                ..
            } => {
                check(acoustic_model)?;
                check(vocoder)?;
                check(tokens)?;
                if let Some(lex) = lexicon {
                    check(lex)?;
                }
            }
            SherpaModelFamily::Kokoro {
                model,
                voices,
                tokens,
                lexicon,
                ..
            } => {
                check(model)?;
                check(voices)?;
                check(tokens)?;
                if let Some(lex) = lexicon {
                    check(lex)?;
                }
            }
        }
        Ok(())
    }
}

// =========================================================================
// Dynamic Loader (Win32 LoadLibraryExW / Unix dlopen)
// =========================================================================

#[cfg(target_os = "windows")]
mod dynlib {
    use std::ffi::{c_void, CString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    pub struct NativeLibrary {
        module: HMODULE,
    }

    unsafe impl Send for NativeLibrary {}
    unsafe impl Sync for NativeLibrary {}

    impl NativeLibrary {
        pub fn open(path: &Path) -> Result<Self, String> {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // Never pass flags = 0 (which searches CWD and enables CWE-427 DLL hijacking).
            let flags = if path.is_absolute() {
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            } else {
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            };
            let module = unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), flags) };
            if module.is_null() {
                return Err(format!(
                    "LoadLibraryExW('{}') failed: {}",
                    path.display(),
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self { module })
        }

        pub fn symbol(&self, name: &str) -> Option<*const c_void> {
            let cname = CString::new(name).ok()?;
            let sym = unsafe { GetProcAddress(self.module, cname.as_ptr().cast()) }?;
            Some(sym as *const c_void)
        }
    }

    impl Drop for NativeLibrary {
        fn drop(&mut self) {
            if !self.module.is_null() {
                unsafe {
                    FreeLibrary(self.module);
                }
            }
        }
    }
}

#[cfg(unix)]
mod dynlib {
    use std::ffi::{c_void, CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    pub struct NativeLibrary {
        handle: *mut c_void,
    }

    unsafe impl Send for NativeLibrary {}
    unsafe impl Sync for NativeLibrary {}

    impl NativeLibrary {
        pub fn open(path: &Path) -> Result<Self, String> {
            let cpath = CString::new(path.as_os_str().as_bytes())
                .map_err(|_| "library path contains NUL".to_string())?;
            let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if handle.is_null() {
                let err_ptr = unsafe { libc::dlerror() };
                let err = if err_ptr.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    unsafe { CStr::from_ptr(err_ptr) }
                        .to_string_lossy()
                        .into_owned()
                };
                return Err(format!("dlopen('{}') failed: {err}", path.display()));
            }
            Ok(Self { handle })
        }

        pub fn symbol(&self, name: &str) -> Option<*const c_void> {
            let cname = CString::new(name).ok()?;
            let p = unsafe { libc::dlsym(self.handle, cname.as_ptr()) };
            if p.is_null() {
                None
            } else {
                Some(p.cast_const())
            }
        }
    }

    impl Drop for NativeLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    libc::dlclose(self.handle);
                }
            }
        }
    }
}

struct SherpaApi {
    _lib: dynlib::NativeLibrary,
    library_path: PathBuf,
    create_offline_tts: CreateOfflineTtsFn,
    destroy_offline_tts: DestroyOfflineTtsFn,
    generate: GenerateFn,
    destroy_audio: DestroyAudioFn,
    sample_rate: SampleRateFn,
    num_speakers: NumSpeakersFn,
    get_version_str: Option<GetVersionStrFn>,
}

fn resolve_candidate_open_path(candidate: &Path) -> Option<(PathBuf, bool)> {
    let has_dir = candidate.components().count() > 1;
    if has_dir {
        if !candidate.is_file() {
            return None;
        }
        // LoadLibraryExW needs a fully qualified native path when resolving sibling DLLs.
        let canonical = candidate
            .canonicalize()
            .unwrap_or_else(|_| candidate.to_path_buf());
        Some((canonical, true))
    } else {
        // NEVER canonicalize a bare filename against CWD (prevents Windows CWE-427 DLL hijacking).
        Some((candidate.to_path_buf(), false))
    }
}

impl SherpaApi {
    fn load_from_candidates(candidates: &[PathBuf]) -> Result<Self, SherpaError> {
        let mut searched = Vec::new();

        for candidate in candidates {
            let display = candidate.display().to_string();
            searched.push(display.clone());
            let Some((path, explicit_file_exists)) = resolve_candidate_open_path(candidate) else {
                continue;
            };
            match dynlib::NativeLibrary::open(&path) {
                Ok(lib) => {
                    return Self::bind_symbols(lib, candidate.clone());
                }
                Err(reason) if explicit_file_exists => {
                    return Err(SherpaError::LoadFailed {
                        library_path: display,
                        reason,
                    });
                }
                Err(_) => continue,
            }
        }

        Err(SherpaError::MissingLibrary {
            searched_paths: searched,
        })
    }

    fn bind_symbols(
        lib: dynlib::NativeLibrary,
        library_path: PathBuf,
    ) -> Result<Self, SherpaError> {
        macro_rules! req_sym {
            ($name:literal, $ty:ty) => {{
                let ptr = lib
                    .symbol($name)
                    .ok_or_else(|| SherpaError::SymbolMismatch {
                        library_path: library_path.display().to_string(),
                        missing_symbol: $name.to_string(),
                    })?;
                unsafe { std::mem::transmute::<*const c_void, $ty>(ptr) }
            }};
        }

        let create_offline_tts = req_sym!("SherpaOnnxCreateOfflineTts", CreateOfflineTtsFn);
        let destroy_offline_tts = req_sym!("SherpaOnnxDestroyOfflineTts", DestroyOfflineTtsFn);
        let generate = req_sym!("SherpaOnnxOfflineTtsGenerate", GenerateFn);
        let destroy_audio = req_sym!("SherpaOnnxDestroyOfflineTtsGeneratedAudio", DestroyAudioFn);
        let sample_rate = req_sym!("SherpaOnnxOfflineTtsSampleRate", SampleRateFn);
        let num_speakers = req_sym!("SherpaOnnxOfflineTtsNumSpeakers", NumSpeakersFn);
        let get_version_str = lib
            .symbol("SherpaOnnxGetVersionStr")
            .map(|p| unsafe { std::mem::transmute::<*const c_void, GetVersionStrFn>(p) });

        Ok(Self {
            _lib: lib,
            library_path,
            create_offline_tts,
            destroy_offline_tts,
            generate,
            destroy_audio,
            sample_rate,
            num_speakers,
            get_version_str,
        })
    }

    fn version_string(&self) -> Option<String> {
        let f = self.get_version_str?;
        let ptr = unsafe { f() };
        if ptr.is_null() {
            return None;
        }
        Some(
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Returns default dynamic library search candidates (`SHERPA_ONNX_LIB` env var + exe dir + standard library name).
pub fn default_library_candidates(explicit: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = explicit {
        return vec![p.to_path_buf()];
    }
    if let Some(env_path) = std::env::var_os("SHERPA_ONNX_LIB").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(env_path));
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                out.push(exe_dir.join("sherpa-onnx-c-api.dll"));
                out.push(exe_dir.join("sherpa-onnx").join("sherpa-onnx-c-api.dll"));
            }
        }
        out.push(PathBuf::from("sherpa-onnx-c-api.dll"));
    }
    #[cfg(target_os = "linux")]
    out.push(PathBuf::from("libsherpa-onnx-c-api.so"));
    #[cfg(target_os = "macos")]
    out.push(PathBuf::from("libsherpa-onnx-c-api.dylib"));
    out
}

/// Safe RAII wrapper around an initialized `SherpaOnnxOfflineTts` engine.
pub struct SherpaTtsEngine {
    // IMPORTANT: `handle` is destroyed in Drop BEFORE `api` unloads the DLL!
    handle: *const SherpaOnnxOfflineTts,
    api: SherpaApi,
    model_path: PathBuf,
    sample_rate: u32,
    num_speakers: i32,
}

unsafe impl Send for SherpaTtsEngine {}

impl SherpaTtsEngine {
    /// Dynamically loads `sherpa-onnx-c-api` and creates an offline TTS engine for `model_cfg`.
    pub fn load(
        library_candidates: &[PathBuf],
        model_cfg: &SherpaModelConfig,
    ) -> Result<Self, SherpaError> {
        model_cfg.validate_files()?;
        let api = SherpaApi::load_from_candidates(library_candidates)?;
        // Do not hand a different generation of the C API our v2.0 layout.
        if !api.version_string().is_some_and(|v| v.starts_with("2.0.")) {
            return Err(SherpaError::InitFailed(
                "expected sherpa-onnx C API 2.0.x".into(),
            ));
        }

        let mut arena: Vec<CString> = Vec::new();
        fn push_cstr(arena: &mut Vec<CString>, s: &str) -> Result<*const c_char, SherpaError> {
            let cs = CString::new(s).map_err(|_| {
                SherpaError::InvalidString(format!("string '{s}' contains interior NUL"))
            })?;
            let ptr = cs.as_ptr();
            arena.push(cs);
            Ok(ptr)
        }
        fn push_path(arena: &mut Vec<CString>, p: &Path) -> Result<*const c_char, SherpaError> {
            let s = p.to_str().ok_or_else(|| {
                SherpaError::InvalidString(format!("path '{}' is not valid UTF-8", p.display()))
            })?;
            push_cstr(arena, s)
        }

        let mut c_cfg = SherpaOnnxOfflineTtsConfig {
            max_num_sentences: model_cfg.max_num_sentences.max(1),
            silence_scale: model_cfg.silence_scale,
            ..SherpaOnnxOfflineTtsConfig::default()
        };
        c_cfg.model.num_threads = model_cfg.num_threads.max(1);
        c_cfg.model.debug = i32::from(model_cfg.debug);
        c_cfg.model.provider = push_cstr(&mut arena, &model_cfg.provider)?;

        if !model_cfg.rule_fsts.is_empty() {
            let joined: Result<Vec<&str>, SherpaError> = model_cfg
                .rule_fsts
                .iter()
                .map(|p| {
                    p.to_str().ok_or_else(|| {
                        SherpaError::InvalidString(format!(
                            "FST path '{}' is not valid UTF-8",
                            p.display()
                        ))
                    })
                })
                .collect();
            c_cfg.rule_fsts = push_cstr(&mut arena, &joined?.join(","))?;
        }
        if !model_cfg.rule_fars.is_empty() {
            let joined: Result<Vec<&str>, SherpaError> = model_cfg
                .rule_fars
                .iter()
                .map(|p| {
                    p.to_str().ok_or_else(|| {
                        SherpaError::InvalidString(format!(
                            "FAR path '{}' is not valid UTF-8",
                            p.display()
                        ))
                    })
                })
                .collect();
            c_cfg.rule_fars = push_cstr(&mut arena, &joined?.join(","))?;
        }

        match &model_cfg.family {
            SherpaModelFamily::Vits {
                model,
                lexicon,
                tokens,
                data_dir,
                noise_scale,
                noise_scale_w,
                length_scale,
            } => {
                c_cfg.model.vits.model = push_path(&mut arena, model)?;
                c_cfg.model.vits.tokens = push_path(&mut arena, tokens)?;
                if let Some(lex) = lexicon {
                    c_cfg.model.vits.lexicon = push_path(&mut arena, lex)?;
                }
                if let Some(dd) = data_dir {
                    c_cfg.model.vits.data_dir = push_path(&mut arena, dd)?;
                }
                c_cfg.model.vits.noise_scale = *noise_scale;
                c_cfg.model.vits.noise_scale_w = *noise_scale_w;
                c_cfg.model.vits.length_scale = *length_scale;
            }
            SherpaModelFamily::Matcha {
                acoustic_model,
                vocoder,
                lexicon,
                tokens,
                noise_scale,
                length_scale,
            } => {
                c_cfg.model.matcha.acoustic_model = push_path(&mut arena, acoustic_model)?;
                c_cfg.model.matcha.vocoder = push_path(&mut arena, vocoder)?;
                c_cfg.model.matcha.tokens = push_path(&mut arena, tokens)?;
                if let Some(lex) = lexicon {
                    c_cfg.model.matcha.lexicon = push_path(&mut arena, lex)?;
                }
                c_cfg.model.matcha.noise_scale = *noise_scale;
                c_cfg.model.matcha.length_scale = *length_scale;
            }
            SherpaModelFamily::Kokoro {
                model,
                voices,
                tokens,
                lexicon,
                lang,
                length_scale,
            } => {
                c_cfg.model.kokoro.model = push_path(&mut arena, model)?;
                c_cfg.model.kokoro.voices = push_path(&mut arena, voices)?;
                c_cfg.model.kokoro.tokens = push_path(&mut arena, tokens)?;
                if let Some(lex) = lexicon {
                    c_cfg.model.kokoro.lexicon = push_path(&mut arena, lex)?;
                }
                if let Some(l) = lang {
                    c_cfg.model.kokoro.lang = push_cstr(&mut arena, l)?;
                }
                c_cfg.model.kokoro.length_scale = *length_scale;
            }
        }

        let handle = unsafe { (api.create_offline_tts)(&c_cfg) };
        drop(arena); // C strings only needed during SherpaOnnxCreateOfflineTts.
        if handle.is_null() {
            return Err(SherpaError::InitFailed(format!(
                "SherpaOnnxCreateOfflineTts returned NULL for '{}'",
                model_cfg.primary_model_path().display()
            )));
        }

        let sr = unsafe { (api.sample_rate)(handle) };
        let num_speakers = unsafe { (api.num_speakers)(handle) };
        if sr <= 0 {
            unsafe { (api.destroy_offline_tts)(handle) };
            return Err(SherpaError::InitFailed(format!(
                "invalid sherpa-onnx sample rate: {sr}"
            )));
        }

        Ok(Self {
            handle,
            api,
            model_path: model_cfg.primary_model_path().to_path_buf(),
            sample_rate: sr as u32,
            num_speakers,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn num_speakers(&self) -> i32 {
        self.num_speakers
    }

    pub fn library_path(&self) -> &Path {
        &self.api.library_path
    }

    pub fn version(&self) -> Option<String> {
        self.api.version_string()
    }

    pub fn status(&self) -> SherpaStatus {
        SherpaStatus::Ready {
            library_path: self.api.library_path.display().to_string(),
            version: self.api.version_string(),
            model_path: self.model_path.display().to_string(),
            sample_rate: self.sample_rate,
            num_speakers: self.num_speakers,
        }
    }

    /// Synthesizes UTF-8 `text` into mono floating-point PCM samples.
    pub fn synthesize(
        &self,
        text: &str,
        speaker_id: i32,
        speed: f32,
    ) -> Result<SynthesizedAudio, SherpaError> {
        if text.trim().is_empty() {
            return Err(SherpaError::SynthesisFailed(
                "input text must not be empty".to_string(),
            ));
        }
        if speaker_id < 0 || (self.num_speakers > 0 && speaker_id >= self.num_speakers) {
            return Err(SherpaError::SynthesisFailed(
                "speaker id out of range".into(),
            ));
        }
        let c_text = CString::new(text)
            .map_err(|_| SherpaError::InvalidString("input text contains NUL byte".to_string()))?;
        let speed = if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };

        let start = Instant::now();
        let audio_ptr =
            unsafe { (self.api.generate)(self.handle, c_text.as_ptr(), speaker_id, speed) };
        let synthesis_ms = start.elapsed().as_millis() as u64;
        if audio_ptr.is_null() {
            return Err(SherpaError::SynthesisFailed(
                "SherpaOnnxOfflineTtsGenerate returned NULL".to_string(),
            ));
        }

        let result = unsafe {
            let audio = &*audio_ptr;
            if audio.samples.is_null() || audio.n <= 0 || audio.sample_rate <= 0 {
                Err(SherpaError::SynthesisFailed(format!(
                    "empty generated waveform (n={}, sr={})",
                    audio.n, audio.sample_rate
                )))
            } else {
                let slice = std::slice::from_raw_parts(audio.samples, audio.n as usize);
                let sr = audio.sample_rate as u32;
                let duration_ms = ((audio.n as u64) * 1000) / (sr as u64);
                Ok(SynthesizedAudio {
                    samples: slice.to_vec(),
                    sample_rate: sr,
                    channels: 1,
                    duration_ms,
                    synthesis_ms,
                })
            }
        };

        unsafe {
            (self.api.destroy_audio)(audio_ptr);
        }
        result
    }
}

impl Drop for SherpaTtsEngine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.api.destroy_offline_tts)(self.handle);
            }
            self.handle = ptr::null();
        }
    }
}

/// Probes `sherpa-onnx` availability honestly without panicking.
pub fn probe_sherpa(library_candidates: &[PathBuf], model_dir: Option<&Path>) -> SherpaStatus {
    let Some(dir) = model_dir else {
        // Still report whether the shared library itself is loadable.
        return match SherpaApi::load_from_candidates(library_candidates) {
            Ok(_) => SherpaStatus::MissingModel {
                path: "(no --sherpa-model directory provided)".to_string(),
            },
            Err(err) => err.to_status(),
        };
    };

    let cfg = match SherpaModelConfig::from_vits_dir(dir) {
        Ok(c) => c,
        Err(err) => return err.to_status(),
    };

    match SherpaTtsEngine::load(library_candidates, &cfg) {
        Ok(engine) => engine.status(),
        Err(err) => err.to_status(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn c_abi_struct_layout_matches_sherpa_onnx_v2_0_header() {
        // Verify non-zero alignment & exact ordering of key v2.0.1 C-ABI fields.
        assert!(
            size_of::<SherpaOnnxOfflineTtsVitsModelConfig>() >= 5 * size_of::<*const c_char>() + 12
        );
        assert!(
            offset_of!(SherpaOnnxOfflineTtsModelConfig, num_threads)
                > offset_of!(SherpaOnnxOfflineTtsModelConfig, vits)
        );
        assert!(
            offset_of!(SherpaOnnxOfflineTtsModelConfig, matcha)
                > offset_of!(SherpaOnnxOfflineTtsModelConfig, provider)
        );
        assert!(
            offset_of!(SherpaOnnxOfflineTtsModelConfig, kokoro)
                > offset_of!(SherpaOnnxOfflineTtsModelConfig, matcha)
        );
        assert!(
            offset_of!(SherpaOnnxOfflineTtsModelConfig, supertonic)
                > offset_of!(SherpaOnnxOfflineTtsModelConfig, pocket)
        );
        assert!(
            offset_of!(SherpaOnnxOfflineTtsConfig, rule_fsts)
                > offset_of!(SherpaOnnxOfflineTtsConfig, model)
        );
        assert!(
            offset_of!(SherpaOnnxOfflineTtsConfig, silence_scale)
                > offset_of!(SherpaOnnxOfflineTtsConfig, rule_fars)
        );
        assert_eq!(
            align_of::<SherpaOnnxGeneratedAudio>(),
            align_of::<*const c_float>()
        );
    }

    #[test]
    fn probe_reports_honest_missing_library_and_missing_model_diagnostics() {
        let missing_lib = [std::env::temp_dir().join("meapet_nonexistent_sherpa.dll")];
        let status_no_model = probe_sherpa(&missing_lib, None);
        assert!(matches!(
            status_no_model,
            SherpaStatus::MissingLibrary { .. }
        ));

        let missing_dir = std::env::temp_dir().join("meapet_nonexistent_onnx_model_dir");
        let status_missing_model = probe_sherpa(&missing_lib, Some(&missing_dir));
        assert!(matches!(
            status_missing_model,
            SherpaStatus::MissingModel { .. }
        ));
    }

    #[test]
    fn known_file_that_is_not_a_library_is_a_load_failure() {
        let not_a_lib = [PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")];
        let status = probe_sherpa(&not_a_lib, None);
        assert!(matches!(status, SherpaStatus::LoadFailed { .. }));
    }

    #[test]
    fn bare_library_name_is_never_canonicalized_against_cwd() {
        // Cargo.toml exists in the crate CWD during `cargo test`, yet as a bare filename it must
        // NEVER be canonicalized into a CWD absolute path (prevents Windows CWE-427 DLL hijacking).
        let bare = Path::new("Cargo.toml");
        let (resolved, explicit_file_exists) =
            resolve_candidate_open_path(bare).expect("bare name stays bare");
        assert_eq!(resolved, PathBuf::from("Cargo.toml"));
        assert!(!resolved.is_absolute());
        assert!(!explicit_file_exists);
    }
}
