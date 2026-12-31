#include "meapet_live2d.h"

#include <GL/glew.h>

#include <algorithm>
#include <climits>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <memory>
#include <new>
#include <mutex>
#include <string>
#include <unordered_map>
#include <vector>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <malloc.h>
#include <windows.h>
#else
#include <stdlib.h>
#endif

#include <CubismDefaultParameterId.hpp>
#include <CubismFramework.hpp>
#include <CubismModelSettingJson.hpp>
#include <Effect/CubismBreath.hpp>
#include <Effect/CubismEyeBlink.hpp>
#include <Id/CubismIdManager.hpp>
#include <Math/CubismMatrix44.hpp>
#include <Math/CubismModelMatrix.hpp>
#include <Model/CubismUserModel.hpp>
#include <Motion/CubismMotion.hpp>
#include <Rendering/OpenGL/CubismRenderer_OpenGLES2.hpp>
#include <Utils/CubismString.hpp>

#define STBI_NO_STDIO
#define STBI_ONLY_PNG
#define STB_IMAGE_IMPLEMENTATION
#include "stb_image.h"

#include "embedded_shaders.hpp"

using namespace Live2D::Cubism::Framework;
using namespace Live2D::Cubism::Framework::DefaultParameterId;

namespace {

std::mutex g_error_mutex;
thread_local MeapetLoadTrace load_trace = nullptr;
thread_local unsigned shader_pairs = 0;
void load_stage(const char* label) {
    if (load_trace) load_trace(label);
}
char g_last_error[512] = "";

void set_last_error(const char* msg) {
    std::lock_guard<std::mutex> lock(g_error_mutex);
    if (msg == nullptr) {
        g_last_error[0] = '\0';
        return;
    }
    std::snprintf(g_last_error, sizeof(g_last_error), "%s", msg);
}

void set_last_error(const std::string& msg) {
    set_last_error(msg.c_str());
}

void clear_last_error() {
    set_last_error("");
}

class MeapetAllocator : public ICubismAllocator {
public:
    void* Allocate(const csmSizeType size) override {
        return std::malloc(size);
    }

    void Deallocate(void* memory) override {
        std::free(memory);
    }

    void* AllocateAligned(const csmSizeType size, const csmUint32 alignment) override {
        const size_t align = alignment < sizeof(void*) ? sizeof(void*) : static_cast<size_t>(alignment);
#ifdef _WIN32
        return _aligned_malloc(size, align);
#else
        void* ptr = nullptr;
        if (posix_memalign(&ptr, align, size) != 0) {
            return nullptr;
        }
        return ptr;
#endif
    }

    void DeallocateAligned(void* alignedMemory) override {
#ifdef _WIN32
        _aligned_free(alignedMemory);
#else
        std::free(alignedMemory);
#endif
    }
};

std::FILE* open_utf8_rb(const std::string& path) {
#ifdef _WIN32
    if (path.empty() || path.size() > INT_MAX || path.find('\0') != std::string::npos) {
        return nullptr;
    }
    int wlen = MultiByteToWideChar(
        CP_UTF8, MB_ERR_INVALID_CHARS, path.c_str(), static_cast<int>(path.size()), nullptr, 0
    );
    if (wlen <= 0) {
        return nullptr;
    }
    std::wstring wpath(static_cast<size_t>(wlen), L'\0');
    if (MultiByteToWideChar(
        CP_UTF8, MB_ERR_INVALID_CHARS, path.c_str(), static_cast<int>(path.size()), &wpath[0], wlen
    ) != wlen) {
        return nullptr;
    }
    return _wfopen(wpath.c_str(), L"rb");
#else
    return std::fopen(path.c_str(), "rb");
#endif
}

csmByte* load_file_bytes(const std::string filePath, csmSizeInt* outSize) {
    if (outSize != nullptr) {
        *outSize = 0;
    }

    // Serve Cubism Framework GLSL shaders directly from compile-time embedded bytes.
    for (std::size_t i = 0; i < kMeapetEmbeddedShaderCount; ++i) {
        if (filePath == kMeapetEmbeddedShaders[i].virtual_path) {
            // Each program loads one vertex shader but advanced blends also
            // read two supporting fragment files. Count only vertex requests.
            if (load_trace && filePath.find(".vert") != std::string::npos && ++shader_pairs == 1)
                load_stage("shaders.begin");
            const std::size_t len = kMeapetEmbeddedShaders[i].size;
            auto* buf = new csmByte[len];
            std::memcpy(buf, kMeapetEmbeddedShaders[i].data, len);
            if (outSize != nullptr) {
                *outSize = static_cast<csmSizeInt>(len);
            }
            return buf;
        }
    }

    std::FILE* fp = open_utf8_rb(filePath);
    if (fp == nullptr) {
        return nullptr;
    }

    if (std::fseek(fp, 0, SEEK_END) != 0) {
        std::fclose(fp);
        return nullptr;
    }
    const long fsize = std::ftell(fp);
    if (fsize <= 0 || fsize > 256L * 1024 * 1024) {
        std::fclose(fp);
        return nullptr;
    }
    std::rewind(fp);

    const std::size_t len = static_cast<std::size_t>(fsize);
    auto* buf = new (std::nothrow) csmByte[len];
    if (!buf) {
        std::fclose(fp);
        return nullptr;
    }
    if (len > 0) {
        const std::size_t read_n = std::fread(buf, 1, len, fp);
        if (read_n != len) {
            delete[] buf;
            std::fclose(fp);
            return nullptr;
        }
    }
    std::fclose(fp);

    if (outSize != nullptr) {
        *outSize = static_cast<csmSizeInt>(len);
    }
    return buf;
}

void release_file_bytes(csmByte* byteData) {
    delete[] byteData;
}

void cubism_log_callback(const csmChar* /*message*/) {
    // Keep normal stdout/stderr clean; failures surface explicitly via get_last_error().
}

MeapetAllocator g_allocator;
CubismFramework::Option g_cubism_option;
bool g_gl_initialized = false;

std::string parent_dir_with_sep(const std::string& full_path) {
    const std::size_t pos = full_path.find_last_of("/\\");
    if (pos == std::string::npos) {
        return "";
    }
    return full_path.substr(0, pos + 1);
}

struct ParamOverride {
    float value;
    float weight;
};

} // namespace

