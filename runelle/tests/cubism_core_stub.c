/* Standalone pure-C11 Live2D Cubism Core C ABI stub shared library for tests.
 * Compilable to .so (Linux), .dylib (macOS), and .dll (Windows/MSVC). */

#include <math.h>
#include <stdint.h>
#include <string.h>

#if defined(_WIN32)
#define CSM_EXPORT __declspec(dllexport)
#else
#define CSM_EXPORT __attribute__((visibility("default")))
#endif

#define CSM_STUB_VERSION 0x05000001U
#define CSM_STUB_LATEST_MOC_VERSION 5U
#define CSM_STUB_MOC_MAGIC0 'M'
#define CSM_STUB_MOC_MAGIC1 'O'
#define CSM_STUB_MOC_MAGIC2 'C'
#define CSM_STUB_MOC_MAGIC3 '3'
#define CSM_STUB_ALIGN_MOC 64U
#define CSM_STUB_ALIGN_MODEL 16U

#define CSM_STUB_PARAM_COUNT 5
#define CSM_STUB_DRAW_COUNT 4
#define CSM_STUB_VERTS_PER_DRAW 4
#define CSM_STUB_IDX_PER_DRAW 6

typedef struct {
    float X;
    float Y;
} csmVector2;

typedef struct {
    uint8_t magic[4];
    uint8_t version;
} StubMocHeader;

typedef struct {
    uint32_t magic;
    uint32_t moc_version;
    float param_values[CSM_STUB_PARAM_COUNT];
    const char *param_ids[CSM_STUB_PARAM_COUNT];
    const char *draw_ids[CSM_STUB_DRAW_COUNT];
    int draw_vcounts[CSM_STUB_DRAW_COUNT];
    int draw_icounts[CSM_STUB_DRAW_COUNT];
    int draw_orders[CSM_STUB_DRAW_COUNT];
    float draw_opacities[CSM_STUB_DRAW_COUNT];
    csmVector2 base_verts[CSM_STUB_DRAW_COUNT][CSM_STUB_VERTS_PER_DRAW];
    csmVector2 verts[CSM_STUB_DRAW_COUNT][CSM_STUB_VERTS_PER_DRAW];
    const csmVector2 *vert_ptrs[CSM_STUB_DRAW_COUNT];
    unsigned short indices[CSM_STUB_DRAW_COUNT][CSM_STUB_IDX_PER_DRAW];
    const unsigned short *index_ptrs[CSM_STUB_DRAW_COUNT];
} StubModel;

#define STUB_MODEL_MAGIC 0x534D4F44U

/* Forward declarations for strict prototype cleanliness. */
CSM_EXPORT uint32_t csmGetVersion(void);
CSM_EXPORT uint32_t csmGetLatestMocVersion(void);
CSM_EXPORT uint32_t csmGetMocVersion(const void *address, uint32_t size);
CSM_EXPORT int csmHasMocConsistency(void *address, uint32_t size);
CSM_EXPORT void *csmReviveMocInPlace(void *address, uint32_t size);
CSM_EXPORT uint32_t csmGetSizeofModel(const void *moc);
CSM_EXPORT void *csmInitializeModelInPlace(const void *moc, void *address, uint32_t size);
CSM_EXPORT void csmUpdateModel(void *model);
CSM_EXPORT int csmGetParameterCount(const void *model);
CSM_EXPORT const char **csmGetParameterIds(const void *model);
CSM_EXPORT float *csmGetParameterValues(void *model);
CSM_EXPORT int csmGetDrawableCount(const void *model);
CSM_EXPORT const char **csmGetDrawableIds(const void *model);
CSM_EXPORT const int *csmGetDrawableVertexCounts(const void *model);
CSM_EXPORT const csmVector2 **csmGetDrawableVertexPositions(const void *model);
CSM_EXPORT const int *csmGetDrawableIndexCounts(const void *model);
CSM_EXPORT const unsigned short **csmGetDrawableIndices(const void *model);
CSM_EXPORT const int *csmGetDrawableRenderOrders(const void *model);
CSM_EXPORT const float *csmGetDrawableOpacities(const void *model);

