#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Opaque handle representing a loaded Live2D Cubism model and its OpenGL renderer.
typedef struct MeapetLive2dModel MeapetLive2dModel;

// Thread-local callback for the duration of one synchronous model load.
typedef void (*MeapetLoadTrace)(const char* stage);
void meapet_live2d_set_load_trace(MeapetLoadTrace listener);
int32_t meapet_live2d_init(void);
void meapet_live2d_dispose(void);
int32_t meapet_live2d_gl_init(void);

MeapetLive2dModel* meapet_live2d_load(const char* model3_json_path);
void meapet_live2d_destroy(MeapetLive2dModel* model);

/* Four floats in model units: left, bottom, right, top. */
int32_t meapet_live2d_get_framing(const MeapetLive2dModel* model, float* out_bounds);
int32_t meapet_live2d_get_canvas_pixels(
    const MeapetLive2dModel* model,
    float* out_width,
    float* out_height
);
int32_t meapet_live2d_resize(
    MeapetLive2dModel* model,
    uint32_t width,
    uint32_t height
);
int32_t meapet_live2d_update_and_draw(
    MeapetLive2dModel* model,
    float delta_seconds
);
int32_t meapet_live2d_set_param(
    MeapetLive2dModel* model,
    const char* param_id,
    float value,
    float weight
);
int32_t meapet_live2d_start_motion(
    MeapetLive2dModel* model,
    const char* group,
    int32_t index,
    int32_t priority
);
int32_t meapet_live2d_set_expression(
    MeapetLive2dModel* model,
    const char* expression_id
);
int32_t meapet_live2d_set_auto_blink(
    MeapetLive2dModel* model,
    int32_t enabled
);
int32_t meapet_live2d_set_auto_breath(
    MeapetLive2dModel* model,
    int32_t enabled
);
int32_t meapet_live2d_set_dragging(
    MeapetLive2dModel* model,
    float x,
    float y
);
const char* meapet_live2d_get_last_error(void);

#ifdef __cplusplus
}
#endif