struct MeapetLive2dModel : public CubismUserModel {
    ICubismModelSetting* model_setting = nullptr;
    std::string home_dir;
    std::vector<GLuint> gl_textures;
    std::unordered_map<std::string, ACubismMotion*> motions;
    std::unordered_map<std::string, ACubismMotion*> expressions;
    csmVector<CubismIdHandle> eye_blink_ids;
    csmVector<CubismIdHandle> lip_sync_ids;
    std::unordered_map<std::string, ParamOverride> param_overrides;

    uint32_t viewport_w = 512;
    uint32_t viewport_h = 512;
    // Rest-pose bounds in Core coordinates (positive y is up). Independent of
    // the framebuffer, the desktop position, gaze and subsequent idle frames.
    float framing[4] = {};

    void measure_framing() {
        _model->Update();
        float l = INFINITY, b = INFINITY, r = -INFINITY, t = -INFINITY;
        for (int i = 0; i < _model->GetDrawableCount(); ++i) {
            if (!_model->GetDrawableDynamicFlagIsVisible(i) || !(_model->GetDrawableOpacity(i) > 0)) continue;
            const auto* vertices = _model->GetDrawableVertexPositions(i);
            if (!vertices) continue;
            const int count = _model->GetDrawableVertexCount(i);
            for (int j = 0; j < count; ++j) {
                const float x = vertices[j].X, y = vertices[j].Y;
                if (!std::isfinite(x) || !std::isfinite(y)) continue;
                l = std::min(l, x); b = std::min(b, y);
                r = std::max(r, x); t = std::max(t, y);
            }
        }
        // A model can start invisible and fade in. Its origin is not
        // necessarily the centre of the authoring canvas.
        if (!(r - l > 1e-7f && t - b > 1e-7f) ||
            !std::isfinite(r - l) || !std::isfinite(t - b)) {
            Live2D::Cubism::Core::csmVector2 size{}, origin{};
            float unit = 0;
            Live2D::Cubism::Core::csmReadCanvasInfo(_model->GetModel(), &size, &origin, &unit);
            if (!(unit > 0 && std::isfinite(unit))) unit = 1;
            l = -origin.X / unit; r = (size.X - origin.X) / unit;
            b = (origin.Y - size.Y) / unit; t = origin.Y / unit;
        }
        framing[0] = l; framing[1] = b; framing[2] = r; framing[3] = t;
    }
    bool auto_blink = true;
    bool auto_breath = true;
    bool dragging_active = false;

    const CubismId* id_angle_x = nullptr;
    const CubismId* id_angle_y = nullptr;
    const CubismId* id_angle_z = nullptr;
    const CubismId* id_body_angle_x = nullptr;
    const CubismId* id_eye_ball_x = nullptr;
    const CubismId* id_eye_ball_y = nullptr;
    const CubismId* id_breath = nullptr;