static float stub_clampf(float v, float lo, float hi) {
    if (!isfinite(v)) return lo;
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static int stub_moc_header_valid(const void *address, uint32_t size, uint32_t *out_ver) {
    if (!address || size < 64U) return 0;
    const uint8_t *b = (const uint8_t *)address;
    if (b[0] != CSM_STUB_MOC_MAGIC0 || b[1] != CSM_STUB_MOC_MAGIC1 ||
        b[2] != CSM_STUB_MOC_MAGIC2 || b[3] != CSM_STUB_MOC_MAGIC3) {
        return 0;
    }
    uint32_t ver = (uint32_t)b[4];
    if (ver == 0U || ver > CSM_STUB_LATEST_MOC_VERSION) return 0;
    if (out_ver) *out_ver = ver;
    return 1;
}

static void stub_set_quad(
    csmVector2 dst[CSM_STUB_VERTS_PER_DRAW], float x0, float y0, float x1, float y1
) {
    /* v0=top-left, v1=top-right, v2=bottom-right, v3=bottom-left */
    dst[0].X = x0; dst[0].Y = y1;
    dst[1].X = x1; dst[1].Y = y1;
    dst[2].X = x1; dst[2].Y = y0;
    dst[3].X = x0; dst[3].Y = y0;
}

CSM_EXPORT uint32_t csmGetVersion(void) {
    return CSM_STUB_VERSION;
}

CSM_EXPORT uint32_t csmGetLatestMocVersion(void) {
    return CSM_STUB_LATEST_MOC_VERSION;
}

CSM_EXPORT uint32_t csmGetMocVersion(const void *address, uint32_t size) {
    uint32_t ver = 0U;
    return stub_moc_header_valid(address, size, &ver) ? ver : 0U;
}

CSM_EXPORT int csmHasMocConsistency(void *address, uint32_t size) {
    if (!address || ((uintptr_t)address & (CSM_STUB_ALIGN_MOC - 1U)) != 0U) return 0;
    return stub_moc_header_valid(address, size, NULL) ? 1 : 0;
}

CSM_EXPORT void *csmReviveMocInPlace(void *address, uint32_t size) {
    if (!csmHasMocConsistency(address, size)) return NULL;
    return address;
}

CSM_EXPORT uint32_t csmGetSizeofModel(const void *moc) {
    if (!moc) return 0U;
    return (uint32_t)sizeof(StubModel);
}

CSM_EXPORT void *csmInitializeModelInPlace(const void *moc, void *address, uint32_t size) {
    if (!moc || !address) return NULL;
    if (((uintptr_t)address & (CSM_STUB_ALIGN_MODEL - 1U)) != 0U) return NULL;
    if (size < (uint32_t)sizeof(StubModel)) return NULL;

    uint32_t mv = 0U;
    if (!stub_moc_header_valid(moc, 64U, &mv)) return NULL;

    StubModel *m = (StubModel *)address;
    memset(m, 0, sizeof(*m));
    m->magic = STUB_MODEL_MAGIC;
    m->moc_version = mv;

    m->param_ids[0] = "ParamAngleX";
    m->param_ids[1] = "ParamAngleY";
    m->param_ids[2] = "ParamMouthOpenY";
    m->param_ids[3] = "ParamEyeLOpen";
    m->param_ids[4] = "ParamEyeROpen";
    m->param_values[0] = 0.0f;
    m->param_values[1] = 0.0f;
    m->param_values[2] = 0.0f;
    m->param_values[3] = 1.0f;
    m->param_values[4] = 1.0f;

    /* Deliberately ordered opposite to render_orders to verify painter sorting. */
    m->draw_ids[0] = "Mouth";
    m->draw_ids[1] = "EyeLeft";
    m->draw_ids[2] = "EyeRight";
    m->draw_ids[3] = "FaceBase";
    m->draw_orders[0] = 30;
    m->draw_orders[1] = 20;
    m->draw_orders[2] = 20;
    m->draw_orders[3] = 10;

    stub_set_quad(m->base_verts[0], -0.22f, -0.24f, 0.22f, -0.14f);  /* Mouth */
    stub_set_quad(m->base_verts[1], -0.34f, 0.02f, -0.14f, 0.22f);   /* EyeLeft */
    stub_set_quad(m->base_verts[2], 0.14f, 0.02f, 0.34f, 0.22f);     /* EyeRight */
    stub_set_quad(m->base_verts[3], -0.58f, -0.58f, 0.58f, 0.58f);   /* FaceBase */

    for (int d = 0; d < CSM_STUB_DRAW_COUNT; d++) {
        m->draw_vcounts[d] = CSM_STUB_VERTS_PER_DRAW;
        m->draw_icounts[d] = CSM_STUB_IDX_PER_DRAW;
        m->draw_opacities[d] = 1.0f;
        m->indices[d][0] = 0U;
        m->indices[d][1] = 1U;
        m->indices[d][2] = 2U;
        m->indices[d][3] = 0U;
        m->indices[d][4] = 2U;
        m->indices[d][5] = 3U;
        m->vert_ptrs[d] = m->verts[d];
        m->index_ptrs[d] = m->indices[d];
    }

    csmUpdateModel(m);
    return m;
}

CSM_EXPORT void csmUpdateModel(void *model) {
    if (!model) return;
    StubModel *m = (StubModel *)model;
    if (m->magic != STUB_MODEL_MAGIC) return;

    float ax = stub_clampf(m->param_values[0], -30.0f, 30.0f);
    float ay = stub_clampf(m->param_values[1], -30.0f, 30.0f);
    float mouth = stub_clampf(m->param_values[2], 0.0f, 1.0f);
    float eye_l = stub_clampf(m->param_values[3], 0.0f, 1.0f);
    float eye_r = stub_clampf(m->param_values[4], 0.0f, 1.0f);

    float theta = ax * 0.012f;
    float ct = cosf(theta);
    float st = sinf(theta);
    float dx = ax * 0.008f;
    float dy = ay * 0.008f;

    for (int d = 0; d < CSM_STUB_DRAW_COUNT; d++) {
        for (int v = 0; v < CSM_STUB_VERTS_PER_DRAW; v++) {
            float bx = m->base_verts[d][v].X;
            float by = m->base_verts[d][v].Y;
            if (d == 0) {
                /* ParamMouthOpenY lifts upper lip slightly and drops lower jaw vertices. */
                if (v == 0 || v == 1) {
                    by += mouth * 0.04f;
                } else {
                    by -= mouth * 0.24f;
                }
            } else if (d == 1 || d == 2) {
                float open = (d == 1) ? eye_l : eye_r;
                float cy = 0.12f;
                by = cy + (by - cy) * (0.15f + 0.85f * open);
            }
            m->verts[d][v].X = (bx * ct - by * st) + dx;
            m->verts[d][v].Y = (bx * st + by * ct) + dy;
        }
        m->draw_opacities[d] = 1.0f;
    }
}

CSM_EXPORT int csmGetParameterCount(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return 0;
    return CSM_STUB_PARAM_COUNT;
}

CSM_EXPORT const char **csmGetParameterIds(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return (const char **)((const StubModel *)model)->param_ids;
}

CSM_EXPORT float *csmGetParameterValues(void *model) {
    if (!model || ((StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return ((StubModel *)model)->param_values;
}

CSM_EXPORT int csmGetDrawableCount(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return 0;
    return CSM_STUB_DRAW_COUNT;
}

CSM_EXPORT const char **csmGetDrawableIds(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return (const char **)((const StubModel *)model)->draw_ids;
}

CSM_EXPORT const int *csmGetDrawableVertexCounts(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return ((const StubModel *)model)->draw_vcounts;
}

CSM_EXPORT const csmVector2 **csmGetDrawableVertexPositions(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return (const csmVector2 **)((const StubModel *)model)->vert_ptrs;
}

CSM_EXPORT const int *csmGetDrawableIndexCounts(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return ((const StubModel *)model)->draw_icounts;
}

CSM_EXPORT const unsigned short **csmGetDrawableIndices(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return (const unsigned short **)((const StubModel *)model)->index_ptrs;
}

CSM_EXPORT const int *csmGetDrawableRenderOrders(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return ((const StubModel *)model)->draw_orders;
}

CSM_EXPORT const float *csmGetDrawableOpacities(const void *model) {
    if (!model || ((const StubModel *)model)->magic != STUB_MODEL_MAGIC) return NULL;
    return ((const StubModel *)model)->draw_opacities;
}
