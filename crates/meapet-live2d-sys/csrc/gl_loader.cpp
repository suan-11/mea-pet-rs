#include <GL/glew.h>

#include <cstdio>

#ifndef _WIN32
#include <dlfcn.h>
#endif

extern "C" {

MEAPET_PFNGLACTIVETEXTUREPROC __meapet_glActiveTexture = nullptr;
MEAPET_PFNGLATTACHSHADERPROC __meapet_glAttachShader = nullptr;
MEAPET_PFNGLBINDBUFFERPROC __meapet_glBindBuffer = nullptr;
MEAPET_PFNGLBINDFRAMEBUFFERPROC __meapet_glBindFramebuffer = nullptr;
MEAPET_PFNGLBINDRENDERBUFFERPROC __meapet_glBindRenderbuffer = nullptr;
MEAPET_PFNGLBLENDFUNCSEPARATEPROC __meapet_glBlendFuncSeparate = nullptr;
MEAPET_PFNGLBLITFRAMEBUFFERPROC __meapet_glBlitFramebuffer = nullptr;
MEAPET_PFNGLCHECKFRAMEBUFFERSTATUSPROC __meapet_glCheckFramebufferStatus = nullptr;
MEAPET_PFNGLCOMPILESHADERPROC __meapet_glCompileShader = nullptr;
MEAPET_PFNGLCREATEPROGRAMPROC __meapet_glCreateProgram = nullptr;
MEAPET_PFNGLCREATESHADERPROC __meapet_glCreateShader = nullptr;
MEAPET_PFNGLDELETEFRAMEBUFFERSPROC __meapet_glDeleteFramebuffers = nullptr;
MEAPET_PFNGLDELETEPROGRAMPROC __meapet_glDeleteProgram = nullptr;
MEAPET_PFNGLDELETERENDERBUFFERSPROC __meapet_glDeleteRenderbuffers = nullptr;
MEAPET_PFNGLDELETESHADERPROC __meapet_glDeleteShader = nullptr;
MEAPET_PFNGLDETACHSHADERPROC __meapet_glDetachShader = nullptr;
MEAPET_PFNGLDISABLEVERTEXATTRIBARRAYPROC __meapet_glDisableVertexAttribArray = nullptr;
MEAPET_PFNGLENABLEVERTEXATTRIBARRAYPROC __meapet_glEnableVertexAttribArray = nullptr;
MEAPET_PFNGLFRAMEBUFFERRENDERBUFFERPROC __meapet_glFramebufferRenderbuffer = nullptr;
MEAPET_PFNGLFRAMEBUFFERTEXTURE2DPROC __meapet_glFramebufferTexture2D = nullptr;
MEAPET_PFNGLGENERATEMIPMAPPROC __meapet_glGenerateMipmap = nullptr;
MEAPET_PFNGLGENFRAMEBUFFERSPROC __meapet_glGenFramebuffers = nullptr;
MEAPET_PFNGLGENRENDERBUFFERSPROC __meapet_glGenRenderbuffers = nullptr;
MEAPET_PFNGLGETATTRIBLOCATIONPROC __meapet_glGetAttribLocation = nullptr;
MEAPET_PFNGLGETPROGRAMINFOLOGPROC __meapet_glGetProgramInfoLog = nullptr;
MEAPET_PFNGLGETPROGRAMIVPROC __meapet_glGetProgramiv = nullptr;
MEAPET_PFNGLGETSHADERINFOLOGPROC __meapet_glGetShaderInfoLog = nullptr;
MEAPET_PFNGLGETSHADERIVPROC __meapet_glGetShaderiv = nullptr;
MEAPET_PFNGLGETUNIFORMLOCATIONPROC __meapet_glGetUniformLocation = nullptr;
MEAPET_PFNGLGETVERTEXATTRIBIVPROC __meapet_glGetVertexAttribiv = nullptr;
MEAPET_PFNGLLINKPROGRAMPROC __meapet_glLinkProgram = nullptr;
MEAPET_PFNGLRENDERBUFFERSTORAGEPROC __meapet_glRenderbufferStorage = nullptr;
MEAPET_PFNGLSHADERSOURCEPROC __meapet_glShaderSource = nullptr;
MEAPET_PFNGLTEXTUREBARRIERPROC __meapet_glTextureBarrier = nullptr;
MEAPET_PFNGLUNIFORM1FPROC __meapet_glUniform1f = nullptr;
MEAPET_PFNGLUNIFORM1IPROC __meapet_glUniform1i = nullptr;
MEAPET_PFNGLUNIFORM4FPROC __meapet_glUniform4f = nullptr;
MEAPET_PFNGLUNIFORMMATRIX4FVPROC __meapet_glUniformMatrix4fv = nullptr;
MEAPET_PFNGLUSEPROGRAMPROC __meapet_glUseProgram = nullptr;
MEAPET_PFNGLVALIDATEPROGRAMPROC __meapet_glValidateProgram = nullptr;
MEAPET_PFNGLVERTEXATTRIBPOINTERPROC __meapet_glVertexAttribPointer = nullptr;

unsigned char __meapet_has_texture_barrier = 0;

} // extern "C"