    MeapetLive2dModel() {
        CubismIdManager* id_mgr = CubismFramework::GetIdManager();
        id_angle_x = id_mgr->GetId(ParamAngleX);
        id_angle_y = id_mgr->GetId(ParamAngleY);
        id_angle_z = id_mgr->GetId(ParamAngleZ);
        id_body_angle_x = id_mgr->GetId(ParamBodyAngleX);
        id_eye_ball_x = id_mgr->GetId(ParamEyeBallX);
        id_eye_ball_y = id_mgr->GetId(ParamEyeBallY);
        id_breath = id_mgr->GetId(ParamBreath);
    }

    ~MeapetLive2dModel() override {
        // Queue entries borrow the cached motions below. Stop them first.
        if (_motionManager) _motionManager->StopAllMotions();
        if (_expressionManager) _expressionManager->StopAllMotions();
        DeleteRenderer();
        if (!gl_textures.empty()) {
            glDeleteTextures(static_cast<GLsizei>(gl_textures.size()), gl_textures.data());
            gl_textures.clear();
        }
        for (auto& kv : motions) {
            if (kv.second != nullptr) {
                ACubismMotion::Delete(kv.second);
            }
        }
        motions.clear();
        for (auto& kv : expressions) {
            if (kv.second != nullptr) {
                ACubismMotion::Delete(kv.second);
            }
        }
        expressions.clear();

        if (model_setting != nullptr) {
            delete model_setting;
            model_setting = nullptr;
        }
    }

    bool load_from_json_path(const std::string& model3_path, std::string& err) {
        home_dir = parent_dir_with_sep(model3_path);

        csmSizeInt json_size = 0;
        std::unique_ptr<csmByte[]> json_buf(load_file_bytes(model3_path, &json_size));
        if (!json_buf || json_size > 1024 * 1024) {
            err = "failed to read model3.json";
            return false;
        }
        const int bom = json_size >= 3 && std::memcmp(json_buf.get(), "\xEF\xBB\xBF", 3) == 0 ? 3 : 0;
        if (json_size <= bom) {
            err = "empty model3.json";
            return false;
        }
        model_setting = new CubismModelSettingJson(json_buf.get() + bom, json_size - bom);
        json_buf.reset();

        const csmChar* moc_rel = model_setting->GetModelFileName();
        if (moc_rel == nullptr || moc_rel[0] == '\0') {
            err = "model3.json missing FileReferences.Moc";
            return false;
        }

        const std::string moc_path = home_dir + moc_rel;
        csmSizeInt moc_size = 0;
        std::unique_ptr<csmByte[]> moc_buf(load_file_bytes(moc_path, &moc_size));
        if (!moc_buf || moc_size < 64 || std::memcmp(moc_buf.get(), "MOC3", 4) != 0) {
            err = "missing or invalid moc3 data";
            return false;
        }
        // Require the SDK's own MOC consistency check before constructing a model.
        load_stage("cubism.descriptor_and_read");
        LoadModel(moc_buf.get(), moc_size, true);
        load_stage("cubism.moc");
        moc_buf.reset();

        if (!_model || !_modelMatrix || _model->GetDrawableCount() <= 0) {
            err = "Cubism failed to load usable moc3 data";
            return false;
        }
        const float cw = _model->GetCanvasWidthPixel();
        const float ch = _model->GetCanvasHeightPixel();
        if (!std::isfinite(cw) || !std::isfinite(ch) || cw <= 0.0f || ch <= 0.0f) {
            err = "invalid Cubism canvas dimensions";
            return false;
        }

        // Expressions
        const csmInt32 expr_count = model_setting->GetExpressionCount();
        for (csmInt32 i = 0; i < expr_count; ++i) {
            const csmChar* name = model_setting->GetExpressionName(i);
            const csmChar* file = model_setting->GetExpressionFileName(i);
            if (!name || !file || file[0] == '\0') {
                continue;
            }
            const std::string path = home_dir + file;
            csmSizeInt sz = 0;
            if (csmByte* buf = load_file_bytes(path, &sz)) {
                ACubismMotion* expr = LoadExpression(buf, sz, name);
                release_file_bytes(buf);
                if (expr != nullptr) {
                    auto it = expressions.find(name);
                    if (it != expressions.end() && it->second != nullptr) {
                        ACubismMotion::Delete(it->second);
                    }
                    expressions[name] = expr;
                }
            }
        }

        // Physics
        const csmChar* phys_file = model_setting->GetPhysicsFileName();
        if (phys_file != nullptr && phys_file[0] != '\0') {
            const std::string path = home_dir + phys_file;
            csmSizeInt sz = 0;
            if (csmByte* buf = load_file_bytes(path, &sz)) {
                LoadPhysics(buf, sz);
                release_file_bytes(buf);
            }
        }

        // Pose
        const csmChar* pose_file = model_setting->GetPoseFileName();
        if (pose_file != nullptr && pose_file[0] != '\0') {
            const std::string path = home_dir + pose_file;
            csmSizeInt sz = 0;
            if (csmByte* buf = load_file_bytes(path, &sz)) {
                LoadPose(buf, sz);
                release_file_bytes(buf);
            }
        }

        // UserData
        const csmChar* user_data_file = model_setting->GetUserDataFile();
        if (user_data_file != nullptr && user_data_file[0] != '\0') {
            const std::string path = home_dir + user_data_file;
            csmSizeInt sz = 0;
            if (csmByte* buf = load_file_bytes(path, &sz)) {
                LoadUserData(buf, sz);
                release_file_bytes(buf);
            }
        }

        // EyeBlink parameter IDs (standard Groups first; fallback to ParamEyeLOpen/ROpen
        // for Live2DViewerEX models that declare EyeBlink under Controllers instead of Groups).
        const csmInt32 setting_blink_count = model_setting->GetEyeBlinkParameterCount();
        for (csmInt32 i = 0; i < setting_blink_count; ++i) {
            eye_blink_ids.PushBack(model_setting->GetEyeBlinkParameterId(i));
        }
        if (eye_blink_ids.GetSize() == 0) {
            CubismIdManager* id_mgr = CubismFramework::GetIdManager();
            const char* fallback_eyes[2] = { ParamEyeLOpen, ParamEyeROpen };
            for (const char* eye_name : fallback_eyes) {
                CubismIdHandle id = id_mgr->GetId(eye_name);
                if (_model->GetParameterIndex(id) >= 0) {
                    eye_blink_ids.PushBack(id);
                }
            }
        }
        if (eye_blink_ids.GetSize() > 0) {
            _eyeBlink = CubismEyeBlink::Create(model_setting);
            if (_eyeBlink != nullptr) {
                _eyeBlink->SetParameterIds(eye_blink_ids);
            }
        }

        // LipSync IDs
        const csmInt32 lip_count = model_setting->GetLipSyncParameterCount();
        for (csmInt32 i = 0; i < lip_count; ++i) {
            lip_sync_ids.PushBack(model_setting->GetLipSyncParameterId(i));
        }

        // Breath
        _breath = CubismBreath::Create();
        if (_breath != nullptr) {
            csmVector<CubismBreath::BreathParameterData> breath_params;
            breath_params.PushBack(CubismBreath::BreathParameterData(id_angle_x, 0.0f, 15.0f, 6.5345f, 0.5f));
            breath_params.PushBack(CubismBreath::BreathParameterData(id_angle_y, 0.0f, 8.0f, 3.5345f, 0.5f));
            breath_params.PushBack(CubismBreath::BreathParameterData(id_angle_z, 0.0f, 10.0f, 5.5345f, 0.5f));
            breath_params.PushBack(CubismBreath::BreathParameterData(id_body_angle_x, 0.0f, 4.0f, 15.5345f, 0.5f));
            breath_params.PushBack(CubismBreath::BreathParameterData(id_breath, 0.5f, 0.5f, 3.2345f, 0.5f));
            _breath->SetParameters(breath_params);
        }

        // Fit the model itself, before any clipping. The SDK's model matrix
        // would re-apply canvas normalization and scene layout a second time.
        load_stage("cubism.effects");
        measure_framing();
        load_stage("cubism.framing");
        if (!(framing[2] > framing[0] && framing[3] > framing[1])) {
            err = "no usable model bounds";
            return false;
        }

        _model->SaveParameters();

        // Preload motions
        const csmInt32 group_count = model_setting->GetMotionGroupCount();
        for (csmInt32 g = 0; g < group_count; ++g) {
            const csmChar* group = model_setting->GetMotionGroupName(g);
            if (!group) {
                continue;
            }
            const csmInt32 count = model_setting->GetMotionCount(group);
            for (csmInt32 i = 0; i < count; ++i) {
                const csmChar* mfile = model_setting->GetMotionFileName(group, i);
                if (!mfile || mfile[0] == '\0') {
                    continue;
                }
                const std::string key = std::string(group) + "_" + std::to_string(i);
                const std::string mpath = home_dir + mfile;
                csmSizeInt sz = 0;
                if (csmByte* buf = load_file_bytes(mpath, &sz)) {
                    auto* motion = static_cast<CubismMotion*>(LoadMotion(
                        buf, sz, key.c_str(), nullptr, nullptr, model_setting, group, i, false
                    ));
                    release_file_bytes(buf);
                    if (motion != nullptr) {
                        motion->SetEffectIds(eye_blink_ids, lip_sync_ids);
                        auto it = motions.find(key);
                        if (it != motions.end() && it->second != nullptr) {
                            ACubismMotion::Delete(it->second);
                        }
                        motions[key] = motion;
                    }
                }
            }
        }
        _motionManager->StopAllMotions();

        // Determine initial render target dimensions from canvas aspect (clamped to <= 1024).
        {
            const float max_edge = (cw > ch) ? cw : ch;
            const float scale = (max_edge > 1024.0f) ? (1024.0f / max_edge) : 1.0f;
            viewport_w = static_cast<uint32_t>(std::max(1.0f, std::round(cw * scale)));
            viewport_h = static_cast<uint32_t>(std::max(1.0f, std::round(ch * scale)));
        }

        // Create OpenGL renderer & upload premultiplied textures.
        load_stage("cubism.motions");
        CreateRenderer(viewport_w, viewport_h);
        if (load_trace) {
            char label[64];
            std::snprintf(label, sizeof(label), "cubism.renderer.programs_%u", shader_pairs);
            load_stage(label);
        }
        auto* renderer = GetRenderer<Rendering::CubismRenderer_OpenGLES2>();
        if (renderer == nullptr) {
            err = "failed to create CubismRenderer_OpenGLES2";
            return false;
        }

        const csmInt32 tex_count = model_setting->GetTextureCount();
        GLint max_edge = 0;
        glGetIntegerv(GL_MAX_TEXTURE_SIZE, &max_edge);
        if (tex_count <= 0 || max_edge <= 0) {
            err = "missing textures or OpenGL texture support";
            return false;
        }
        for (csmInt32 i = 0; i < _model->GetDrawableCount(); ++i) {
            const csmInt32 slot = _model->GetDrawableTextureIndex(i);
            if (slot < 0 || slot >= tex_count) {
                err = "moc3 references an absent texture";
                return false;
            }
        }
        uint64_t total_pixels = 0;
        for (csmInt32 i = 0; i < tex_count; ++i) {
            const csmChar* tfile = model_setting->GetTextureFileName(i);
            if (!tfile || tfile[0] == '\0') {
                err = "empty texture reference";
                return false;
            }
            const std::string tpath = home_dir + tfile;
            csmSizeInt sz = 0;
            csmByte* raw = load_file_bytes(tpath, &sz);
            if (raw == nullptr || sz == 0) {
                err = "failed to read texture file";
                return false;
            }

            int tw = 0, th = 0, tc = 0;
            // Read PNG dimensions before allocating the decoded RGBA image.
            if (!stbi_info_from_memory(raw, static_cast<int>(sz), &tw, &th, &tc)
                || tw <= 0 || th <= 0 || tw > max_edge || th > max_edge
                || static_cast<uint64_t>(tw) * th > 8192ULL * 8192
                || (total_pixels += static_cast<uint64_t>(tw) * th) > 256ULL * 1024 * 1024) {
                release_file_bytes(raw);
                err = "invalid or oversized Cubism texture";
                return false;
            }
            load_stage("texture.read");
            unsigned char* pixels = stbi_load_from_memory(
                raw, static_cast<int>(sz), &tw, &th, &tc, STBI_rgb_alpha
            );
            release_file_bytes(raw);
            if (pixels == nullptr || tw <= 0 || th <= 0) {
                stbi_image_free(pixels);
                err = "stb_image failed to decode PNG texture";
                return false;
            }

            load_stage("texture.decode");
            // Premultiply RGB by alpha before GPU upload so Cubism's PMA shader +
            // glBlendFuncSeparate(GL_ONE, GL_ONE_MINUS_SRC_ALPHA, ...) produces zero fringe.
            const std::size_t pixel_count = static_cast<std::size_t>(tw) * static_cast<std::size_t>(th);
            for (std::size_t p = 0; p < pixel_count; ++p) {
                unsigned char* px = pixels + p * 4;
                const unsigned int a = px[3];
                px[0] = static_cast<unsigned char>((static_cast<unsigned int>(px[0]) * (a + 1)) >> 8);
                px[1] = static_cast<unsigned char>((static_cast<unsigned int>(px[1]) * (a + 1)) >> 8);
                px[2] = static_cast<unsigned char>((static_cast<unsigned int>(px[2]) * (a + 1)) >> 8);
            }

            load_stage("texture.premultiply");
            GLuint tex_id = 0;
            glGenTextures(1, &tex_id);
            glBindTexture(GL_TEXTURE_2D, tex_id);
            glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, tw, th, 0, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
            glGenerateMipmap(GL_TEXTURE_2D);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glBindTexture(GL_TEXTURE_2D, 0);

            stbi_image_free(pixels);

            gl_textures.push_back(tex_id);
            if (tex_id == 0 || glGetError() != GL_NO_ERROR) {
                err = "OpenGL texture upload failed";
                return false;
            }
            renderer->BindTexture(static_cast<csmUint32>(i), tex_id);
            load_stage("texture.upload_mips");
        }

        renderer->IsPremultipliedAlpha(true);
        _initialized = true;
        return true;
    }