namespace {

// Cubism's additive/multiplicative shader sets can alias the same program.
// Their release loop visits every slot. Delete each live GL object just once
// without consuming GL errors from the driver or modifying the SDK.
using IsProgramProc = GLboolean (APIENTRY *)(GLuint);
IsProgramProc is_program = nullptr;
MEAPET_PFNGLDELETEPROGRAMPROC delete_program = nullptr;

void APIENTRY delete_live_program(GLuint program) {
    if (program && is_program(program) == GL_TRUE) {
        delete_program(program);
    }
}

void* resolve_gl_proc(const char* name) {
#ifdef _WIN32
    PROC p = wglGetProcAddress(name);
    // WGL returns 0, 1, 2, 3, or -1 on missing extension proc.
    const uintptr_t bits = reinterpret_cast<uintptr_t>(p);
    if (bits != 0 && bits != 1 && bits != 2 && bits != 3 && bits != static_cast<uintptr_t>(-1)) {
        return reinterpret_cast<void*>(p);
    }
    static HMODULE opengl32 = GetModuleHandleA("opengl32.dll");
    if (opengl32 != nullptr) {
        return reinterpret_cast<void*>(GetProcAddress(opengl32, name));
    }
    return nullptr;
#else
    using GlxGetProcFn = void* (*)(const unsigned char*);
    using EglGetProcFn = void* (*)(const char*);
    static GlxGetProcFn glx_get_proc = nullptr;
    static EglGetProcFn egl_get_proc = nullptr;
    static bool looked_up = false;
    if (!looked_up) {
        looked_up = true;
        glx_get_proc = reinterpret_cast<GlxGetProcFn>(dlsym(RTLD_DEFAULT, "glXGetProcAddressARB"));
        if (!glx_get_proc) {
            glx_get_proc = reinterpret_cast<GlxGetProcFn>(dlsym(RTLD_DEFAULT, "glXGetProcAddress"));
        }
        egl_get_proc = reinterpret_cast<EglGetProcFn>(dlsym(RTLD_DEFAULT, "eglGetProcAddress"));
    }
    if (glx_get_proc) {
        if (void* p = glx_get_proc(reinterpret_cast<const unsigned char*>(name))) {
            return p;
        }
    }
    if (egl_get_proc) {
        if (void* p = egl_get_proc(name)) {
            return p;
        }
    }
    return dlsym(RTLD_DEFAULT, name);
#endif
}

template <typename Fn>
bool load_required(Fn& slot, const char* name, char* err_buf, size_t err_buf_len) {
    slot = reinterpret_cast<Fn>(resolve_gl_proc(name));
    if (slot == nullptr) {
        if (err_buf != nullptr && err_buf_len > 0) {
            std::snprintf(err_buf, err_buf_len, "missing required OpenGL procedure: %s", name);
        }
        return false;
    }
    return true;
}

} // namespace

extern "C" int meapet_gl_load_functions(char* err_buf, size_t err_buf_len) {
#ifdef _WIN32
    if (wglGetCurrentContext() == nullptr) {
        if (err_buf != nullptr && err_buf_len > 0) {
            std::snprintf(err_buf, err_buf_len, "no active WGL OpenGL context on current thread");
        }
        return -1;
    }
#endif

#define LOAD_REQ(fn) \
    do { \
        if (!load_required(__meapet_##fn, #fn, err_buf, err_buf_len)) { \
            return -2; \
        } \
    } while (0)

    LOAD_REQ(glActiveTexture);
    LOAD_REQ(glAttachShader);
    LOAD_REQ(glBindBuffer);
    LOAD_REQ(glBindFramebuffer);
    LOAD_REQ(glBindRenderbuffer);
    LOAD_REQ(glBlendFuncSeparate);
    LOAD_REQ(glBlitFramebuffer);
    LOAD_REQ(glCheckFramebufferStatus);
    LOAD_REQ(glCompileShader);
    LOAD_REQ(glCreateProgram);
    LOAD_REQ(glCreateShader);
    LOAD_REQ(glDeleteFramebuffers);
    if (!load_required(is_program, "glIsProgram", err_buf, err_buf_len) ||
        !load_required(delete_program, "glDeleteProgram", err_buf, err_buf_len)) {
        return -2;
    }
    __meapet_glDeleteProgram = delete_live_program;
    LOAD_REQ(glDeleteRenderbuffers);
    LOAD_REQ(glDeleteShader);
    LOAD_REQ(glDetachShader);
    LOAD_REQ(glDisableVertexAttribArray);
    LOAD_REQ(glEnableVertexAttribArray);
    LOAD_REQ(glFramebufferRenderbuffer);
    LOAD_REQ(glFramebufferTexture2D);
    LOAD_REQ(glGenerateMipmap);
    LOAD_REQ(glGenFramebuffers);
    LOAD_REQ(glGenRenderbuffers);
    LOAD_REQ(glGetAttribLocation);
    LOAD_REQ(glGetProgramInfoLog);
    LOAD_REQ(glGetProgramiv);
    LOAD_REQ(glGetShaderInfoLog);
    LOAD_REQ(glGetShaderiv);
    LOAD_REQ(glGetUniformLocation);
    LOAD_REQ(glGetVertexAttribiv);
    LOAD_REQ(glLinkProgram);
    LOAD_REQ(glRenderbufferStorage);
    LOAD_REQ(glShaderSource);
    LOAD_REQ(glUniform1f);
    LOAD_REQ(glUniform1i);
    LOAD_REQ(glUniform4f);
    LOAD_REQ(glUniformMatrix4fv);
    LOAD_REQ(glUseProgram);
    LOAD_REQ(glValidateProgram);
    LOAD_REQ(glVertexAttribPointer);

#undef LOAD_REQ

    // Optional OpenGL 4.5 / ARB_texture_barrier; Cubism falls back to glBlitFramebuffer when absent.
    __meapet_glTextureBarrier =
        reinterpret_cast<MEAPET_PFNGLTEXTUREBARRIERPROC>(resolve_gl_proc("glTextureBarrier"));
    __meapet_has_texture_barrier = (__meapet_glTextureBarrier != nullptr) ? 1 : 0;

    return 0;
}