    void resize(uint32_t width, uint32_t height) {
        viewport_w = width;
        viewport_h = height;
        SetRenderTargetSize(width, height);
    }

    int32_t start_motion(const char* group, int32_t index, int32_t priority, std::string& err) {
        if (model_setting == nullptr || _motionManager == nullptr) {
            err = "model not initialized";
            return -1;
        }
        const csmInt32 count = model_setting->GetMotionCount(group);
        if (count <= 0) {
            err = std::string("motion group not found or empty: ") + group;
            return -3;
        }
        const int32_t chosen = (index < 0) ? (std::rand() % count) : index;
        if (chosen < 0 || chosen >= count) {
            err = "motion index out of range";
            return -4;
        }
        const std::string key = std::string(group) + "_" + std::to_string(chosen);
        auto it = motions.find(key);
        if (it == motions.end() || it->second == nullptr) {
            err = "preloaded motion missing: " + key;
            return -5;
        }
        // Priority values match Cubism sample convention: 0=None, 1=Idle, 2=Normal, 3=Force.
        if (priority >= 3) {
            _motionManager->SetReservePriority(priority);
        } else if (!_motionManager->ReserveMotion(priority)) {
            err = "motion rejected by higher active priority";
            return -6;
        }
        _motionManager->StartMotionPriority(it->second, false, priority);
        return 0;
    }

    int32_t set_expression(const char* expression_id, std::string& err) {
        if (_expressionManager == nullptr) {
            err = "expression manager not initialized";
            return -1;
        }
        auto it = expressions.find(expression_id);
        if (it == expressions.end() || it->second == nullptr) {
            err = std::string("expression not found: ") + expression_id;
            return -3;
        }
        _expressionManager->StartMotion(it->second, false);
        return 0;
    }

    void update_and_draw(float delta_seconds) {
        float dt = delta_seconds;
        if (!std::isfinite(dt) || dt < 0.0f) {
            dt = 0.0f;
        } else if (dt > 0.25f) {
            dt = 0.25f;
        }

        _model->LoadParameters();
        bool motion_updated = false;
        if (_motionManager != nullptr && !_motionManager->IsFinished()) {
            motion_updated = _motionManager->UpdateMotion(_model, dt);
        }
        _model->SaveParameters();

        if (auto_blink && !motion_updated && _eyeBlink != nullptr) {
            _eyeBlink->UpdateParameters(_model, dt);
        }

        if (_expressionManager != nullptr) {
            _expressionManager->UpdateMotion(_model, dt);
        }

        if (dragging_active && _dragManager != nullptr) {
            _dragManager->Update(dt);
            const float dx = _dragManager->GetX();
            const float dy = _dragManager->GetY();
            _model->AddParameterValue(id_angle_x, dx * 30.0f);
            _model->AddParameterValue(id_angle_y, dy * 30.0f);
            _model->AddParameterValue(id_angle_z, dx * dy * -30.0f);
            _model->AddParameterValue(id_body_angle_x, dx * 10.0f);
            _model->AddParameterValue(id_eye_ball_x, dx);
            _model->AddParameterValue(id_eye_ball_y, dy);
        }

        if (auto_breath && _breath != nullptr) {
            _breath->UpdateParameters(_model, dt);
        }

        // Apply caller parameter overrides after automatic effects and before physics so
        // gaze/head/mouth parameters drive hair/cloth physics cleanly.
        if (!param_overrides.empty()) {
            CubismIdManager* id_mgr = CubismFramework::GetIdManager();
            for (const auto& kv : param_overrides) {
                CubismIdHandle id = id_mgr->GetId(kv.first.c_str());
                _model->SetParameterValue(id, kv.second.value, kv.second.weight);
            }
        }

        if (_physics != nullptr) {
            _physics->Evaluate(_model, dt);
        }

        if (_pose != nullptr) {
            _pose->UpdateParameters(_model, dt);
        }

        _model->Update();

        // Uniform pixels per model unit with room for head tracking and
        // breathing. Resizing changes only the projection, never its subject.
        const float w = framing[2] - framing[0], h = framing[3] - framing[1];
        const float pixels = 0.88f * std::min(viewport_w / w, viewport_h / h);
        const float sx = 2 * pixels / viewport_w, sy = 2 * pixels / viewport_h;
        CubismMatrix44 projection;
        projection.Scale(sx, sy);
        projection.Translate(-(framing[0] + 0.5f*w) * sx, -(framing[1] + 0.5f*h) * sy);

        auto* renderer = GetRenderer<Rendering::CubismRenderer_OpenGLES2>();
        if (renderer != nullptr) {
            renderer->SetMvpMatrix(&projection);
            renderer->DrawModel();
        }
    }
};

extern "C" {

int32_t meapet_live2d_init(void) {
    try {
        clear_last_error();
        if (CubismFramework::IsInitialized()) {
            return 0;
        }
        g_cubism_option.LogFunction = cubism_log_callback;
        g_cubism_option.LoggingLevel = CubismFramework::Option::LogLevel_Warning;
        g_cubism_option.LoadFileFunction = load_file_bytes;
        g_cubism_option.ReleaseBytesFunction = release_file_bytes;

        if (!CubismFramework::IsStarted()) {
            if (!CubismFramework::StartUp(&g_allocator, &g_cubism_option)) {
                set_last_error("CubismFramework::StartUp failed");
                return -1;
            }
        }
        CubismFramework::Initialize();
        if (!CubismFramework::IsInitialized()) {
            set_last_error("CubismFramework::Initialize failed");
            return -2;
        }
        return 0;
    } catch (const std::exception& e) {
        set_last_error(std::string("meapet_live2d_init exception: ") + e.what());
        return -3;
    } catch (...) {
        set_last_error("meapet_live2d_init unknown C++ exception");
        return -3;
    }
}

void meapet_live2d_dispose(void) {
    try {
        if (g_gl_initialized) {
            Rendering::CubismRenderer::StaticRelease();
        }
        if (CubismFramework::IsInitialized()) {
            CubismFramework::Dispose();
        }
        if (CubismFramework::IsStarted()) {
            CubismFramework::CleanUp();
        }
        g_gl_initialized = false;
    } catch (...) {
        // Never unwind across C ABI.
    }
}

void meapet_live2d_set_load_trace(MeapetLoadTrace listener) {
    shader_pairs = 0;
    load_trace = listener;
}

int32_t meapet_live2d_gl_init(void) {
    try {
        clear_last_error();
        char err_buf[256] = "";
        int rc = meapet_gl_load_functions(err_buf, sizeof(err_buf));
        if (rc != 0) {
            set_last_error(err_buf[0] != '\0' ? err_buf : "OpenGL function loading failed");
            return rc;
        }
        g_gl_initialized = true;
        return 0;
    } catch (const std::exception& e) {
        set_last_error(std::string("meapet_live2d_gl_init exception: ") + e.what());
        return -3;
    } catch (...) {
        set_last_error("meapet_live2d_gl_init unknown C++ exception");
        return -3;
    }
}

MeapetLive2dModel* meapet_live2d_load(const char* model3_json_path) {
    try {
        clear_last_error();
        if (!CubismFramework::IsInitialized()) {
            set_last_error("CubismFramework is not initialized; call meapet_live2d_init first");
            return nullptr;
        }
        if (!g_gl_initialized) {
            set_last_error("OpenGL procs not initialized; call meapet_live2d_gl_init first");
            return nullptr;
        }
        if (model3_json_path == nullptr || model3_json_path[0] == '\0') {
            set_last_error("model3_json_path is null or empty");
            return nullptr;
        }

        std::unique_ptr<MeapetLive2dModel> model(new MeapetLive2dModel());
        std::string err;
        if (!model->load_from_json_path(model3_json_path, err)) {
            set_last_error(err);
            return nullptr;
        }
        return model.release();
    } catch (const std::exception& e) {
        set_last_error(std::string("meapet_live2d_load exception: ") + e.what());
        return nullptr;
    } catch (...) {
        set_last_error("meapet_live2d_load unknown C++ exception");
        return nullptr;
    }
}

void meapet_live2d_destroy(MeapetLive2dModel* model) {
    try {
        delete model;
    } catch (...) {
        // Never unwind across C ABI.
    }
}

int32_t meapet_live2d_get_framing(const MeapetLive2dModel* model, float* out_bounds) {
    if (!model || !out_bounds) return -1;
    std::copy_n(model->framing, 4, out_bounds);
    return 0;
}

int32_t meapet_live2d_get_canvas_pixels(
    const MeapetLive2dModel* model,
    float* out_width,
    float* out_height
) {
    try {
        if (model == nullptr || model->GetModel() == nullptr) {
            set_last_error("meapet_live2d_get_canvas_pixels: null model");
            return -1;
        }
        if (out_width != nullptr) {
            *out_width = model->GetModel()->GetCanvasWidthPixel();
        }
        if (out_height != nullptr) {
            *out_height = model->GetModel()->GetCanvasHeightPixel();
        }
        return 0;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -2;
    } catch (...) {
        set_last_error("meapet_live2d_get_canvas_pixels unknown C++ exception");
        return -2;
    }
}

int32_t meapet_live2d_resize(MeapetLive2dModel* model, uint32_t width, uint32_t height) {
    try {
        if (model == nullptr || model->GetModel() == nullptr) {
            set_last_error("meapet_live2d_resize: null model");
            return -1;
        }
        if (width == 0 || height == 0) {
            set_last_error("meapet_live2d_resize: width and height must be > 0");
            return -2;
        }
        model->resize(width, height);
        return 0;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -3;
    } catch (...) {
        set_last_error("meapet_live2d_resize unknown C++ exception");
        return -3;
    }
}

int32_t meapet_live2d_update_and_draw(MeapetLive2dModel* model, float delta_seconds) {
    try {
        if (model == nullptr || model->GetModel() == nullptr) {
            set_last_error("meapet_live2d_update_and_draw: null model");
            return -1;
        }
        model->update_and_draw(delta_seconds);
        return 0;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -2;
    } catch (...) {
        set_last_error("meapet_live2d_update_and_draw unknown C++ exception");
        return -2;
    }
}

int32_t meapet_live2d_set_param(
    MeapetLive2dModel* model,
    const char* param_id,
    float value,
    float weight
) {
    try {
        if (model == nullptr || model->GetModel() == nullptr) {
            set_last_error("meapet_live2d_set_param: null model");
            return -1;
        }
        if (param_id == nullptr || param_id[0] == '\0') {
            set_last_error("meapet_live2d_set_param: null or empty param_id");
            return -2;
        }
        if (weight <= 0.0f) {
            model->param_overrides.erase(param_id);
        } else {
            model->param_overrides[param_id] = ParamOverride{ value, weight };
        }
        return 0;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -3;
    } catch (...) {
        set_last_error("meapet_live2d_set_param unknown C++ exception");
        return -3;
    }
}

int32_t meapet_live2d_start_motion(
    MeapetLive2dModel* model,
    const char* group,
    int32_t index,
    int32_t priority
) {
    try {
        if (model == nullptr || model->GetModel() == nullptr || model->model_setting == nullptr) {
            set_last_error("meapet_live2d_start_motion: null model");
            return -1;
        }
        if (group == nullptr || group[0] == '\0') {
            set_last_error("meapet_live2d_start_motion: null or empty group");
            return -2;
        }
        std::string err;
        int32_t rc = model->start_motion(group, index, priority, err);
        if (rc != 0) {
            set_last_error(err);
        }
        return rc;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -7;
    } catch (...) {
        set_last_error("meapet_live2d_start_motion unknown C++ exception");
        return -7;
    }
}

int32_t meapet_live2d_set_expression(MeapetLive2dModel* model, const char* expression_id) {
    try {
        if (model == nullptr || model->GetModel() == nullptr) {
            set_last_error("meapet_live2d_set_expression: null model");
            return -1;
        }
        if (expression_id == nullptr || expression_id[0] == '\0') {
            set_last_error("meapet_live2d_set_expression: null or empty expression_id");
            return -2;
        }
        std::string err;
        int32_t rc = model->set_expression(expression_id, err);
        if (rc != 0) {
            set_last_error(err);
        }
        return rc;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -4;
    } catch (...) {
        set_last_error("meapet_live2d_set_expression unknown C++ exception");
        return -4;
    }
}

int32_t meapet_live2d_set_auto_blink(MeapetLive2dModel* model, int32_t enabled) {
    if (model == nullptr) {
        set_last_error("meapet_live2d_set_auto_blink: null model");
        return -1;
    }
    model->auto_blink = (enabled != 0);
    return 0;
}

int32_t meapet_live2d_set_auto_breath(MeapetLive2dModel* model, int32_t enabled) {
    if (model == nullptr) {
        set_last_error("meapet_live2d_set_auto_breath: null model");
        return -1;
    }
    model->auto_breath = (enabled != 0);
    return 0;
}

int32_t meapet_live2d_set_dragging(MeapetLive2dModel* model, float x, float y) {
    try {
        if (model == nullptr) {
            set_last_error("meapet_live2d_set_dragging: null model");
            return -1;
        }
        model->dragging_active = true;
        model->SetDragging(x, y);
        return 0;
    } catch (const std::exception& e) {
        set_last_error(e.what());
        return -2;
    } catch (...) {
        set_last_error("meapet_live2d_set_dragging unknown C++ exception");
        return -2;
    }
}

const char* meapet_live2d_get_last_error(void) {
    return g_last_error;
}

} // extern "C"
