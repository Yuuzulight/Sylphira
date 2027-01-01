#if defined(_WIN32)
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <direct.h>
#include <fcntl.h>
#include <io.h>
#include <limits.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#else
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <math.h>
#include <netinet/in.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <dlfcn.h>
#if defined(__APPLE__)
#include <mach/mach.h>
#endif
#endif

/* ============================================================================
 * Sylphira Portable C11 Host Bridge, PNG/APNG/GIF/WebP VP8L Codecs,
 * Float/Verlet Math, Opt-In Cubism Core Probe & MToon Software Rasterizer
 *
 * Strictly obeys Runelle Stage-4 ABI:
 *   - Interoperates via public r4_alloc/r4_free/r4_len/r4_get8/r4_set8/r4_get32/r4_set32
 *   - Every exported syl_* symbol takes <= 8 int32_t params and returns int32_t
 *   - Zero compiler warnings under -std=c11 -O2 -Wall -Wextra -Werror
 *   - Portable across Linux x64/ARM64, macOS ARM64/x64, and Windows x64
 *   - Compiling with -DSYLPHIRA_FFI_STANDALONE emits libsylphira.a (sylphira.h C ABI,
 *     zero main, zero r4_* symbols)
 * ============================================================================
 */

#define SYL_MAX_JSON_BYTES 8192U
#define SYL_MAX_SCENES 16
#define SYL_MAX_L2D_SCENES 16
#define SYL_MAX_TEX_DIM 4096U
#define SYL_MAX_TEX_BYTES (64U * 1024U * 1024U)
#define SYL_PI_F 3.14159265358979323846f

/* --- Pure C11 Shared Helpers (Zero r4_* or libm Dependencies) --- */

#ifndef SYLPHIRA_FFI_STANDALONE
static int sh_ascii_lower(int c) {
    return (c >= 'A' && c <= 'Z') ? (c + 32) : c;
}

static int sh_streq_ci(const char *a, const char *b) {
    if (!a || !b) return 0;
    while (*a && *b) {
        if (sh_ascii_lower((unsigned char)*a) != sh_ascii_lower((unsigned char)*b)) return 0;
        a++;
        b++;
    }
    return (*a == '\0' && *b == '\0') ? 1 : 0;
}

static const char *sh_basename_cstr(const char *p) {
    if (!p) return "";
    const char *last = p;
    for (const char *s = p; *s; s++) {
        if (*s == '/' || *s == '\\') last = s + 1;
    }
    return last;
}
#endif

#ifdef SYLPHIRA_FFI_STANDALONE
static int sh_is_valid_utf8(const char *s) {
    if (!s) return 0;
    const unsigned char *p = (const unsigned char *)s;
    while (*p) {
        unsigned char c = *p;
        if (c < 0x80U) {
            p++;
        } else if (c >= 0xC2U && c <= 0xDFU) {
            if ((p[1] & 0xC0U) != 0x80U) return 0;
            p += 2;
        } else if (c >= 0xE0U && c <= 0xEFU) {
            unsigned char c1 = p[1], c2 = p[2];
            if ((c1 & 0xC0U) != 0x80U || (c2 & 0xC0U) != 0x80U) return 0;
            if (c == 0xE0U && c1 < 0xA0U) return 0; /* overlong */
            if (c == 0xEDU && c1 >= 0xA0U) return 0; /* surrogate */
            p += 3;
        } else if (c >= 0xF0U && c <= 0xF4U) {
            unsigned char c1 = p[1], c2 = p[2], c3 = p[3];
            if ((c1 & 0xC0U) != 0x80U || (c2 & 0xC0U) != 0x80U || (c3 & 0xC0U) != 0x80U) return 0;
            if (c == 0xF0U && c1 < 0x90U) return 0; /* overlong */
            if (c == 0xF4U && c1 >= 0x90U) return 0; /* > U+10FFFF */
            p += 4;
        } else {
            return 0;
        }
    }
    return 1;
}
#endif

#ifndef SYLPHIRA_FFI_STANDALONE
static int sh_is_abs_local_cstr(const char *p) {
    if (!p || !p[0]) return 0;
#if defined(_WIN32)
    if (((p[0] >= 'A' && p[0] <= 'Z') || (p[0] >= 'a' && p[0] <= 'z')) &&
        p[1] == ':' && (p[2] == '\\' || p[2] == '/')) {
        return 1;
    }
    if (strncmp(p, "\\\\?\\", 4) == 0 &&
        ((p[4] >= 'A' && p[4] <= 'Z') || (p[4] >= 'a' && p[4] <= 'z')) &&
        p[5] == ':' && p[6] == '\\') {
        return 1;
    }
    return 0;
#else
    return p[0] == '/';
#endif
}

static char *sh_path_canonical_cstr(const char *p) {
    if (!p || !sh_is_abs_local_cstr(p)) return NULL;
#if defined(_WIN32)
    char resolved[MAX_PATH * 4];
    DWORD n = GetFullPathNameA(p, (DWORD)sizeof(resolved), resolved, NULL);
    if (n == 0 || n >= sizeof(resolved) || !sh_is_abs_local_cstr(resolved)) return NULL;
    DWORD attr = GetFileAttributesA(resolved);
    if (attr == INVALID_FILE_ATTRIBUTES) return NULL;
    size_t len = strlen(resolved);
    char *out = (char *)malloc(len + 1U);
    if (!out) return NULL;
    memcpy(out, resolved, len + 1U);
    return out;
#else
    char *resolved = realpath(p, NULL);
    if (!resolved) return NULL;
    if (!sh_is_abs_local_cstr(resolved)) {
        free(resolved);
        return NULL;
    }
    return resolved;
#endif
}
#endif

static int sh_path_is_file_cstr(const char *p) {
    if (!p) return 0;
#if defined(_WIN32)
    struct _stat st;
    return (_stat(p, &st) == 0 && (st.st_mode & _S_IFREG) != 0) ? 1 : 0;
#else
    struct stat st;
    return (lstat(p, &st) == 0 && S_ISREG(st.st_mode)) ? 1 : 0;
#endif
}

#ifdef SYLPHIRA_FFI_STANDALONE
static int sh_path_is_dir_cstr(const char *p) {
    if (!p) return 0;
#if defined(_WIN32)
    struct _stat st;
    return (_stat(p, &st) == 0 && (st.st_mode & _S_IFDIR) != 0) ? 1 : 0;
#else
    struct stat st;
    return (stat(p, &st) == 0 && S_ISDIR(st.st_mode)) ? 1 : 0;
#endif
}
#endif

static uint8_t *sh_read_file_all_cstr(const char *p, size_t max_bytes, size_t *out_len) {
    if (!p || !out_len) return NULL;
    *out_len = 0U;
    FILE *fp = fopen(p, "rb");
    if (!fp) return NULL;
    if (fseek(fp, 0, SEEK_END) != 0) {
        fclose(fp);
        return NULL;
    }
    long fsz = ftell(fp);
    if (fsz < 0 || (uint64_t)fsz > (uint64_t)max_bytes) {
        fclose(fp);
        return NULL;
    }
    if (fseek(fp, 0, SEEK_SET) != 0) {
        fclose(fp);
        return NULL;
    }
    size_t n = (size_t)fsz;
    uint8_t *buf = (uint8_t *)malloc(n > 0U ? n : 1U);
    if (!buf) {
        fclose(fp);
        return NULL;
    }
    size_t got = (n > 0U) ? fread(buf, 1U, n, fp) : 0U;
    fclose(fp);
    if (got != n) {
        free(buf);
        return NULL;
    }
    *out_len = n;
    return buf;
}

#ifndef SYLPHIRA_FFI_STANDALONE
#define SH_CSM_ALIGN_MOC 64U
#define SH_CSM_ALIGN_MODEL 16U
#define SH_CSM_MAX_MOC_BYTES (64U * 1024U * 1024U)
#define SH_CSM_MAX_MODEL_BYTES (512U * 1024U * 1024U)
#define SH_CSM_MAX_PARAMS 4096
#define SH_CSM_MAX_DRAWABLES 16384
#define SH_CSM_MAX_VERTS_PER_DRAW 65536
#define SH_CSM_MAX_INDICES_PER_DRAW 196608

typedef struct {
    float X;
    float Y;
} ShCsmVector2;

typedef uint32_t (*ShCsmGetVersionFn)(void);
typedef uint32_t (*ShCsmGetLatestMocVersionFn)(void);
typedef uint32_t (*ShCsmGetMocVersionFn)(const void *address, uint32_t size);
typedef int (*ShCsmHasMocConsistencyFn)(void *address, uint32_t size);
typedef void *(*ShCsmReviveMocInPlaceFn)(void *address, uint32_t size);
typedef uint32_t (*ShCsmGetSizeofModelFn)(const void *moc);
typedef void *(*ShCsmInitializeModelInPlaceFn)(const void *moc, void *address, uint32_t size);
typedef void (*ShCsmUpdateModelFn)(void *model);
typedef int (*ShCsmGetCountFn)(const void *model);
typedef const char **(*ShCsmGetIdsFn)(const void *model);
typedef float *(*ShCsmGetParameterValuesFn)(void *model);
typedef const int *(*ShCsmGetIntArrayFn)(const void *model);
typedef const ShCsmVector2 **(*ShCsmGetVertexPositionsFn)(const void *model);
typedef const unsigned short **(*ShCsmGetIndicesFn)(const void *model);
typedef const float *(*ShCsmGetFloatArrayFn)(const void *model);

#if defined(_WIN32)
typedef HMODULE ShCsmLibHandle;
#else
typedef void *ShCsmLibHandle;
#endif

typedef struct {
    ShCsmLibHandle lib;
    int loaded;
    int model_ready;
    uint32_t version;
    uint32_t latest_moc_version;
    uint32_t moc_version;

    ShCsmGetVersionFn get_version;
    ShCsmGetLatestMocVersionFn get_latest_moc_version;
    ShCsmGetMocVersionFn get_moc_version;
    ShCsmHasMocConsistencyFn has_moc_consistency;
    ShCsmReviveMocInPlaceFn revive_moc_in_place;
    ShCsmGetSizeofModelFn get_sizeof_model;
    ShCsmInitializeModelInPlaceFn initialize_model_in_place;
    ShCsmUpdateModelFn update_model;
    ShCsmGetCountFn get_parameter_count;
    ShCsmGetIdsFn get_parameter_ids;
    ShCsmGetParameterValuesFn get_parameter_values;
    ShCsmGetCountFn get_drawable_count;
    ShCsmGetIdsFn get_drawable_ids;
    ShCsmGetIntArrayFn get_drawable_vertex_counts;
    ShCsmGetVertexPositionsFn get_drawable_vertex_positions;
    ShCsmGetIntArrayFn get_drawable_index_counts;
    ShCsmGetIndicesFn get_drawable_indices;
    ShCsmGetIntArrayFn get_drawable_render_orders;
    ShCsmGetFloatArrayFn get_drawable_opacities;

    void *moc_buf;
    uint32_t moc_size;
    void *moc;
    void *model_buf;
    uint32_t model_size;
    void *model;
} ShCubismCore;

static void *sh_csm_aligned_alloc(size_t align, size_t size) {
    if (align < sizeof(void *) || (align & (align - 1U)) != 0U) return NULL;
    if (size == 0U) size = 1U;
    if (size > SIZE_MAX - align - sizeof(void *)) return NULL;
    void *raw = calloc(1U, size + align + sizeof(void *));
    if (!raw) return NULL;
    uintptr_t base = (uintptr_t)raw + sizeof(void *);
    uintptr_t aligned = (base + (align - 1U)) & ~(uintptr_t)(align - 1U);
    ((void **)aligned)[-1] = raw;
    return (void *)aligned;
}

static void sh_csm_aligned_free(void *ptr) {
    if (!ptr) return;
    free(((void **)ptr)[-1]);
}

/* Strict basename allowlist:
 *   liblive2dcubismcore.so, liblive2dcubismcore.dylib,
 *   live2dcubismcore.dll, Live2DCubismCore.dll
 * Case-insensitive matching preserves libLive2DCubismCore.so and Live2DCubismCore.dll. */
static int sh_cubism_core_name_ok(const char *path) {
    const char *base = sh_basename_cstr(path);
    return sh_streq_ci(base, "liblive2dcubismcore.so") ||
           sh_streq_ci(base, "liblive2dcubismcore.dylib") ||
           sh_streq_ci(base, "live2dcubismcore.dll") ||
           strcmp(base, "Live2DCubismCore.dll") == 0;
}

static char *sh_cubism_validate_cfg(const char *req_core_path) {
    const char *cfg_raw = getenv("SYLPHIRA_CUBISM_CORE_PATH");
    if (!cfg_raw || !cfg_raw[0]) return NULL;
    if (!sh_cubism_core_name_ok(cfg_raw)) return NULL;
    char *cfg = sh_path_canonical_cstr(cfg_raw);
    if (!cfg || !sh_path_is_file_cstr(cfg) || !sh_cubism_core_name_ok(cfg)) {
        free(cfg);
        return NULL;
    }
    if (req_core_path && req_core_path[0]) {
        char *req_canon = sh_path_canonical_cstr(req_core_path);
        int matched = (req_canon && strcmp(req_canon, cfg) == 0);
        free(req_canon);
        if (!matched) {
            free(cfg);
            return NULL;
        }
    }
    return cfg;
}

static ShCsmLibHandle sh_csm_dlopen(const char *path) {
#if defined(_WIN32)
    return LoadLibraryA(path);
#else
    return dlopen(path, RTLD_LAZY | RTLD_LOCAL);
#endif
}

static void sh_csm_dlclose(ShCsmLibHandle lib) {
    if (!lib) return;
#if defined(_WIN32)
    FreeLibrary(lib);
#else
    (void)dlclose(lib);
#endif
}

static int sh_csm_sym(ShCsmLibHandle lib, const char *name, void *out_fn_ptr, size_t fn_size) {
    if (!lib || !name || !out_fn_ptr) return 0;
#if defined(_WIN32)
    FARPROC p = GetProcAddress(lib, name);
    if (!p || sizeof(p) != fn_size) return 0;
    memcpy(out_fn_ptr, &p, fn_size);
    return 1;
#else
    void *p = dlsym(lib, name);
    if (!p || sizeof(p) != fn_size) return 0;
    memcpy(out_fn_ptr, &p, fn_size);
    return 1;
#endif
}

static void sh_cubism_unload_model(ShCubismCore *c) {
    if (!c) return;
    sh_csm_aligned_free(c->model_buf);
    c->model_buf = NULL;
    c->model_size = 0U;
    c->model = NULL;
    sh_csm_aligned_free(c->moc_buf);
    c->moc_buf = NULL;
    c->moc_size = 0U;
    c->moc = NULL;
    c->moc_version = 0U;
    c->model_ready = 0;
}

static void sh_cubism_unload(ShCubismCore *c) {
    if (!c) return;
    sh_cubism_unload_model(c);
    sh_csm_dlclose(c->lib);
    memset(c, 0, sizeof(*c));
}

static int sh_cubism_resolve_all(ShCsmLibHandle lib, ShCubismCore *c) {
    if (!lib || !c) return 0;
    memset(c, 0, sizeof(*c));
    c->lib = lib;
    int ok = 1;
    ok = ok && sh_csm_sym(lib, "csmGetVersion", &c->get_version, sizeof(c->get_version));
    ok = ok && sh_csm_sym(lib, "csmGetLatestMocVersion", &c->get_latest_moc_version, sizeof(c->get_latest_moc_version));
    ok = ok && sh_csm_sym(lib, "csmGetMocVersion", &c->get_moc_version, sizeof(c->get_moc_version));
    ok = ok && sh_csm_sym(lib, "csmHasMocConsistency", &c->has_moc_consistency, sizeof(c->has_moc_consistency));
    ok = ok && sh_csm_sym(lib, "csmReviveMocInPlace", &c->revive_moc_in_place, sizeof(c->revive_moc_in_place));
    ok = ok && sh_csm_sym(lib, "csmGetSizeofModel", &c->get_sizeof_model, sizeof(c->get_sizeof_model));
    ok = ok && sh_csm_sym(lib, "csmInitializeModelInPlace", &c->initialize_model_in_place, sizeof(c->initialize_model_in_place));
    ok = ok && sh_csm_sym(lib, "csmUpdateModel", &c->update_model, sizeof(c->update_model));
    ok = ok && sh_csm_sym(lib, "csmGetParameterCount", &c->get_parameter_count, sizeof(c->get_parameter_count));
    ok = ok && sh_csm_sym(lib, "csmGetParameterIds", &c->get_parameter_ids, sizeof(c->get_parameter_ids));
    ok = ok && sh_csm_sym(lib, "csmGetParameterValues", &c->get_parameter_values, sizeof(c->get_parameter_values));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableCount", &c->get_drawable_count, sizeof(c->get_drawable_count));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableIds", &c->get_drawable_ids, sizeof(c->get_drawable_ids));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableVertexCounts", &c->get_drawable_vertex_counts, sizeof(c->get_drawable_vertex_counts));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableVertexPositions", &c->get_drawable_vertex_positions, sizeof(c->get_drawable_vertex_positions));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableIndexCounts", &c->get_drawable_index_counts, sizeof(c->get_drawable_index_counts));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableIndices", &c->get_drawable_indices, sizeof(c->get_drawable_indices));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableRenderOrders", &c->get_drawable_render_orders, sizeof(c->get_drawable_render_orders));
    ok = ok && sh_csm_sym(lib, "csmGetDrawableOpacities", &c->get_drawable_opacities, sizeof(c->get_drawable_opacities));
    if (!ok) {
        c->lib = NULL;
        memset(c, 0, sizeof(*c));
        return 0;
    }
    c->version = c->get_version();
    c->latest_moc_version = c->get_latest_moc_version();
    if (c->version == 0U || c->latest_moc_version == 0U) {
        c->lib = NULL;
        memset(c, 0, sizeof(*c));
        return 0;
    }
    c->loaded = 1;
    return 1;
}

static int sh_cubism_init_model(ShCubismCore *c, const char *moc_path) {
    if (!c || !c->loaded || !moc_path || !moc_path[0]) return 0;
    sh_cubism_unload_model(c);
    if (!sh_path_is_file_cstr(moc_path)) return 0;
    size_t moc_len = 0U;
    uint8_t *raw = sh_read_file_all_cstr(moc_path, SH_CSM_MAX_MOC_BYTES, &moc_len);
    if (!raw || moc_len < 64U || moc_len > (size_t)UINT32_MAX || memcmp(raw, "MOC3", 4U) != 0) {
        free(raw);
        return 0;
    }
    void *moc_buf = sh_csm_aligned_alloc(SH_CSM_ALIGN_MOC, moc_len);
    if (!moc_buf) {
        free(raw);
        return 0;
    }
    memcpy(moc_buf, raw, moc_len);
    free(raw);
    uint32_t moc_sz = (uint32_t)moc_len;
    c->moc_buf = moc_buf;
    c->moc_size = moc_sz;

    uint32_t mv = c->get_moc_version(moc_buf, moc_sz);
    if (mv == 0U || mv > c->latest_moc_version) {
        sh_cubism_unload_model(c);
        return 0;
    }
    if (c->has_moc_consistency(moc_buf, moc_sz) != 1) {
        sh_cubism_unload_model(c);
        return 0;
    }
    void *moc = c->revive_moc_in_place(moc_buf, moc_sz);
    if (!moc) {
        sh_cubism_unload_model(c);
        return 0;
    }
    c->moc = moc;
    c->moc_version = mv;

    uint32_t msz = c->get_sizeof_model(moc);
    if (msz == 0U || msz > SH_CSM_MAX_MODEL_BYTES) {
        sh_cubism_unload_model(c);
        return 0;
    }
    void *model_buf = sh_csm_aligned_alloc(SH_CSM_ALIGN_MODEL, (size_t)msz);
    if (!model_buf) {
        sh_cubism_unload_model(c);
        return 0;
    }
    c->model_buf = model_buf;
    c->model_size = msz;
    void *model = c->initialize_model_in_place(moc, model_buf, msz);
    if (!model) {
        sh_cubism_unload_model(c);
        return 0;
    }
    c->model = model;
    c->update_model(model);

    int pcnt = c->get_parameter_count(model);
    int dcnt = c->get_drawable_count(model);
    if (pcnt < 0 || pcnt > SH_CSM_MAX_PARAMS || dcnt < 0 || dcnt > SH_CSM_MAX_DRAWABLES) {
        sh_cubism_unload_model(c);
        return 0;
    }
    if (pcnt > 0 && (!c->get_parameter_ids(model) || !c->get_parameter_values(model))) {
        sh_cubism_unload_model(c);
        return 0;
    }
    if (dcnt > 0 && (!c->get_drawable_ids(model) || !c->get_drawable_vertex_counts(model) ||
                     !c->get_drawable_vertex_positions(model) || !c->get_drawable_index_counts(model) ||
                     !c->get_drawable_indices(model) || !c->get_drawable_render_orders(model) ||
                     !c->get_drawable_opacities(model))) {
        sh_cubism_unload_model(c);
        return 0;
    }
    c->model_ready = 1;
    return 1;
}

static int sh_cubism_set_param(ShCubismCore *c, const char *id, float value) {
    if (!c || !c->model_ready || !c->model || !id || !id[0]) return 0;
    if (!isfinite(value)) return 0;
    int pcnt = c->get_parameter_count(c->model);
    if (pcnt <= 0 || pcnt > SH_CSM_MAX_PARAMS) return 0;
    const char **ids = c->get_parameter_ids(c->model);
    float *vals = c->get_parameter_values(c->model);
    if (!ids || !vals) return 0;
    for (int i = 0; i < pcnt; i++) {
        if (ids[i] && strcmp(ids[i], id) == 0) {
            vals[i] = value;
            return 1;
        }
    }
    return 0;
}

static void sh_cubism_apply_pose(
    ShCubismCore *c, float ax, float ay, float az, float mopen, float eopen, float breath
) {
    if (!c || !c->model_ready || !c->model) return;
    (void)sh_cubism_set_param(c, "ParamAngleX", ax);
    (void)sh_cubism_set_param(c, "ParamAngleY", ay);
    (void)sh_cubism_set_param(c, "ParamAngleZ", az);
    (void)sh_cubism_set_param(c, "ParamMouthOpenY", mopen);
    (void)sh_cubism_set_param(c, "ParamEyeLOpen", eopen);
    (void)sh_cubism_set_param(c, "ParamEyeROpen", eopen);
    (void)sh_cubism_set_param(c, "ParamBreath", breath);
    c->update_model(c->model);
}

/* Strictly gated on validated SYLPHIRA_CUBISM_CORE_PATH; never auto-loads untrusted binaries.
 * Returns: 2 if full 19-symbol ABI resolved, 1 if csmGetVersion found, 0 if unloadable/missing, -1 if rejected. */
static int sh_cubism_probe_cstr(
    const char *req_core_path, uint32_t *out_ver, uint32_t *out_moc_ver, int *out_full_abi
) {
    if (out_ver) *out_ver = 0U;
    if (out_moc_ver) *out_moc_ver = 0U;
    if (out_full_abi) *out_full_abi = 0;
    char *cfg = sh_cubism_validate_cfg(req_core_path);
    if (!cfg) return -1;
    ShCsmLibHandle mod = sh_csm_dlopen(cfg);
    free(cfg);
    if (!mod) return 0;

    ShCubismCore full;
    if (sh_cubism_resolve_all(mod, &full)) {
        if (out_ver) *out_ver = full.version;
        if (out_moc_ver) *out_moc_ver = full.latest_moc_version;
        if (out_full_abi) *out_full_abi = 1;
        sh_csm_dlclose(mod);
        return 2;
    }

    int rc = 0;
    ShCsmGetVersionFn fn_ver = NULL;
    ShCsmGetLatestMocVersionFn fn_moc = NULL;
    if (sh_csm_sym(mod, "csmGetVersion", &fn_ver, sizeof(fn_ver))) {
        if (out_ver) *out_ver = fn_ver();
        rc = 1;
    }
    if (sh_csm_sym(mod, "csmGetLatestMocVersion", &fn_moc, sizeof(fn_moc))) {
        if (out_moc_ver) *out_moc_ver = fn_moc();
    }
    sh_csm_dlclose(mod);
    return rc;
}

extern int32_t r4_alloc(int32_t bytes);
extern int32_t r4_free(int32_t h);
extern int32_t r4_len(int32_t h);
extern int32_t r4_get8(int32_t h, int32_t idx);
extern int32_t r4_set8(int32_t h, int32_t idx, int32_t v);
extern int32_t r4_get32(int32_t h, int32_t idx);
extern int32_t r4_set32(int32_t h, int32_t idx, int32_t v);

static int32_t g_syl_live_scenes = 0;

int32_t syl_live_allocs(void) {
    return g_syl_live_scenes;
}

/* --- IEEE-754 Bit Casting Helpers --- */

static float sh_u2f(uint32_t u) {
    float f;
    memcpy(&f, &u, sizeof(f));
    return f;
}

static uint32_t sh_f2u(float f) {
    uint32_t u;
    memcpy(&u, &f, sizeof(u));
    return u;
}

static int32_t sh_f2i(float f) {
    return (int32_t)sh_f2u(f);
}

static float sh_i2f(int32_t v) {
    return sh_u2f((uint32_t)v);
}

static float sh_clampf(float v, float lo, float hi) {
    if (!isfinite(v)) return lo;
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static float sh_finite_or(float v, float defv) {
    return isfinite(v) ? v : defv;
}

/* --- Managed Handle Helpers --- */

static char *sh_dup_cstr(int32_t h, size_t *out_len) {
    if (h <= 0) return NULL;
    int32_t n = r4_len(h);
    if (n < 0) return NULL;
    size_t un = (size_t)n;
    char *buf = (char *)malloc(un + 1U);
    if (!buf) return NULL;
    for (size_t i = 0; i < un; i++) {
        uint8_t b = (uint8_t)(r4_get8(h, (int32_t)i) & 0xFF);
        if (b == 0) {
            free(buf);
            return NULL;
        }
        buf[i] = (char)b;
    }
    buf[un] = '\0';
    if (out_len) *out_len = un;
    return buf;
}

static void sh_read_bytes(int32_t h, uint8_t *dst, size_t len) {
    size_t words = len / 4U;
    for (size_t i = 0; i < words; i++) {
        uint32_t w = (uint32_t)r4_get32(h, (int32_t)i);
        memcpy(dst + i * 4U, &w, 4U);
    }
    for (size_t i = words * 4U; i < len; i++) {
        dst[i] = (uint8_t)(r4_get8(h, (int32_t)i) & 0xFF);
    }
}

static void sh_write_bytes(int32_t h, const uint8_t *src, size_t len) {
    size_t words = len / 4U;
    for (size_t i = 0; i < words; i++) {
        uint32_t w;
        memcpy(&w, src + i * 4U, 4U);
        (void)r4_set32(h, (int32_t)i, (int32_t)w);
    }
    for (size_t i = words * 4U; i < len; i++) {
        (void)r4_set8(h, (int32_t)i, (int32_t)src[i]);
    }
}

static uint8_t *sh_dup_bytes(int32_t h, size_t *out_len) {
    if (h <= 0) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    int32_t n = r4_len(h);
    if (n <= 0) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    size_t un = (size_t)n;
    uint8_t *buf = (uint8_t *)malloc(un);
    if (!buf) return NULL;
    sh_read_bytes(h, buf, un);
    if (out_len) *out_len = un;
    return buf;
}

static int32_t sh_make_handle(const uint8_t *data, size_t len) {
    if (len > (size_t)INT32_MAX) return -1;
    int32_t h = r4_alloc((int32_t)len);
    if (len > 0 && data) {
        sh_write_bytes(h, data, len);
    }
    return h;
}

static int32_t sh_make_cstr_handle(const char *s) {
    if (!s) return 0;
    return sh_make_handle((const uint8_t *)s, strlen(s));
}

/* --- Monotonic Clock & Sleep --- */

static uint64_t g_sh_base_us = 0;
static int g_sh_clock_init = 0;

static uint64_t sh_now_us_raw(void) {
#if defined(_WIN32)
    static LARGE_INTEGER freq;
    static int init_qpc = 0;
    if (!init_qpc) {
        QueryPerformanceFrequency(&freq);
        init_qpc = 1;
    }
    LARGE_INTEGER cnt;
    QueryPerformanceCounter(&cnt);
    if (freq.QuadPart <= 0) return (uint64_t)GetTickCount64() * 1000ULL;
    return (uint64_t)((double)cnt.QuadPart * 1000000.0 / (double)freq.QuadPart);
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)(ts.tv_nsec / 1000L);
#endif
}

int32_t syl_clock_us(void) {
    uint64_t now = sh_now_us_raw();
    if (!g_sh_clock_init) {
        g_sh_base_us = now;
        g_sh_clock_init = 1;
    }
    return (int32_t)((now - g_sh_base_us) & 0x7FFFFFFFULL);
}

int32_t syl_clock_ms(void) {
    uint64_t now = sh_now_us_raw();
    if (!g_sh_clock_init) {
        g_sh_base_us = now;
        g_sh_clock_init = 1;
    }
    return (int32_t)(((now - g_sh_base_us) / 1000ULL) & 0x7FFFFFFFULL);
}

int32_t syl_sleep_ms(int32_t ms) {
    if (ms <= 0) return 0;
#if defined(_WIN32)
    Sleep((DWORD)ms);
#else
    struct timespec req;
    req.tv_sec = (time_t)(ms / 1000);
    req.tv_nsec = (long)((ms % 1000) * 1000000L);
    while (nanosleep(&req, &req) == -1 && errno == EINTR) {}
#endif
    return 0;
}

/* --- Binary Stdio Embed Protocol Framing (Zero Stray Bytes!) --- */

static int g_sh_stdio_bin = 0;

static void sh_ensure_binary_stdio(void) {
    if (g_sh_stdio_bin) return;
#if defined(_WIN32)
    (void)_setmode(_fileno(stdin), _O_BINARY);
    (void)_setmode(_fileno(stdout), _O_BINARY);
#endif
    g_sh_stdio_bin = 1;
}

static int sh_read_exact_fd(uint8_t *dst, size_t n, int *out_eof_at_start) {
    size_t got = 0;
    if (out_eof_at_start) *out_eof_at_start = 0;
    while (got < n) {
#if defined(_WIN32)
        int r = _read(_fileno(stdin), dst + got, (unsigned int)(n - got));
        if (r == 0) {
            if (got == 0 && out_eof_at_start) *out_eof_at_start = 1;
            return -1;
        }
        if (r < 0) return -1;
        got += (size_t)r;
#else
        ssize_t r = read(STDIN_FILENO, dst + got, n - got);
        if (r == 0) {
            if (got == 0 && out_eof_at_start) *out_eof_at_start = 1;
            return -1;
        }
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        got += (size_t)r;
#endif
    }
    return 0;
}

static int sh_write_all_fd(int is_stderr, const uint8_t *src, size_t n) {
    size_t sent = 0;
    while (sent < n) {
#if defined(_WIN32)
        int fd = is_stderr ? _fileno(stderr) : _fileno(stdout);
        int w = _write(fd, src + sent, (unsigned int)(n - sent));
        if (w <= 0) return -1;
        sent += (size_t)w;
#else
        int fd = is_stderr ? STDERR_FILENO : STDOUT_FILENO;
        ssize_t w = write(fd, src + sent, n - sent);
        if (w < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (w == 0) return -1;
        sent += (size_t)w;
#endif
    }
    return 0;
}

/* Returns: >0 handle containing JSON bytes, 0 on clean EOF, -1 on error/invalid len/truncated */
int32_t syl_frame_read(void) {
    sh_ensure_binary_stdio();
    uint8_t lenbuf[4];
    int eof0 = 0;
    if (sh_read_exact_fd(&lenbuf[0], 1U, &eof0) != 0) {
        return eof0 ? 0 : -1;
    }
    if (sh_read_exact_fd(&lenbuf[1], 3U, NULL) != 0) {
        return -1;
    }
    uint32_t len = (uint32_t)lenbuf[0]
                 | ((uint32_t)lenbuf[1] << 8)
                 | ((uint32_t)lenbuf[2] << 16)
                 | ((uint32_t)lenbuf[3] << 24);
    if (len < 1U || len > SYL_MAX_JSON_BYTES) {
        return -1;
    }
    uint8_t *payload = (uint8_t *)malloc((size_t)len);
    if (!payload) return -1;
    if (sh_read_exact_fd(payload, (size_t)len, NULL) != 0) {
        free(payload);
        return -1;
    }
    int32_t h = sh_make_handle(payload, (size_t)len);
    free(payload);
    return h;
}

int32_t syl_frame_write(int32_t hdr_h, int32_t pix_h) {
    sh_ensure_binary_stdio();
    if (hdr_h <= 0) return -1;
    size_t hlen = (size_t)r4_len(hdr_h);
    if (hlen > SYL_MAX_JSON_BYTES) return -1;
    uint8_t lenbuf[4];
    lenbuf[0] = (uint8_t)(hlen & 0xFFU);
    lenbuf[1] = (uint8_t)((hlen >> 8) & 0xFFU);
    lenbuf[2] = (uint8_t)((hlen >> 16) & 0xFFU);
    lenbuf[3] = (uint8_t)((hlen >> 24) & 0xFFU);
    if (sh_write_all_fd(0, lenbuf, 4U) != 0) return -1;

    uint8_t *hbuf = (uint8_t *)malloc(hlen);
    if (!hbuf) return -1;
    sh_read_bytes(hdr_h, hbuf, hlen);
    int rc = sh_write_all_fd(0, hbuf, hlen);
    free(hbuf);
    if (rc != 0) return -1;

    if (pix_h > 0) {
        int32_t plen_i = r4_len(pix_h);
        if (plen_i > 0) {
            size_t plen = (size_t)plen_i;
            uint8_t *pbuf = (uint8_t *)malloc(plen);
            if (!pbuf) return -1;
            sh_read_bytes(pix_h, pbuf, plen);
            rc = sh_write_all_fd(0, pbuf, plen);
            free(pbuf);
            if (rc != 0) return -1;
        }
    }
    return 0;
}

int32_t syl_stdout_write(int32_t data_h) {
    sh_ensure_binary_stdio();
    if (data_h <= 0) return 0;
    size_t n = (size_t)r4_len(data_h);
    if (n == 0) return 0;
    uint8_t *buf = (uint8_t *)malloc(n);
    if (!buf) return -1;
    sh_read_bytes(data_h, buf, n);
    int rc = sh_write_all_fd(0, buf, n);
    free(buf);
    return (rc == 0) ? (int32_t)n : -1;
}

int32_t syl_stderr_write(int32_t data_h) {
    if (data_h <= 0) return 0;
    size_t n = (size_t)r4_len(data_h);
    if (n == 0) return 0;
    uint8_t *buf = (uint8_t *)malloc(n);
    if (!buf) return -1;
    sh_read_bytes(data_h, buf, n);
    int rc = sh_write_all_fd(1, buf, n);
    free(buf);
    return (rc == 0) ? (int32_t)n : -1;
}

/* --- Env, Paths, FS & RSS --- */

int32_t syl_env_get(int32_t name_h) {
    char *name = sh_dup_cstr(name_h, NULL);
    if (!name) return 0;
    const char *val = getenv(name);
    free(name);
    if (!val) return 0;
    return sh_make_cstr_handle(val);
}

int32_t syl_path_is_abs_local(int32_t path_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return 0;
    int ok = sh_is_abs_local_cstr(p);
    free(p);
    return ok ? 1 : 0;
}

int32_t syl_path_canonical(int32_t path_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return 0;
    if (!sh_is_abs_local_cstr(p)) {
        free(p);
        return 0;
    }
#if defined(_WIN32)
    char resolved[MAX_PATH * 4];
    DWORD n = GetFullPathNameA(p, (DWORD)sizeof(resolved), resolved, NULL);
    if (n == 0 || n >= sizeof(resolved) || !sh_is_abs_local_cstr(resolved)) {
        free(p);
        return 0;
    }
    DWORD attr = GetFileAttributesA(resolved);
    free(p);
    if (attr == INVALID_FILE_ATTRIBUTES) return 0;
    return sh_make_cstr_handle(resolved);
#else
    char *resolved = realpath(p, NULL);
    free(p);
    if (!resolved) return 0;
    if (!sh_is_abs_local_cstr(resolved)) {
        free(resolved);
        return 0;
    }
    int32_t h = sh_make_cstr_handle(resolved);
    free(resolved);
    return h;
#endif
}

int32_t syl_path_is_file(int32_t path_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return 0;
#if defined(_WIN32)
    struct _stat st;
    int ok = (_stat(p, &st) == 0 && (st.st_mode & _S_IFREG) != 0);
#else
    struct stat st;
    int ok = (lstat(p, &st) == 0 && S_ISREG(st.st_mode));
#endif
    free(p);
    return ok ? 1 : 0;
}

int32_t syl_path_is_dir(int32_t path_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return 0;
#if defined(_WIN32)
    struct _stat st;
    int ok = (_stat(p, &st) == 0 && (st.st_mode & _S_IFDIR) != 0);
#else
    struct stat st;
    int ok = (stat(p, &st) == 0 && S_ISDIR(st.st_mode));
#endif
    free(p);
    return ok ? 1 : 0;
}

int32_t syl_path_exists(int32_t path_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return 0;
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(p);
    int ok = (attr != INVALID_FILE_ATTRIBUTES);
#else
    struct stat st;
    int ok = (stat(p, &st) == 0);
#endif
    free(p);
    return ok ? 1 : 0;
}

int32_t syl_mkdir_p(int32_t path_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return -1;
    size_t len = strlen(p);
    if (len == 0) {
        free(p);
        return -1;
    }
    char *tmp = (char *)malloc(len + 1U);
    if (!tmp) {
        free(p);
        return -1;
    }
    memcpy(tmp, p, len + 1U);
    free(p);
    for (size_t i = 1; i <= len; i++) {
        if (tmp[i] == '/' || tmp[i] == '\\' || tmp[i] == '\0') {
            char saved = tmp[i];
            tmp[i] = '\0';
            if (tmp[0] != '\0' && !(strlen(tmp) == 2 && tmp[1] == ':')) {
#if defined(_WIN32)
                (void)_mkdir(tmp);
#else
                (void)mkdir(tmp, 0755);
#endif
            }
            tmp[i] = saved;
        }
    }
#if defined(_WIN32)
    struct _stat st;
    int ok = (_stat(tmp, &st) == 0 && (st.st_mode & _S_IFDIR) != 0);
#else
    struct stat st;
    int ok = (stat(tmp, &st) == 0 && S_ISDIR(st.st_mode));
#endif
    free(tmp);
    return ok ? 0 : -1;
}

int32_t syl_file_read_max(int32_t path_h, int32_t max_bytes) {
    if (max_bytes < 0) return -1;
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return -1;
    FILE *fp = fopen(p, "rb");
    free(p);
    if (!fp) return -1;
    if (fseek(fp, 0, SEEK_END) != 0) {
        fclose(fp);
        return -1;
    }
    long fsz = ftell(fp);
    if (fsz < 0 || (uint64_t)fsz > (uint64_t)max_bytes) {
        fclose(fp);
        return -1;
    }
    if (fseek(fp, 0, SEEK_SET) != 0) {
        fclose(fp);
        return -1;
    }
    size_t n = (size_t)fsz;
    uint8_t *buf = (uint8_t *)malloc(n > 0 ? n : 1U);
    if (!buf) {
        fclose(fp);
        return -1;
    }
    size_t got = (n > 0) ? fread(buf, 1U, n, fp) : 0U;
    fclose(fp);
    if (got != n) {
        free(buf);
        return -1;
    }
    int32_t h = sh_make_handle(buf, n);
    free(buf);
    return h;
}

int32_t syl_file_write(int32_t path_h, int32_t data_h) {
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return -1;
    FILE *fp = fopen(p, "wb");
    free(p);
    if (!fp) return -1;
    size_t n = (data_h > 0) ? (size_t)r4_len(data_h) : 0U;
    if (n > 0) {
        uint8_t *buf = (uint8_t *)malloc(n);
        if (!buf) {
            fclose(fp);
            return -1;
        }
        sh_read_bytes(data_h, buf, n);
        size_t wr = fwrite(buf, 1U, n, fp);
        free(buf);
        if (wr != n) {
            fclose(fp);
            return -1;
        }
    }
    return (fclose(fp) == 0) ? 0 : -1;
}

int32_t syl_rss_kb(void) {
#if defined(__linux__)
    FILE *fp = fopen("/proc/self/status", "r");
    if (!fp) return 0;
    char line[256];
    int32_t kb = 0;
    while (fgets(line, (int)sizeof(line), fp)) {
        if (strncmp(line, "VmRSS:", 6) == 0) {
            unsigned long v = 0;
            if (sscanf(line + 6, "%lu", &v) == 1) {
                kb = (v > (unsigned long)INT32_MAX) ? INT32_MAX : (int32_t)v;
            }
            break;
        }
    }
    fclose(fp);
    return kb;
#elif defined(__APPLE__)
    struct mach_task_basic_info info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) == KERN_SUCCESS) {
        uint64_t kb = (uint64_t)info.resident_size / 1024ULL;
        return (kb > (uint64_t)INT32_MAX) ? INT32_MAX : (int32_t)kb;
    }
    return 0;
#else
    return 0;
#endif
}

/* --- Non-blocking UDP Receiver (Tracking: VMC/OSC, iFacialMocap, JSON) --- */

#if defined(_WIN32)
static int g_sh_wsa_init = 0;
static void sh_wsa_ensure(void) {
    if (!g_sh_wsa_init) {
        WSADATA wd;
        (void)WSAStartup(MAKEWORD(2, 2), &wd);
        g_sh_wsa_init = 1;
    }
}
#endif

int32_t syl_udp_bind(int32_t port) {
    if (port < 0 || port > 65535) return -1;
#if defined(_WIN32)
    sh_wsa_ensure();
    SOCKET s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (s == INVALID_SOCKET) return -1;
    u_long nb = 1;
    (void)ioctlsocket(s, FIONBIO, &nb);
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(s, (struct sockaddr *)&addr, (int)sizeof(addr)) != 0) {
        closesocket(s);
        return -1;
    }
    return (int32_t)s;
#else
    int s = socket(AF_INET, SOCK_DGRAM, 0);
    if (s < 0) return -1;
    int flags = fcntl(s, F_GETFL, 0);
    if (flags >= 0) (void)fcntl(s, F_SETFL, flags | O_NONBLOCK);
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(s, (struct sockaddr *)&addr, (socklen_t)sizeof(addr)) != 0) {
        close(s);
        return -1;
    }
    return (int32_t)s;
#endif
}

int32_t syl_udp_recv(int32_t sock, int32_t max_bytes) {
    if (sock < 0 || max_bytes <= 0 || max_bytes > 65536) return -1;
    uint8_t *buf = (uint8_t *)malloc((size_t)max_bytes);
    if (!buf) return -1;
#if defined(_WIN32)
    int n = recv((SOCKET)sock, (char *)buf, max_bytes, 0);
    if (n < 0) {
        int err = WSAGetLastError();
        free(buf);
        return (err == WSAEWOULDBLOCK) ? 0 : -1;
    }
#else
    ssize_t n = recv((int)sock, buf, (size_t)max_bytes, 0);
    if (n < 0) {
        int err = errno;
        free(buf);
        return (err == EAGAIN || err == EWOULDBLOCK) ? 0 : -1;
    }
#endif
    if (n == 0) {
        free(buf);
        return 0;
    }
    int32_t h = sh_make_handle(buf, (size_t)n);
    free(buf);
    return h;
}

int32_t syl_udp_close(int32_t sock) {
    if (sock < 0) return 0;
#if defined(_WIN32)
    closesocket((SOCKET)sock);
#else
    close((int)sock);
#endif
    return 0;
}

/* --- Portable IEEE-754 Float Helpers for Runelle --- */

int32_t syl_f32_parse(int32_t str_h) {
    char *s = sh_dup_cstr(str_h, NULL);
    if (!s) return 0;
    char *endp = NULL;
    float v = strtof(s, &endp);
    int ok = (endp != s && isfinite(v));
    free(s);
    if (!ok) return 0;
    return sh_f2i(v);
}

int32_t syl_f32_from_i32(int32_t n) {
    return sh_f2i((float)n);
}

int32_t syl_f32_to_i32_scaled(int32_t bits, int32_t scale) {
    float v = sh_i2f(bits);
    if (!isfinite(v)) return 0;
    double d = (double)v * (double)scale;
    if (d > 2147483647.0) return 2147483647;
    if (d < -2147483648.0) return -2147483648;
    return (int32_t)(d >= 0.0 ? d + 0.5 : d - 0.5);
}

int32_t syl_f32_clamp(int32_t bits, int32_t lo_b, int32_t hi_b) {
    float v = sh_i2f(bits);
    float lo = sh_i2f(lo_b);
    float hi = sh_i2f(hi_b);
    if (!isfinite(v)) return sh_f2i(0.0f);
    if (v < lo) return sh_f2i(lo);
    if (v > hi) return sh_f2i(hi);
    return sh_f2i(v);
}

int32_t syl_f32_sin(int32_t bits) {
    return sh_f2i(sinf(sh_finite_or(sh_i2f(bits), 0.0f)));
}

int32_t syl_f32_cos(int32_t bits) {
    return sh_f2i(cosf(sh_finite_or(sh_i2f(bits), 0.0f)));
}

int32_t syl_f32_sqrt(int32_t bits) {
    float v = sh_finite_or(sh_i2f(bits), 0.0f);
    return sh_f2i(v > 0.0f ? sqrtf(v) : 0.0f);
}

/* 3D Math primitives */

typedef struct { float x, y, z; } Vec3;
typedef struct { float x, y, z, w; } Vec4;
typedef struct { float x, y, z, w; } Quat;
typedef struct { float m[16]; } Mat4; /* column-major */

static Vec3 v3_add(Vec3 a, Vec3 b) { Vec3 r = {a.x + b.x, a.y + b.y, a.z + b.z}; return r; }
static Vec3 v3_sub(Vec3 a, Vec3 b) { Vec3 r = {a.x - b.x, a.y - b.y, a.z - b.z}; return r; }
static Vec3 v3_scale(Vec3 a, float s) { Vec3 r = {a.x * s, a.y * s, a.z * s}; return r; }
static float v3_dot(Vec3 a, Vec3 b) { return a.x * b.x + a.y * b.y + a.z * b.z; }
static Vec3 v3_cross(Vec3 a, Vec3 b) {
    Vec3 r = {a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x};
    return r;
}
static float v3_len(Vec3 a) { return sqrtf(v3_dot(a, a)); }
static Vec3 v3_norm(Vec3 a, Vec3 fallback) {
    float l = v3_len(a);
    if (!isfinite(l) || l < 1e-6f) return fallback;
    return v3_scale(a, 1.0f / l);
}

static Quat q_ident(void) { Quat q = {0.0f, 0.0f, 0.0f, 1.0f}; return q; }
static Quat q_norm(Quat q) {
    float l = sqrtf(q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w);
    if (!isfinite(l) || l < 1e-6f) return q_ident();
    float inv = 1.0f / l;
    Quat r = {q.x * inv, q.y * inv, q.z * inv, q.w * inv};
    return r;
}
static Quat q_mul(Quat a, Quat b) {
    Quat r = {
        a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z
    };
    return r;
}
static Quat q_conj(Quat q) { Quat r = {-q.x, -q.y, -q.z, q.w}; return r; }
static Vec3 q_rot(Quat q, Vec3 v) {
    Vec3 u = {q.x, q.y, q.z};
    Vec3 t = v3_scale(v3_cross(u, v), 2.0f);
    return v3_add(v3_add(v, v3_scale(t, q.w)), v3_cross(u, t));
}
static Quat q_from_euler_yxz(float yaw, float pitch, float roll) {
    float cy = cosf(yaw * 0.5f), sy = sinf(yaw * 0.5f);
    float cp = cosf(pitch * 0.5f), sp = sinf(pitch * 0.5f);
    float cr = cosf(roll * 0.5f), sr = sinf(roll * 0.5f);
    Quat qy = {0.0f, sy, 0.0f, cy};
    Quat qx = {sp, 0.0f, 0.0f, cp};
    Quat qz = {0.0f, 0.0f, sr, cr};
    return q_norm(q_mul(q_mul(qy, qx), qz));
}
static Quat q_from_to(Vec3 from, Vec3 to) {
    Vec3 f = v3_norm(from, (Vec3){0.0f, -1.0f, 0.0f});
    Vec3 t = v3_norm(to, f);
    float d = v3_dot(f, t);
    if (d > 0.9999f) return q_ident();
    if (d < -0.9999f) {
        Vec3 axis = v3_cross((Vec3){1.0f, 0.0f, 0.0f}, f);
        if (v3_len(axis) < 1e-4f) axis = v3_cross((Vec3){0.0f, 1.0f, 0.0f}, f);
        axis = v3_norm(axis, (Vec3){0.0f, 0.0f, 1.0f});
        return (Quat){axis.x, axis.y, axis.z, 0.0f};
    }
    Vec3 c = v3_cross(f, t);
    Quat q = {c.x, c.y, c.z, 1.0f + d};
    return q_norm(q);
}

static Mat4 m4_ident(void) {
    Mat4 r;
    memset(&r, 0, sizeof(r));
    r.m[0] = r.m[5] = r.m[10] = r.m[15] = 1.0f;
    return r;
}

static Mat4 m4_mul(Mat4 a, Mat4 b) {
    Mat4 r;
    for (int col = 0; col < 4; col++) {
        for (int row = 0; row < 4; row++) {
            float sum = 0.0f;
            for (int k = 0; k < 4; k++) {
                sum += a.m[k * 4 + row] * b.m[col * 4 + k];
            }
            r.m[col * 4 + row] = sum;
        }
    }
    return r;
}

static Mat4 m4_from_trs(Vec3 t, Quat q, Vec3 s) {
    q = q_norm(q);
    float xx = q.x * q.x, yy = q.y * q.y, zz = q.z * q.z;
    float xy = q.x * q.y, xz = q.x * q.z, yz = q.y * q.z;
    float wx = q.w * q.x, wy = q.w * q.y, wz = q.w * q.z;
    Mat4 r;
    r.m[0] = (1.0f - 2.0f * (yy + zz)) * s.x;
    r.m[1] = (2.0f * (xy + wz)) * s.x;
    r.m[2] = (2.0f * (xz - wy)) * s.x;
    r.m[3] = 0.0f;
    r.m[4] = (2.0f * (xy - wz)) * s.y;
    r.m[5] = (1.0f - 2.0f * (xx + zz)) * s.y;
    r.m[6] = (2.0f * (yz + wx)) * s.y;
    r.m[7] = 0.0f;
    r.m[8] = (2.0f * (xz + wy)) * s.z;
    r.m[9] = (2.0f * (yz - wx)) * s.z;
    r.m[10] = (1.0f - 2.0f * (xx + yy)) * s.z;
    r.m[11] = 0.0f;
    r.m[12] = t.x;
    r.m[13] = t.y;
    r.m[14] = t.z;
    r.m[15] = 1.0f;
    return r;
}

static Vec3 m4_xform_pt(Mat4 m, Vec3 p) {
    Vec3 r = {
        m.m[0] * p.x + m.m[4] * p.y + m.m[8] * p.z + m.m[12],
        m.m[1] * p.x + m.m[5] * p.y + m.m[9] * p.z + m.m[13],
        m.m[2] * p.x + m.m[6] * p.y + m.m[10] * p.z + m.m[14]
    };
    return r;
}

static Vec4 m4_xform_v4(Mat4 m, Vec4 p) {
    Vec4 r = {
        m.m[0] * p.x + m.m[4] * p.y + m.m[8] * p.z + m.m[12] * p.w,
        m.m[1] * p.x + m.m[5] * p.y + m.m[9] * p.z + m.m[13] * p.w,
        m.m[2] * p.x + m.m[6] * p.y + m.m[10] * p.z + m.m[14] * p.w,
        m.m[3] * p.x + m.m[7] * p.y + m.m[11] * p.z + m.m[15] * p.w
    };
    return r;
}

static Mat4 m4_look_at_rh(Vec3 eye, Vec3 center, Vec3 up) {
    Vec3 f = v3_norm(v3_sub(center, eye), (Vec3){0.0f, 0.0f, -1.0f});
    Vec3 s = v3_norm(v3_cross(f, up), (Vec3){1.0f, 0.0f, 0.0f});
    Vec3 u = v3_cross(s, f);
    Mat4 r = m4_ident();
    r.m[0] = s.x;  r.m[4] = s.y;  r.m[8]  = s.z;
    r.m[1] = u.x;  r.m[5] = u.y;  r.m[9]  = u.z;
    r.m[2] = -f.x; r.m[6] = -f.y; r.m[10] = -f.z;
    r.m[12] = -v3_dot(s, eye);
    r.m[13] = -v3_dot(u, eye);
    r.m[14] = v3_dot(f, eye);
    return r;
}

static Mat4 m4_perspective_rh_zo(float fovy_rad, float aspect, float znear, float zfar) {
    float f = 1.0f / tanf(fovy_rad * 0.5f);
    Mat4 r;
    memset(&r, 0, sizeof(r));
    r.m[0] = f / (aspect > 1e-4f ? aspect : 1.0f);
    r.m[5] = f;
    r.m[10] = zfar / (znear - zfar);
    r.m[11] = -1.0f;
    r.m[14] = (zfar * znear) / (znear - zfar);
    return r;
}

/* Handle-based float math helpers for direct Runelle unit tests */

int32_t syl_mat4_mul_h(int32_t a_h, int32_t b_h, int32_t out_h) {
    if (a_h <= 0 || b_h <= 0 || out_h <= 0) return -1;
    if (r4_len(a_h) < 64 || r4_len(b_h) < 64 || r4_len(out_h) < 64) return -1;
    Mat4 a, b;
    for (int i = 0; i < 16; i++) {
        a.m[i] = sh_i2f(r4_get32(a_h, i));
        b.m[i] = sh_i2f(r4_get32(b_h, i));
    }
    Mat4 c = m4_mul(a, b);
    for (int i = 0; i < 16; i++) {
        (void)r4_set32(out_h, i, sh_f2i(c.m[i]));
    }
    return 0;
}

int32_t syl_quat_from_euler_h(int32_t yaw_b, int32_t pitch_b, int32_t roll_b, int32_t out_h) {
    if (out_h <= 0 || r4_len(out_h) < 16) return -1;
    Quat q = q_from_euler_yxz(sh_i2f(yaw_b), sh_i2f(pitch_b), sh_i2f(roll_b));
    (void)r4_set32(out_h, 0, sh_f2i(q.x));
    (void)r4_set32(out_h, 1, sh_f2i(q.y));
    (void)r4_set32(out_h, 2, sh_f2i(q.z));
    (void)r4_set32(out_h, 3, sh_f2i(q.w));
    return 0;
}

/* state_h (40 bytes = 10 floats): prev[0..2], curr[3..5], rest_dir[6..8], bone_len[9] */
int32_t syl_verlet_step_h(
    int32_t state_h,
    int32_t head_h,
    int32_t grav_h,
    int32_t dt_b,
    int32_t stiff_b,
    int32_t drag_b
) {
    if (state_h <= 0 || head_h <= 0 || grav_h <= 0) return -1;
    if (r4_len(state_h) < 40 || r4_len(head_h) < 12 || r4_len(grav_h) < 12) return -1;
    Vec3 prev = {sh_i2f(r4_get32(state_h, 0)), sh_i2f(r4_get32(state_h, 1)), sh_i2f(r4_get32(state_h, 2))};
    Vec3 curr = {sh_i2f(r4_get32(state_h, 3)), sh_i2f(r4_get32(state_h, 4)), sh_i2f(r4_get32(state_h, 5))};
    Vec3 rest = {sh_i2f(r4_get32(state_h, 6)), sh_i2f(r4_get32(state_h, 7)), sh_i2f(r4_get32(state_h, 8))};
    float blen = sh_clampf(sh_i2f(r4_get32(state_h, 9)), 0.001f, 10.0f);
    Vec3 head = {sh_i2f(r4_get32(head_h, 0)), sh_i2f(r4_get32(head_h, 1)), sh_i2f(r4_get32(head_h, 2))};
    Vec3 grav = {sh_i2f(r4_get32(grav_h, 0)), sh_i2f(r4_get32(grav_h, 1)), sh_i2f(r4_get32(grav_h, 2))};
    float dt = sh_clampf(sh_i2f(dt_b), 0.0f, 0.05f);
    float stiffness = sh_clampf(sh_i2f(stiff_b), 0.0f, 4.0f);
    float drag = sh_clampf(sh_i2f(drag_b), 0.0f, 1.0f);

    Vec3 vel = v3_scale(v3_sub(curr, prev), 1.0f - drag);
    Vec3 next = v3_add(curr, vel);
    next = v3_add(next, v3_scale(v3_norm(rest, (Vec3){0.0f, -1.0f, 0.0f}), stiffness * dt));
    next = v3_add(next, v3_scale(grav, dt));
    Vec3 dir = v3_norm(v3_sub(next, head), v3_norm(rest, (Vec3){0.0f, -1.0f, 0.0f}));
    next = v3_add(head, v3_scale(dir, blen));
    if (!isfinite(next.x) || !isfinite(next.y) || !isfinite(next.z)) {
        next = v3_add(head, v3_scale(v3_norm(rest, (Vec3){0.0f, -1.0f, 0.0f}), blen));
        curr = next;
    }
    (void)r4_set32(state_h, 0, sh_f2i(curr.x));
    (void)r4_set32(state_h, 1, sh_f2i(curr.y));
    (void)r4_set32(state_h, 2, sh_f2i(curr.z));
    (void)r4_set32(state_h, 3, sh_f2i(next.x));
    (void)r4_set32(state_h, 4, sh_f2i(next.y));
    (void)r4_set32(state_h, 5, sh_f2i(next.z));
    return 0;
}

#endif /* !SYLPHIRA_FFI_STANDALONE */

/* --- CRC-32 & Adler-32 + RFC 1951 DEFLATE Inflater + RFC 2083 PNG Codec --- */

#ifndef SYLPHIRA_FFI_STANDALONE
static uint32_t g_crc_tab[256];
static int g_crc_init = 0;

static void sh_crc_ensure(void) {
    if (g_crc_init) return;
    for (uint32_t i = 0; i < 256U; i++) {
        uint32_t c = i;
        for (int k = 0; k < 8; k++) {
            c = (c & 1U) ? (0xEDB88320U ^ (c >> 1)) : (c >> 1);
        }
        g_crc_tab[i] = c;
    }
    g_crc_init = 1;
}

static uint32_t sh_crc32(const uint8_t *data, size_t len) {
    sh_crc_ensure();
    uint32_t c = 0xFFFFFFFFU;
    for (size_t i = 0; i < len; i++) {
        c = g_crc_tab[(c ^ data[i]) & 0xFFU] ^ (c >> 8);
    }
    return c ^ 0xFFFFFFFFU;
}

static uint32_t sh_adler32(const uint8_t *data, size_t len) {
    uint32_t a = 1U, b = 0U;
    for (size_t i = 0; i < len; i++) {
        a = (a + data[i]) % 65521U;
        b = (b + a) % 65521U;
    }
    return (b << 16) | a;
}

static void sh_put_be32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)((v >> 24) & 0xFFU);
    p[1] = (uint8_t)((v >> 16) & 0xFFU);
    p[2] = (uint8_t)((v >> 8) & 0xFFU);
    p[3] = (uint8_t)(v & 0xFFU);
}
#endif

static uint32_t sh_get_be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint16_t sh_get_le16(const uint8_t *p) {
    return (uint16_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8));
}

static uint32_t sh_get_le32(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

/* Compact RFC 1951 DEFLATE Inflater (supports stored, fixed, dynamic Huffman) */

typedef struct {
    const uint8_t *src;
    size_t len;
    size_t pos;
    uint32_t bitbuf;
    int bitcnt;
} ShBits;

static uint32_t sh_bits_read(ShBits *b, int n, int *ok) {
    while (b->bitcnt < n) {
        if (b->pos >= b->len) {
            *ok = 0;
            return 0;
        }
        b->bitbuf |= (uint32_t)b->src[b->pos++] << b->bitcnt;
        b->bitcnt += 8;
    }
    uint32_t val = b->bitbuf & ((1U << n) - 1U);
    b->bitbuf >>= n;
    b->bitcnt -= n;
    return val;
}

static void sh_bits_align(ShBits *b) {
    int drop = b->bitcnt & 7;
    b->bitbuf >>= drop;
    b->bitcnt -= drop;
}

#define SH_MAX_HBITS 15
#define SH_MAX_LCODES 288
#define SH_MAX_DCODES 30

typedef struct {
    int count[SH_MAX_HBITS + 1];
    int symbol[SH_MAX_LCODES];
} ShHuff;

static int sh_huff_build(ShHuff *h, const int *lengths, int n) {
    memset(h->count, 0, sizeof(h->count));
    for (int i = 0; i < n; i++) {
        if (lengths[i] < 0 || lengths[i] > SH_MAX_HBITS) return -1;
        h->count[lengths[i]]++;
    }
    if (h->count[0] == n) return 0;
    int left = 1;
    for (int len = 1; len <= SH_MAX_HBITS; len++) {
        left <<= 1;
        left -= h->count[len];
        if (left < 0) return -1;
    }
    int offs[SH_MAX_HBITS + 1];
    offs[1] = 0;
    for (int len = 1; len < SH_MAX_HBITS; len++) {
        offs[len + 1] = offs[len] + h->count[len];
    }
    for (int sym = 0; sym < n; sym++) {
        if (lengths[sym] != 0) {
            h->symbol[offs[lengths[sym]]++] = sym;
        }
    }
    return 0;
}

static int sh_huff_decode(ShBits *b, const ShHuff *h, int *ok) {
    int code = 0, first = 0, index = 0;
    for (int len = 1; len <= SH_MAX_HBITS; len++) {
        code |= (int)sh_bits_read(b, 1, ok);
        if (!*ok) return -1;
        int cnt = h->count[len];
        if (code - cnt < first) {
            return h->symbol[index + (code - first)];
        }
        index += cnt;
        first += cnt;
        first <<= 1;
        code <<= 1;
    }
    *ok = 0;
    return -1;
}

static int sh_out_push(uint8_t **out, size_t *len, size_t *cap, uint8_t byte, size_t max_out) {
    if (*len >= max_out) return -1;
    if (*len >= *cap) {
        size_t ncap = (*cap == 0) ? 4096U : (*cap * 2U);
        if (ncap > max_out) ncap = max_out;
        if (ncap <= *len) return -1;
        uint8_t *nb = (uint8_t *)realloc(*out, ncap);
        if (!nb) return -1;
        *out = nb;
        *cap = ncap;
    }
    (*out)[(*len)++] = byte;
    return 0;
}

static int sh_inflate_codes(ShBits *b, const ShHuff *lc, const ShHuff *dc, uint8_t **out, size_t *len, size_t *cap, size_t max_out) {
    static const int lbase[29] = {
        3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258
    };
    static const int lext[29] = {
        0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0
    };
    static const int dbase[30] = {
        1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,
        1025,1537,2049,3073,4097,6145,8193,12289,16385,24577
    };
    static const int dext[30] = {
        0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13
    };
    int ok = 1;
    for (;;) {
        int sym = sh_huff_decode(b, lc, &ok);
        if (!ok || sym < 0) return -1;
        if (sym < 256) {
            if (sh_out_push(out, len, cap, (uint8_t)sym, max_out) != 0) return -1;
        } else if (sym == 256) {
            return 0;
        } else {
            sym -= 257;
            if (sym >= 29) return -1;
            int copy_len = lbase[sym] + (int)sh_bits_read(b, lext[sym], &ok);
            if (!ok) return -1;
            int dsym = sh_huff_decode(b, dc, &ok);
            if (!ok || dsym < 0 || dsym >= 30) return -1;
            size_t dist = (size_t)(dbase[dsym] + (int)sh_bits_read(b, dext[dsym], &ok));
            if (!ok || dist == 0 || dist > *len) return -1;
            for (int k = 0; k < copy_len; k++) {
                uint8_t v = (*out)[*len - dist];
                if (sh_out_push(out, len, cap, v, max_out) != 0) return -1;
            }
        }
    }
}

static uint8_t *sh_zlib_inflate(const uint8_t *src, size_t src_len, size_t max_out, size_t *out_len) {
    if (src_len < 6U) return NULL;
    uint8_t cmf = src[0], flg = src[1];
    if ((cmf & 0x0FU) != 8U || (((uint32_t)cmf * 256U + (uint32_t)flg) % 31U) != 0U) return NULL;
    if ((flg & 0x20U) != 0U) return NULL; /* preset dict unsupported */
    ShBits b = {src + 2, src_len - 2, 0, 0, 0};
    uint8_t *out = NULL;
    size_t len = 0, cap = 0;
    int ok = 1, last = 0;
    ShHuff lc, dc;
    while (!last) {
        last = (int)sh_bits_read(&b, 1, &ok);
        int type = (int)sh_bits_read(&b, 2, &ok);
        if (!ok) { free(out); return NULL; }
        if (type == 0) {
            sh_bits_align(&b);
            if (b.pos + 4U > b.len) { free(out); return NULL; }
            uint16_t blen = sh_get_le16(b.src + b.pos);
            uint16_t nlen = sh_get_le16(b.src + b.pos + 2U);
            b.pos += 4U;
            if ((uint16_t)(blen ^ nlen) != 0xFFFFU || b.pos + blen > b.len) { free(out); return NULL; }
            for (uint16_t i = 0; i < blen; i++) {
                if (sh_out_push(&out, &len, &cap, b.src[b.pos++], max_out) != 0) { free(out); return NULL; }
            }
        } else if (type == 1) {
            int llen[SH_MAX_LCODES], dlen[SH_MAX_DCODES];
            for (int i = 0; i <= 143; i++) llen[i] = 8;
            for (int i = 144; i <= 255; i++) llen[i] = 9;
            for (int i = 256; i <= 279; i++) llen[i] = 7;
            for (int i = 280; i <= 287; i++) llen[i] = 8;
            for (int i = 0; i < 30; i++) dlen[i] = 5;
            if (sh_huff_build(&lc, llen, 288) != 0 || sh_huff_build(&dc, dlen, 30) != 0) {
                free(out); return NULL;
            }
            if (sh_inflate_codes(&b, &lc, &dc, &out, &len, &cap, max_out) != 0) {
                free(out); return NULL;
            }
        } else if (type == 2) {
            static const int order[19] = {16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15};
            int nlen = (int)sh_bits_read(&b, 5, &ok) + 257;
            int ndist = (int)sh_bits_read(&b, 5, &ok) + 1;
            int ncode = (int)sh_bits_read(&b, 4, &ok) + 4;
            if (!ok || nlen > SH_MAX_LCODES || ndist > SH_MAX_DCODES || ncode > 19) {
                free(out); return NULL;
            }
            int clen[19];
            memset(clen, 0, sizeof(clen));
            for (int i = 0; i < ncode; i++) {
                clen[order[i]] = (int)sh_bits_read(&b, 3, &ok);
            }
            if (!ok || sh_huff_build(&lc, clen, 19) != 0) { free(out); return NULL; }
            int lengths[SH_MAX_LCODES + SH_MAX_DCODES];
            memset(lengths, 0, sizeof(lengths));
            int idx = 0, total = nlen + ndist;
            while (idx < total) {
                int sym = sh_huff_decode(&b, &lc, &ok);
                if (!ok || sym < 0) { free(out); return NULL; }
                if (sym < 16) {
                    lengths[idx++] = sym;
                } else {
                    int rep = 0, val = 0;
                    if (sym == 16) {
                        if (idx == 0) { free(out); return NULL; }
                        val = lengths[idx - 1];
                        rep = 3 + (int)sh_bits_read(&b, 2, &ok);
                    } else if (sym == 17) {
                        rep = 3 + (int)sh_bits_read(&b, 3, &ok);
                    } else if (sym == 18) {
                        rep = 11 + (int)sh_bits_read(&b, 7, &ok);
                    } else {
                        free(out); return NULL;
                    }
                    if (!ok || idx + rep > total) { free(out); return NULL; }
                    for (int k = 0; k < rep; k++) lengths[idx++] = val;
                }
            }
            if (sh_huff_build(&lc, lengths, nlen) != 0 ||
                sh_huff_build(&dc, lengths + nlen, ndist) != 0) {
                free(out); return NULL;
            }
            if (sh_inflate_codes(&b, &lc, &dc, &out, &len, &cap, max_out) != 0) {
                free(out); return NULL;
            }
        } else {
            free(out); return NULL;
        }
    }
    *out_len = len;
    return out;
}

static uint8_t sh_paeth(int a, int b, int c) {
    int p = a + b - c;
    int pa = abs(p - a);
    int pb = abs(p - b);
    int pc = abs(p - c);
    if (pa <= pb && pa <= pc) return (uint8_t)a;
    if (pb <= pc) return (uint8_t)b;
    return (uint8_t)c;
}

static uint8_t sh_premul(uint8_t c, uint8_t a) {
    return (uint8_t)(((uint32_t)c * (uint32_t)a + 127U) / 255U);
}

static uint8_t sh_unpremul(uint8_t c, uint8_t a) {
    if (a == 0U) return 0U;
    uint32_t v = ((uint32_t)c * 255U + (uint32_t)(a / 2U)) / (uint32_t)a;
    return (uint8_t)(v > 255U ? 255U : v);
}

static void sh_unfilter_row(uint8_t ftype, uint8_t *row, const uint8_t *prev, size_t row_bytes, size_t bpp) {
    if (ftype == 0) return;
    if (ftype == 1) {
        for (size_t i = bpp; i < row_bytes; i++) row[i] = (uint8_t)(row[i] + row[i - bpp]);
    } else if (ftype == 2) {
        if (prev) for (size_t i = 0; i < row_bytes; i++) row[i] = (uint8_t)(row[i] + prev[i]);
    } else if (ftype == 3) {
        for (size_t i = 0; i < row_bytes; i++) {
            int a = (i >= bpp) ? row[i - bpp] : 0;
            int b = prev ? prev[i] : 0;
            row[i] = (uint8_t)(row[i] + ((a + b) >> 1));
        }
    } else if (ftype == 4) {
        for (size_t i = 0; i < row_bytes; i++) {
            int a = (i >= bpp) ? row[i - bpp] : 0;
            int b = prev ? prev[i] : 0;
            int c = (prev && i >= bpp) ? prev[i - bpp] : 0;
            row[i] = (uint8_t)(row[i] + sh_paeth(a, b, c));
        }
    }
}

static void sh_decode_pixel_to_bgra(
    const uint8_t *row, uint32_t x, uint8_t ctype, uint8_t depth,
    const uint8_t *plte, size_t plte_n, const uint8_t *trns, size_t trns_n,
    uint8_t *out_bgra
) {
    uint8_t r = 0, g = 0, b = 0, a = 255;
    if (depth == 8) {
        if (ctype == 6) {
            r = row[x * 4U]; g = row[x * 4U + 1U]; b = row[x * 4U + 2U]; a = row[x * 4U + 3U];
        } else if (ctype == 2) {
            r = row[x * 3U]; g = row[x * 3U + 1U]; b = row[x * 3U + 2U];
            if (trns && trns_n >= 6U) {
                if (r == trns[1] && g == trns[3] && b == trns[5]) a = 0;
            }
        } else if (ctype == 4) {
            r = g = b = row[x * 2U]; a = row[x * 2U + 1U];
        } else if (ctype == 0) {
            r = g = b = row[x];
            if (trns && trns_n >= 2U && r == trns[1]) a = 0;
        } else if (ctype == 3 && plte) {
            size_t idx = row[x];
            if (idx * 3U + 2U < plte_n) {
                r = plte[idx * 3U]; g = plte[idx * 3U + 1U]; b = plte[idx * 3U + 2U];
            }
            if (trns && idx < trns_n) a = trns[idx];
        }
    } else if (depth == 16) {
        if (ctype == 6) {
            r = row[x * 8U]; g = row[x * 8U + 2U]; b = row[x * 8U + 4U]; a = row[x * 8U + 6U];
        } else if (ctype == 2) {
            r = row[x * 6U]; g = row[x * 6U + 2U]; b = row[x * 6U + 4U];
        } else if (ctype == 4) {
            r = g = b = row[x * 4U]; a = row[x * 4U + 2U];
        } else if (ctype == 0) {
            r = g = b = row[x * 2U];
        }
    } else {
        uint32_t ppb = 8U / (uint32_t)depth;
        uint32_t byte_i = x / ppb;
        uint32_t shift = (ppb - 1U - (x % ppb)) * (uint32_t)depth;
        uint32_t mask = (1U << depth) - 1U;
        uint32_t val = ((uint32_t)row[byte_i] >> shift) & mask;
        if (ctype == 3 && plte) {
            if (val * 3U + 2U < plte_n) {
                r = plte[val * 3U]; g = plte[val * 3U + 1U]; b = plte[val * 3U + 2U];
            }
            if (trns && val < trns_n) a = trns[val];
        } else {
            r = g = b = (uint8_t)((val * 255U) / mask);
        }
    }
    out_bgra[0] = sh_premul(b, a);
    out_bgra[1] = sh_premul(g, a);
    out_bgra[2] = sh_premul(r, a);
    out_bgra[3] = a;
}

static uint8_t *sh_png_decode_raw_to_bgra(
    const uint8_t *src_idat, size_t idat_n,
    uint32_t w, uint32_t h,
    uint8_t depth, uint8_t ctype, uint8_t interlace,
    const uint8_t *plte, size_t plte_n,
    const uint8_t *trns, size_t trns_n,
    int premult_bgra
) {
    if (!src_idat || idat_n == 0U || w == 0U || h == 0U) return NULL;
    if (w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM || interlace > 1U) return NULL;
    if ((uint64_t)w * (uint64_t)h * 4ULL > SYL_MAX_TEX_BYTES) return NULL;
    uint32_t chans = (ctype == 6) ? 4U : (ctype == 2) ? 3U : (ctype == 4) ? 2U : (ctype == 0 || ctype == 3) ? 1U : 0U;
    if (chans == 0U) return NULL;
    if (depth != 1 && depth != 2 && depth != 4 && depth != 8 && depth != 16) return NULL;
    size_t max_raw = ((size_t)h * (1U + (((size_t)w * chans * depth + 7U) / 8U))) + (size_t)h * 8U + 64U;
    if (max_raw > SYL_MAX_TEX_BYTES * 2U) return NULL;
    size_t raw_n = 0;
    uint8_t *raw = sh_zlib_inflate(src_idat, idat_n, max_raw, &raw_n);
    if (!raw) return NULL;

    uint8_t *out = (uint8_t *)calloc((size_t)w * (size_t)h, 4U);
    if (!out) { free(raw); return NULL; }
    size_t bpp = ((size_t)chans * (size_t)depth + 7U) / 8U;
    if (bpp == 0) bpp = 1;

    if (interlace == 0) {
        size_t rbytes = ((size_t)w * chans * depth + 7U) / 8U;
        if (raw_n < (size_t)h * (rbytes + 1U)) { free(raw); free(out); return NULL; }
        uint8_t *prev = NULL;
        for (uint32_t y = 0; y < h; y++) {
            uint8_t *srow = raw + (size_t)y * (rbytes + 1U);
            uint8_t ftype = srow[0];
            uint8_t *cur = srow + 1U;
            if (ftype > 4U) { free(raw); free(out); return NULL; }
            sh_unfilter_row(ftype, cur, prev, rbytes, bpp);
            for (uint32_t x = 0; x < w; x++) {
                uint8_t px[4];
                sh_decode_pixel_to_bgra(cur, x, ctype, depth, plte, plte_n, trns, trns_n, px);
                uint8_t *dst = out + ((size_t)y * (size_t)w + (size_t)x) * 4U;
                if (premult_bgra) {
                    memcpy(dst, px, 4U);
                } else {
                    dst[0] = sh_unpremul(px[2], px[3]); /* R */
                    dst[1] = sh_unpremul(px[1], px[3]); /* G */
                    dst[2] = sh_unpremul(px[0], px[3]); /* B */
                    dst[3] = px[3];
                }
            }
            prev = cur;
        }
    } else {
        static const uint32_t x0[7] = {0,4,0,2,0,1,0};
        static const uint32_t y0[7] = {0,0,4,0,2,0,1};
        static const uint32_t dx[7] = {8,8,4,4,2,2,1};
        static const uint32_t dy[7] = {8,8,8,4,4,2,2};
        size_t off = 0;
        for (int pass = 0; pass < 7; pass++) {
            if (w <= x0[pass] || h <= y0[pass]) continue;
            uint32_t pw = (w - x0[pass] + dx[pass] - 1U) / dx[pass];
            uint32_t ph = (h - y0[pass] + dy[pass] - 1U) / dy[pass];
            size_t rbytes = ((size_t)pw * chans * depth + 7U) / 8U;
            if (off + (size_t)ph * (rbytes + 1U) > raw_n) { free(raw); free(out); return NULL; }
            uint8_t *prev = NULL;
            for (uint32_t py = 0; py < ph; py++) {
                uint8_t *srow = raw + off;
                off += rbytes + 1U;
                if (srow[0] > 4U) { free(raw); free(out); return NULL; }
                uint8_t *cur = srow + 1U;
                sh_unfilter_row(srow[0], cur, prev, rbytes, bpp);
                uint32_t oy = y0[pass] + py * dy[pass];
                for (uint32_t px_i = 0; px_i < pw; px_i++) {
                    uint32_t ox = x0[pass] + px_i * dx[pass];
                    uint8_t p[4];
                    sh_decode_pixel_to_bgra(cur, px_i, ctype, depth, plte, plte_n, trns, trns_n, p);
                    uint8_t *dst = out + ((size_t)oy * (size_t)w + (size_t)ox) * 4U;
                    if (premult_bgra) {
                        memcpy(dst, p, 4U);
                    } else {
                        dst[0] = sh_unpremul(p[2], p[3]);
                        dst[1] = sh_unpremul(p[1], p[3]);
                        dst[2] = sh_unpremul(p[0], p[3]);
                        dst[3] = p[3];
                    }
                }
                prev = cur;
            }
        }
    }
    free(raw);
    return out;
}

static uint8_t *sh_png_decode_mem(const uint8_t *data, size_t len, uint32_t *out_w, uint32_t *out_h, int premult_bgra) {
    static const uint8_t sig[8] = {137, 80, 78, 71, 13, 10, 26, 10};
    if (!data || len < 33U || memcmp(data, sig, 8U) != 0) return NULL;
    size_t pos = 8U;
    uint32_t w = 0, h = 0;
    uint8_t depth = 0, ctype = 0, interlace = 0;
    int got_ihdr = 0;
    const uint8_t *plte = NULL; size_t plte_n = 0;
    const uint8_t *trns = NULL; size_t trns_n = 0;
    uint8_t *idat = NULL; size_t idat_n = 0;

    while (pos + 12U <= len) {
        uint32_t clen = sh_get_be32(data + pos);
        const uint8_t *ct = data + pos + 4U;
        if ((uint64_t)clen > (uint64_t)(len - pos - 12U)) { free(idat); return NULL; }
        const uint8_t *cd = data + pos + 8U;
        if (memcmp(ct, "IHDR", 4U) == 0 && clen == 13U) {
            w = sh_get_be32(cd);
            h = sh_get_be32(cd + 4U);
            depth = cd[8]; ctype = cd[9];
            if (cd[10] != 0 || cd[11] != 0) { free(idat); return NULL; }
            interlace = cd[12];
            if (w == 0 || h == 0 || w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM || interlace > 1U) {
                free(idat); return NULL;
            }
            if ((uint64_t)w * (uint64_t)h * 4ULL > SYL_MAX_TEX_BYTES) {
                free(idat); return NULL;
            }
            got_ihdr = 1;
        } else if (memcmp(ct, "PLTE", 4U) == 0) {
            if (clen % 3U != 0U) { free(idat); return NULL; }
            plte = cd; plte_n = clen;
        } else if (memcmp(ct, "tRNS", 4U) == 0) {
            trns = cd; trns_n = clen;
        } else if (memcmp(ct, "IDAT", 4U) == 0) {
            uint8_t *ni = (uint8_t *)realloc(idat, idat_n + (size_t)clen);
            if (!ni) { free(idat); return NULL; }
            memcpy(ni + idat_n, cd, (size_t)clen);
            idat = ni; idat_n += (size_t)clen;
        } else if (memcmp(ct, "IEND", 4U) == 0) {
            break;
        }
        pos += 12U + (size_t)clen;
    }
    if (!got_ihdr || !idat || idat_n == 0U) { free(idat); return NULL; }
    uint8_t *out = sh_png_decode_raw_to_bgra(
        idat, idat_n, w, h, depth, ctype, interlace, plte, plte_n, trns, trns_n, premult_bgra
    );
    free(idat);
    if (!out) return NULL;
    *out_w = w;
    *out_h = h;
    return out;
}

#ifndef SYLPHIRA_FFI_STANDALONE
static uint8_t *sh_png_encode_rgba_mem(const uint8_t *bgra, uint32_t w, uint32_t h, size_t *out_len) {
    if (!bgra || w == 0 || h == 0) return NULL;
    size_t row_bytes = 1U + (size_t)w * 4U;
    size_t raw_len = row_bytes * (size_t)h;
    uint8_t *raw = (uint8_t *)malloc(raw_len);
    if (!raw) return NULL;
    for (uint32_t y = 0; y < h; y++) {
        uint8_t *dst = raw + (size_t)y * row_bytes;
        const uint8_t *src = bgra + (size_t)y * (size_t)w * 4U;
        dst[0] = 0;
        for (uint32_t x = 0; x < w; x++) {
            uint8_t b = src[x * 4U], g = src[x * 4U + 1U], r = src[x * 4U + 2U], a = src[x * 4U + 3U];
            dst[1U + x * 4U] = sh_unpremul(r, a);
            dst[1U + x * 4U + 1U] = sh_unpremul(g, a);
            dst[1U + x * 4U + 2U] = sh_unpremul(b, a);
            dst[1U + x * 4U + 3U] = a;
        }
    }
    /* Fast zlib stored-block wrapper (zero latency, valid RFC 1950/1951) */
    size_t max_blk = 65535U;
    size_t nblk = (raw_len + max_blk - 1U) / max_blk;
    size_t zlen = 2U + nblk * 5U + raw_len + 4U;
    size_t png_len = 8U + 25U + (12U + zlen) + 12U;
    uint8_t *out = (uint8_t *)malloc(png_len);
    if (!out) { free(raw); return NULL; }
    static const uint8_t sig[8] = {137, 80, 78, 71, 13, 10, 26, 10};
    size_t p = 0;
    memcpy(out + p, sig, 8U); p += 8U;
    /* IHDR */
    sh_put_be32(out + p, 13U); p += 4U;
    size_t ihdr_start = p;
    memcpy(out + p, "IHDR", 4U); p += 4U;
    sh_put_be32(out + p, w); p += 4U;
    sh_put_be32(out + p, h); p += 4U;
    out[p++] = 8; out[p++] = 6; out[p++] = 0; out[p++] = 0; out[p++] = 0;
    sh_put_be32(out + p, sh_crc32(out + ihdr_start, 17U)); p += 4U;
    /* IDAT */
    sh_put_be32(out + p, (uint32_t)zlen); p += 4U;
    size_t idat_start = p;
    memcpy(out + p, "IDAT", 4U); p += 4U;
    out[p++] = 0x78; out[p++] = 0x01;
    size_t rem = raw_len, off = 0;
    while (rem > 0) {
        size_t chunk = (rem > max_blk) ? max_blk : rem;
        uint8_t final_b = (chunk == rem) ? 1U : 0U;
        out[p++] = final_b;
        out[p++] = (uint8_t)(chunk & 0xFFU);
        out[p++] = (uint8_t)((chunk >> 8) & 0xFFU);
        uint16_t nch = (uint16_t)(~(uint16_t)chunk);
        out[p++] = (uint8_t)(nch & 0xFFU);
        out[p++] = (uint8_t)((nch >> 8) & 0xFFU);
        memcpy(out + p, raw + off, chunk);
        p += chunk; off += chunk; rem -= chunk;
    }
    sh_put_be32(out + p, sh_adler32(raw, raw_len)); p += 4U;
    free(raw);
    sh_put_be32(out + p, sh_crc32(out + idat_start, 4U + zlen)); p += 4U;
    /* IEND */
    sh_put_be32(out + p, 0U); p += 4U;
    memcpy(out + p, "IEND", 4U); p += 4U;
    sh_put_be32(out + p, sh_crc32(out + p - 4U, 4U)); p += 4U;
    *out_len = p;
    return out;
}
#endif

/* ============================================================================
 * Animated Sprite Decoders (APNG, GIF87a/89a, WebP VP8L) — Zero External Deps
 * ============================================================================ */

#define SYLPHIRA_MAX_SPRITE_PIXELS (24U * 1024U * 1024U)
#define SYL_MAX_ANIM_FRAMES 256U
#define SYL_MAX_ANIM_BYTES (64U * 1024U * 1024U)
#define SYL_MAX_ANIMS 128

typedef struct {
    uint8_t *bgra;     /* premultiplied BGRA, w * h * 4 bytes */
    uint32_t delay_ms; /* 0 for static single frame */
} ShAnimFrame;

typedef struct {
    uint32_t w;
    uint32_t h;
    ShAnimFrame *frames;
    uint32_t nframes;
    uint32_t loop_count;
} ShAnimImg;

static void sh_anim_free_contents(ShAnimImg *img) {
    if (!img) return;
    if (img->frames) {
        for (uint32_t i = 0U; i < img->nframes; i++) {
            free(img->frames[i].bgra);
        }
        free(img->frames);
    }
    memset(img, 0, sizeof(*img));
}

static int sh_anim_push_frame(ShAnimImg *img, uint8_t *bgra_owned, uint32_t delay_ms, size_t *total_bytes) {
    if (!img || !bgra_owned || img->nframes >= SYL_MAX_ANIM_FRAMES) {
        free(bgra_owned);
        return -1;
    }
    size_t fbytes = (size_t)img->w * (size_t)img->h * 4U;
    if (*total_bytes > SYL_MAX_ANIM_BYTES || fbytes > SYL_MAX_ANIM_BYTES - *total_bytes) {
        free(bgra_owned);
        return -1;
    }
    ShAnimFrame *nf = (ShAnimFrame *)realloc(img->frames, (size_t)(img->nframes + 1U) * sizeof(ShAnimFrame));
    if (!nf) {
        free(bgra_owned);
        return -1;
    }
    img->frames = nf;
    img->frames[img->nframes].bgra = bgra_owned;
    img->frames[img->nframes].delay_ms = delay_ms;
    img->nframes++;
    *total_bytes += fbytes;
    return 0;
}

static void sh_blend_over_premul(uint8_t *dst, const uint8_t *src) {
    uint32_t sa = src[3];
    if (sa == 0U) return;
    if (sa == 255U) {
        memcpy(dst, src, 4U);
        return;
    }
    uint32_t inv = 255U - sa;
    uint32_t b = (uint32_t)src[0] + ((uint32_t)dst[0] * inv + 127U) / 255U;
    uint32_t g = (uint32_t)src[1] + ((uint32_t)dst[1] * inv + 127U) / 255U;
    uint32_t r = (uint32_t)src[2] + ((uint32_t)dst[2] * inv + 127U) / 255U;
    uint32_t a = sa + ((uint32_t)dst[3] * inv + 127U) / 255U;
    dst[0] = (uint8_t)(b > 255U ? 255U : b);
    dst[1] = (uint8_t)(g > 255U ? 255U : g);
    dst[2] = (uint8_t)(r > 255U ? 255U : r);
    dst[3] = (uint8_t)(a > 255U ? 255U : a);
}

#ifndef SYLPHIRA_FFI_STANDALONE
static void sh_blit_framed_mem(
    const uint8_t *src, uint32_t sw, uint32_t sh,
    uint8_t *dst, uint32_t dw, uint32_t dh,
    int32_t framing
) {
    memset(dst, 0, (size_t)dw * (size_t)dh * 4U);
    uint32_t crop_x = 0U, crop_y = 0U, crop_w = sw, crop_h = sh;
    if (framing == 1 || framing == 2) {
        uint64_t vf_num = (framing == 2) ? 36ULL : 58ULL;
        uint32_t ch = (uint32_t)(((uint64_t)sh * vf_num + 50ULL) / 100ULL);
        if (ch < 1U) ch = 1U;
        if (ch > sh) ch = sh;
        uint32_t tw = (uint32_t)(((uint64_t)ch * (uint64_t)dw + ((uint64_t)dh / 2ULL)) / (uint64_t)dh);
        if (tw < 1U) tw = 1U;
        if (tw > sw) tw = sw;
        crop_x = (sw - tw) / 2U;
        crop_y = 0U;
        crop_w = tw;
        crop_h = ch;
    }
    uint32_t rw, rh;
    if ((uint64_t)dw * (uint64_t)crop_h <= (uint64_t)dh * (uint64_t)crop_w) {
        rw = dw;
        rh = (uint32_t)(((uint64_t)crop_h * (uint64_t)dw + ((uint64_t)crop_w / 2ULL)) / (uint64_t)crop_w);
    } else {
        rh = dh;
        rw = (uint32_t)(((uint64_t)crop_w * (uint64_t)dh + ((uint64_t)crop_h / 2ULL)) / (uint64_t)crop_h);
    }
    if (rw < 1U) rw = 1U;
    if (rw > dw) rw = dw;
    if (rh < 1U) rh = 1U;
    if (rh > dh) rh = dh;
    uint32_t left = (dw - rw) / 2U;
    uint32_t top = (dh - rh) / 2U;
    for (uint32_t y = 0U; y < rh; y++) {
        uint32_t sy_i = crop_y + (uint32_t)(((uint64_t)y * (uint64_t)crop_h) / (uint64_t)rh);
        for (uint32_t x = 0U; x < rw; x++) {
            uint32_t sx_i = crop_x + (uint32_t)(((uint64_t)x * (uint64_t)crop_w) / (uint64_t)rw);
            memcpy(
                dst + (((size_t)(y + top) * (size_t)dw + (size_t)(x + left)) * 4U),
                src + (((size_t)sy_i * (size_t)sw + (size_t)sx_i) * 4U),
                4U
            );
        }
    }
}
#endif

/* --- PNG Peek + APNG Decoder (acTL / fcTL / fdAT) --- */

static int sh_png_peek_mem(const uint8_t *data, size_t len, uint32_t *out_w, uint32_t *out_h) {
    static const uint8_t expect[16] = {
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 'I', 'H', 'D', 'R'
    };
    if (!data || len < 24U || memcmp(data, expect, 16U) != 0) return -1;
    uint32_t w = sh_get_be32(data + 16U);
    uint32_t h = sh_get_be32(data + 20U);
    if (w == 0U || h == 0U || w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM) return -2;
    *out_w = w;
    *out_h = h;
    return 0;
}

typedef struct {
    int active;
    uint32_t w, h, x_off, y_off;
    uint16_t delay_num, delay_den;
    uint8_t dispose_op, blend_op;
} ShApngFctl;

static int sh_apng_flush_frame(
    ShAnimImg *out, uint8_t *canvas, uint8_t *prev_canvas,
    const ShApngFctl *fctl, const uint8_t *zdata, size_t zlen,
    uint8_t depth, uint8_t ctype, uint8_t interlace,
    const uint8_t *plte, size_t plte_n, const uint8_t *trns, size_t trns_n,
    size_t *total_bytes
) {
    if (!fctl->active || zlen == 0U) return 0;
    uint32_t cw = out->w, ch = out->h;
    if (fctl->w == 0U || fctl->h == 0U ||
        fctl->x_off > cw || fctl->y_off > ch ||
        fctl->w > cw - fctl->x_off || fctl->h > ch - fctl->y_off) {
        return -1;
    }
    uint8_t *sub = sh_png_decode_raw_to_bgra(
        zdata, zlen, fctl->w, fctl->h, depth, ctype, interlace, plte, plte_n, trns, trns_n, 1
    );
    if (!sub) return -1;

    uint8_t disp = fctl->dispose_op;
    if (out->nframes == 0U && disp == 2U) disp = 1U;
    size_t cbytes = (size_t)cw * (size_t)ch * 4U;
    if (disp == 2U) memcpy(prev_canvas, canvas, cbytes);

    for (uint32_t y = 0U; y < fctl->h; y++) {
        uint8_t *drow = canvas + (((size_t)(fctl->y_off + y) * (size_t)cw + (size_t)fctl->x_off) * 4U);
        const uint8_t *srow = sub + ((size_t)y * (size_t)fctl->w * 4U);
        if (fctl->blend_op == 0U) {
            memcpy(drow, srow, (size_t)fctl->w * 4U);
        } else {
            for (uint32_t x = 0U; x < fctl->w; x++) {
                sh_blend_over_premul(drow + (size_t)x * 4U, srow + (size_t)x * 4U);
            }
        }
    }
    free(sub);

    uint8_t *snap = (uint8_t *)malloc(cbytes);
    if (!snap) return -1;
    memcpy(snap, canvas, cbytes);
    uint32_t den = (fctl->delay_den == 0U) ? 100U : (uint32_t)fctl->delay_den;
    uint32_t delay_ms = (uint32_t)(((uint64_t)fctl->delay_num * 1000ULL) / (uint64_t)den);
    if (delay_ms == 0U) delay_ms = 10U;
    if (sh_anim_push_frame(out, snap, delay_ms, total_bytes) != 0) return -1;

    if (disp == 1U) {
        for (uint32_t y = 0U; y < fctl->h; y++) {
            uint8_t *drow = canvas + (((size_t)(fctl->y_off + y) * (size_t)cw + (size_t)fctl->x_off) * 4U);
            memset(drow, 0, (size_t)fctl->w * 4U);
        }
    } else if (disp == 2U) {
        memcpy(canvas, prev_canvas, cbytes);
    }
    return 0;
}

static int sh_apng_decode_mem(const uint8_t *data, size_t len, ShAnimImg *out) {
    memset(out, 0, sizeof(*out));
    static const uint8_t sig[8] = {137, 80, 78, 71, 13, 10, 26, 10};
    if (!data || len < 33U || memcmp(data, sig, 8U) != 0) return -1;

    /* Check quickly for acTL chunk; if absent or <= 1 frame, decode as static PNG */
    int has_actl = 0;
    uint32_t actl_frames = 0U, actl_plays = 0U;
    size_t scan = 8U;
    while (scan + 12U <= len) {
        uint32_t clen = sh_get_be32(data + scan);
        if ((uint64_t)clen > (uint64_t)(len - scan - 12U)) return -1;
        const uint8_t *ct = data + scan + 4U;
        if (memcmp(ct, "acTL", 4U) == 0 && clen == 8U) {
            actl_frames = sh_get_be32(data + scan + 8U);
            actl_plays = sh_get_be32(data + scan + 12U);
            if (actl_frames > 1U) has_actl = 1;
            break;
        }
        if (memcmp(ct, "IEND", 4U) == 0) break;
        scan += 12U + (size_t)clen;
    }

    if (!has_actl) {
        uint32_t w = 0U, h = 0U;
        uint8_t *bgra = sh_png_decode_mem(data, len, &w, &h, 1);
        if (!bgra) return -1;
        out->w = w;
        out->h = h;
        size_t total = 0U;
        if (sh_anim_push_frame(out, bgra, 0U, &total) != 0) return -1;
        return 0;
    }

    uint32_t w = 0U, h = 0U;
    uint8_t depth = 0U, ctype = 0U, interlace = 0U;
    int got_ihdr = 0, seen_idat = 0, fctl_before_idat = 0;
    const uint8_t *plte = NULL; size_t plte_n = 0U;
    const uint8_t *trns = NULL; size_t trns_n = 0U;
    uint8_t *canvas = NULL, *prev_canvas = NULL;
    uint8_t *zbuf = NULL; size_t zlen = 0U;
    size_t total_bytes = 0U;
    ShApngFctl fctl;
    memset(&fctl, 0, sizeof(fctl));
    out->loop_count = actl_plays;

    size_t pos = 8U;
    while (pos + 12U <= len) {
        uint32_t clen = sh_get_be32(data + pos);
        if ((uint64_t)clen > (uint64_t)(len - pos - 12U)) goto fail;
        const uint8_t *ct = data + pos + 4U;
        const uint8_t *cd = data + pos + 8U;
        if (memcmp(ct, "IHDR", 4U) == 0 && clen == 13U) {
            w = sh_get_be32(cd);
            h = sh_get_be32(cd + 4U);
            depth = cd[8]; ctype = cd[9]; interlace = cd[12];
            if (cd[10] != 0 || cd[11] != 0 || w == 0U || h == 0U ||
                w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM || interlace > 1U ||
                (uint64_t)w * (uint64_t)h * 4ULL > SYL_MAX_TEX_BYTES) {
                goto fail;
            }
            out->w = w; out->h = h;
            size_t cbytes = (size_t)w * (size_t)h * 4U;
            canvas = (uint8_t *)calloc(1U, cbytes);
            prev_canvas = (uint8_t *)calloc(1U, cbytes);
            if (!canvas || !prev_canvas) goto fail;
            got_ihdr = 1;
        } else if (memcmp(ct, "PLTE", 4U) == 0) {
            if (clen % 3U != 0U) goto fail;
            plte = cd; plte_n = clen;
        } else if (memcmp(ct, "tRNS", 4U) == 0) {
            trns = cd; trns_n = clen;
        } else if (memcmp(ct, "fcTL", 4U) == 0 && clen == 26U) {
            if (!got_ihdr) goto fail;
            if (fctl.active && zlen > 0U) {
                if (sh_apng_flush_frame(out, canvas, prev_canvas, &fctl, zbuf, zlen,
                                        depth, ctype, interlace, plte, plte_n, trns, trns_n,
                                        &total_bytes) != 0) {
                    goto fail;
                }
                zlen = 0U;
            }
            if (!seen_idat) fctl_before_idat = 1;
            fctl.active = 1;
            fctl.w = sh_get_be32(cd + 4U);
            fctl.h = sh_get_be32(cd + 8U);
            fctl.x_off = sh_get_be32(cd + 12U);
            fctl.y_off = sh_get_be32(cd + 16U);
            fctl.delay_num = (uint16_t)(((uint16_t)cd[20] << 8) | (uint16_t)cd[21]);
            fctl.delay_den = (uint16_t)(((uint16_t)cd[22] << 8) | (uint16_t)cd[23]);
            fctl.dispose_op = cd[24];
            fctl.blend_op = cd[25];
            if (fctl.dispose_op > 2U || fctl.blend_op > 1U) goto fail;
        } else if (memcmp(ct, "IDAT", 4U) == 0) {
            seen_idat = 1;
            if (fctl_before_idat && fctl.active && clen > 0U) {
                if (zlen + (size_t)clen > SYL_MAX_TEX_BYTES) goto fail;
                uint8_t *nz = (uint8_t *)realloc(zbuf, zlen + (size_t)clen);
                if (!nz) goto fail;
                memcpy(nz + zlen, cd, (size_t)clen);
                zbuf = nz; zlen += (size_t)clen;
            }
        } else if (memcmp(ct, "fdAT", 4U) == 0 && clen >= 4U) {
            if (!fctl.active) goto fail;
            size_t dlen = (size_t)(clen - 4U);
            if (dlen > 0U) {
                if (zlen + dlen > SYL_MAX_TEX_BYTES) goto fail;
                uint8_t *nz = (uint8_t *)realloc(zbuf, zlen + dlen);
                if (!nz) goto fail;
                memcpy(nz + zlen, cd + 4U, dlen);
                zbuf = nz; zlen += dlen;
            }
        } else if (memcmp(ct, "IEND", 4U) == 0) {
            break;
        }
        pos += 12U + (size_t)clen;
    }

    if (got_ihdr && fctl.active && zlen > 0U) {
        if (sh_apng_flush_frame(out, canvas, prev_canvas, &fctl, zbuf, zlen,
                                depth, ctype, interlace, plte, plte_n, trns, trns_n,
                                &total_bytes) != 0) {
            goto fail;
        }
    }
    free(zbuf);
    free(canvas);
    free(prev_canvas);
    if (out->nframes == 0U) {
        sh_anim_free_contents(out);
        return -1;
    }
    return 0;

fail:
    free(zbuf);
    free(canvas);
    free(prev_canvas);
    sh_anim_free_contents(out);
    return -1;
}

/* --- GIF87a / GIF89a Decoder (LZW, GCE transparency/delays, disposal 0..3) --- */

static int sh_gif_peek_mem(const uint8_t *data, size_t len, uint32_t *out_w, uint32_t *out_h) {
    if (!data || len < 10U) return -1;
    if (memcmp(data, "GIF87a", 6U) != 0 && memcmp(data, "GIF89a", 6U) != 0) return -1;
    uint32_t w = sh_get_le16(data + 6U);
    uint32_t h = sh_get_le16(data + 8U);
    if (w == 0U || h == 0U || w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM) return -2;
    *out_w = w;
    *out_h = h;
    return 0;
}

static int sh_gif_skip_subblocks(const uint8_t *data, size_t len, size_t *pos) {
    while (*pos < len) {
        uint8_t n = data[(*pos)++];
        if (n == 0U) return 0;
        if ((size_t)n > len - *pos) return -1;
        *pos += (size_t)n;
    }
    return -1;
}

static int sh_gif_decode_lzw(
    const uint8_t *lzw, size_t lzw_len, uint8_t min_cs, uint8_t *out_px, size_t expected_px
) {
    if (min_cs < 1U || min_cs > 8U) return -1;
    int clear_code = 1 << min_cs;
    int eoi_code = clear_code + 1;
    int code_size = (int)min_cs + 1;
    int next_code = eoi_code + 1;
    int code_mask = (1 << code_size) - 1;

    int prefix[4096];
    uint8_t suffix[4096];
    uint8_t stack[4096];
    for (int i = 0; i < 4096; i++) {
        prefix[i] = -1;
        suffix[i] = (uint8_t)(i < clear_code ? i : 0);
    }

    size_t pos = 0U, out_pos = 0U;
    uint32_t bitbuf = 0U;
    int bitcnt = 0;
    int prev_code = -1;
    uint8_t first_char = 0U;

    while (out_pos < expected_px) {
        while (bitcnt < code_size) {
            if (pos >= lzw_len) return (out_pos > 0U) ? 0 : -1;
            bitbuf |= ((uint32_t)lzw[pos++]) << bitcnt;
            bitcnt += 8;
        }
        int code = (int)(bitbuf & (uint32_t)code_mask);
        bitbuf >>= code_size;
        bitcnt -= code_size;

        if (code == clear_code) {
            code_size = (int)min_cs + 1;
            next_code = eoi_code + 1;
            code_mask = (1 << code_size) - 1;
            prev_code = -1;
            continue;
        }
        if (code == eoi_code) break;

        int sp = 0;
        int cur = code;
        if (prev_code < 0) {
            if (code >= clear_code) return -1;
            out_px[out_pos++] = (uint8_t)code;
            prev_code = code;
            first_char = (uint8_t)code;
            continue;
        }
        if (cur == next_code) {
            if (next_code >= 4096) return -1;
            stack[sp++] = first_char;
            cur = prev_code;
        } else if (cur > next_code) {
            return -1;
        }
        while (cur >= clear_code && sp < 4096) {
            stack[sp++] = suffix[cur];
            cur = prefix[cur];
            if (cur < 0 || cur >= 4096) return -1;
        }
        if (sp >= 4096) return -1;
        first_char = suffix[cur];
        stack[sp++] = first_char;

        while (sp > 0 && out_pos < expected_px) {
            out_px[out_pos++] = stack[--sp];
        }
        if (next_code < 4096) {
            prefix[next_code] = prev_code;
            suffix[next_code] = first_char;
            next_code++;
            if (next_code >= (1 << code_size) && code_size < 12) {
                code_size++;
                code_mask = (1 << code_size) - 1;
            }
        }
        prev_code = code;
    }
    return 0;
}

static int sh_gif_decode_mem(const uint8_t *data, size_t len, ShAnimImg *out) {
    memset(out, 0, sizeof(*out));
    uint32_t w = 0U, h = 0U;
    if (sh_gif_peek_mem(data, len, &w, &h) != 0) return -1;
    if (len < 13U || (uint64_t)w * (uint64_t)h * 4ULL > SYL_MAX_TEX_BYTES) return -1;

    size_t pos = 10U;
    uint8_t gpacked = data[pos++];
    pos++; /* bg_idx */
    pos++; /* pixel aspect */

    const uint8_t *gct = NULL;
    size_t gct_entries = 0U;
    if (gpacked & 0x80U) {
        gct_entries = (size_t)1U << ((gpacked & 7U) + 1U);
        if (gct_entries * 3U > len - pos) return -1;
        gct = data + pos;
        pos += gct_entries * 3U;
    }

    size_t cbytes = (size_t)w * (size_t)h * 4U;
    uint8_t *canvas = (uint8_t *)calloc(1U, cbytes);
    uint8_t *prev_canvas = (uint8_t *)calloc(1U, cbytes);
    if (!canvas || !prev_canvas) {
        free(canvas);
        free(prev_canvas);
        return -1;
    }
    out->w = w;
    out->h = h;
    size_t total_bytes = 0U;

    uint8_t disposal = 0U, trans_flag = 0U, trans_idx = 0U;
    uint32_t delay_ms = 100U;

    while (pos < len) {
        uint8_t intro = data[pos++];
        if (intro == 0x3BU) break; /* trailer */
        if (intro == 0x21U) {
            if (pos >= len) goto fail;
            uint8_t label = data[pos++];
            if (label == 0xF9U) {
                if (pos >= len) goto fail;
                uint8_t bsz = data[pos++];
                if (bsz > len - pos) goto fail;
                if (bsz >= 4U) {
                    uint8_t gpk = data[pos];
                    disposal = (uint8_t)((gpk >> 2) & 7U);
                    trans_flag = (uint8_t)(gpk & 1U);
                    uint16_t dcs = sh_get_le16(data + pos + 1U);
                    delay_ms = (dcs == 0U) ? 100U : (uint32_t)dcs * 10U;
                    trans_idx = data[pos + 3U];
                }
                pos += bsz;
                if (sh_gif_skip_subblocks(data, len, &pos) != 0) goto fail;
            } else {
                if (sh_gif_skip_subblocks(data, len, &pos) != 0) goto fail;
            }
        } else if (intro == 0x2CU) {
            if (len - pos < 9U) goto fail;
            uint32_t left = sh_get_le16(data + pos);
            uint32_t top = sh_get_le16(data + pos + 2U);
            uint32_t iw = sh_get_le16(data + pos + 4U);
            uint32_t ih = sh_get_le16(data + pos + 6U);
            uint8_t lpacked = data[pos + 8U];
            pos += 9U;
            if (iw == 0U || ih == 0U || iw > SYL_MAX_TEX_DIM || ih > SYL_MAX_TEX_DIM) goto fail;
            if ((uint64_t)iw * (uint64_t)ih > (uint64_t)SYLPHIRA_MAX_SPRITE_PIXELS) goto fail;

            const uint8_t *pal = gct;
            size_t pal_entries = gct_entries;
            if (lpacked & 0x80U) {
                pal_entries = (size_t)1U << ((lpacked & 7U) + 1U);
                if (pal_entries * 3U > len - pos) goto fail;
                pal = data + pos;
                pos += pal_entries * 3U;
            }
            if (!pal || pos >= len) goto fail;
            uint8_t min_cs = data[pos++];

            uint8_t *lzw = NULL;
            size_t lzw_len = 0U, lzw_cap = 0U;
            for (;;) {
                if (pos >= len) { free(lzw); goto fail; }
                uint8_t bsz = data[pos++];
                if (bsz == 0U) break;
                if ((size_t)bsz > len - pos) { free(lzw); goto fail; }
                if (lzw_len + (size_t)bsz > 32U * 1024U * 1024U) { free(lzw); goto fail; }
                if (lzw_len + (size_t)bsz > lzw_cap) {
                    size_t ncap = lzw_cap ? lzw_cap * 2U : 4096U;
                    while (ncap < lzw_len + (size_t)bsz) ncap *= 2U;
                    uint8_t *nl = (uint8_t *)realloc(lzw, ncap);
                    if (!nl) { free(lzw); goto fail; }
                    lzw = nl; lzw_cap = ncap;
                }
                memcpy(lzw + lzw_len, data + pos, (size_t)bsz);
                lzw_len += (size_t)bsz;
                pos += (size_t)bsz;
            }

            size_t npx = (size_t)iw * (size_t)ih;
            uint8_t *indices = (uint8_t *)calloc(1U, npx);
            if (!indices) { free(lzw); goto fail; }
            int lrc = sh_gif_decode_lzw(lzw, lzw_len, min_cs, indices, npx);
            free(lzw);
            if (lrc != 0) { free(indices); goto fail; }

            if (disposal == 3U) memcpy(prev_canvas, canvas, cbytes);
            int interlace = (lpacked & 0x40U) != 0U;
            static const uint32_t pass_y0[4] = {0U, 4U, 2U, 1U};
            static const uint32_t pass_dy[4] = {8U, 8U, 4U, 2U};

            size_t src_row = 0U;
            int npass = interlace ? 4 : 1;
            for (int ps = 0; ps < npass; ps++) {
                uint32_t ystart = interlace ? pass_y0[ps] : 0U;
                uint32_t ystep = interlace ? pass_dy[ps] : 1U;
                for (uint32_t iy = ystart; iy < ih; iy += ystep) {
                    uint32_t cy = top + iy;
                    if (cy < h && src_row < ih) {
                        for (uint32_t ix = 0U; ix < iw; ix++) {
                            uint32_t cx = left + ix;
                            if (cx >= w) continue;
                            uint8_t ci = indices[src_row * (size_t)iw + (size_t)ix];
                            if (trans_flag && ci == trans_idx) continue;
                            if ((size_t)ci >= pal_entries) continue;
                            uint8_t *dst = canvas + ((size_t)cy * (size_t)w + (size_t)cx) * 4U;
                            dst[0] = pal[(size_t)ci * 3U + 2U]; /* B */
                            dst[1] = pal[(size_t)ci * 3U + 1U]; /* G */
                            dst[2] = pal[(size_t)ci * 3U + 0U]; /* R */
                            dst[3] = 255U;
                        }
                    }
                    src_row++;
                }
            }
            free(indices);

            uint8_t *snap = (uint8_t *)malloc(cbytes);
            if (!snap) goto fail;
            memcpy(snap, canvas, cbytes);
            if (sh_anim_push_frame(out, snap, delay_ms, &total_bytes) != 0) goto fail;

            if (disposal == 2U) {
                for (uint32_t iy = 0U; iy < ih; iy++) {
                    uint32_t cy = top + iy;
                    if (cy >= h) break;
                    uint32_t x0 = left;
                    if (x0 >= w) continue;
                    uint32_t cw_clip = (iw > w - x0) ? (w - x0) : iw;
                    memset(canvas + ((size_t)cy * (size_t)w + (size_t)x0) * 4U, 0, (size_t)cw_clip * 4U);
                }
            } else if (disposal == 3U) {
                memcpy(canvas, prev_canvas, cbytes);
            }
            disposal = 0U;
            trans_flag = 0U;
            trans_idx = 0U;
            delay_ms = 100U;
        } else {
            goto fail;
        }
    }

    free(canvas);
    free(prev_canvas);
    if (out->nframes == 0U) {
        sh_anim_free_contents(out);
        return -1;
    }
    return 0;

fail:
    free(canvas);
    free(prev_canvas);
    sh_anim_free_contents(out);
    return -1;
}

/* --- WebP VP8L Lossless Decoder (rejects lossy VP8 cleanly) --- */

static int sh_webp_find_vp8l(
    const uint8_t *data, size_t len, const uint8_t **out_chunk, size_t *out_len,
    uint32_t *out_w, uint32_t *out_h
) {
    if (!data || len < 12U) return -1;
    if (memcmp(data, "RIFF", 4U) != 0 || memcmp(data + 8U, "WEBP", 4U) != 0) return -1;
    size_t pos = 12U;
    int found = 0;
    while (pos + 8U <= len) {
        const uint8_t *tag = data + pos;
        uint32_t csz = sh_get_le32(data + pos + 4U);
        size_t padded = (size_t)csz + ((size_t)csz & 1U);
        if (pos + 8U + (size_t)csz > len) return -1;
        if (memcmp(tag, "VP8 ", 4U) == 0) {
            return -1; /* Lossy VP8 intentionally rejected */
        }
        if (memcmp(tag, "VP8L", 4U) == 0) {
            if (csz < 5U || data[pos + 8U] != 0x2FU) return -1;
            uint32_t bits = sh_get_le32(data + pos + 9U);
            uint32_t w = (bits & 0x3FFFU) + 1U;
            uint32_t h = ((bits >> 14) & 0x3FFFU) + 1U;
            uint32_t ver = (bits >> 29) & 7U;
            if (ver != 0U) return -1;
            if (w == 0U || h == 0U || w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM) return -2;
            if (out_chunk) *out_chunk = data + pos + 8U;
            if (out_len) *out_len = (size_t)csz;
            if (out_w) *out_w = w;
            if (out_h) *out_h = h;
            found = 1;
            break;
        }
        if (padded > len - (pos + 8U)) break;
        pos += 8U + padded;
    }
    return found ? 0 : -1;
}

typedef struct {
    const uint8_t *src;
    size_t len;
    size_t pos;
    uint64_t val;
    int bits;
    int err;
} ShLBit;

static void sh_lbit_fill(ShLBit *br) {
    while (br->bits <= 56 && br->pos < br->len) {
        br->val |= ((uint64_t)br->src[br->pos++]) << br->bits;
        br->bits += 8;
    }
}

static uint32_t sh_lbit_read(ShLBit *br, int n) {
    if (n == 0) return 0U;
    sh_lbit_fill(br);
    if (br->bits < n) {
        br->err = 1;
        return 0U;
    }
    uint32_t mask = (n == 32) ? 0xFFFFFFFFU : ((1U << n) - 1U);
    uint32_t out = (uint32_t)(br->val & (uint64_t)mask);
    br->val >>= n;
    br->bits -= n;
    return out;
}

typedef struct {
    int left;
    int right;
    int sym;
} ShHTNode;

typedef struct {
    ShHTNode *nodes;
    int count;
    int cap;
    int single_sym;
    int is_single;
} ShHTree;

static void sh_htree_free(ShHTree *t) {
    free(t->nodes);
    memset(t, 0, sizeof(*t));
}

static int sh_htree_add_node(ShHTree *t) {
    if (t->count >= t->cap) {
        int ncap = t->cap ? t->cap * 2 : 64;
        ShHTNode *nn = (ShHTNode *)realloc(t->nodes, (size_t)ncap * sizeof(ShHTNode));
        if (!nn) return -1;
        t->nodes = nn;
        t->cap = ncap;
    }
    int id = t->count++;
    t->nodes[id].left = -1;
    t->nodes[id].right = -1;
    t->nodes[id].sym = -1;
    return id;
}

static int sh_htree_build(ShHTree *t, const int *lengths, int alpha_size) {
    memset(t, 0, sizeof(*t));
    int count[16];
    memset(count, 0, sizeof(count));
    int nonzero = 0, last_nz = 0, max_len = 0;
    for (int i = 0; i < alpha_size; i++) {
        int l = lengths[i];
        if (l < 0 || l > 15) return -1;
        if (l > 0) {
            count[l]++;
            nonzero++;
            last_nz = i;
            if (l > max_len) max_len = l;
        }
    }
    if (nonzero == 0) return -1;
    if (nonzero == 1) {
        t->is_single = 1;
        t->single_sym = last_nz;
        return 0;
    }
    if (sh_htree_add_node(t) < 0) return -1;

    uint32_t next_code[16];
    uint32_t code = 0U;
    next_code[0] = 0U;
    for (int bits = 1; bits <= max_len; bits++) {
        code = (code + (uint32_t)count[bits - 1]) << 1;
        next_code[bits] = code;
    }
    for (int sym = 0; sym < alpha_size; sym++) {
        int l = lengths[sym];
        if (l == 0) continue;
        uint32_t c = next_code[l]++;
        if (c >= (1U << l)) { sh_htree_free(t); return -1; }
        int cur = 0;
        for (int b = l - 1; b >= 0; b--) {
            int bit = (int)((c >> b) & 1U);
            int nxt = bit ? t->nodes[cur].right : t->nodes[cur].left;
            if (nxt < 0) {
                nxt = sh_htree_add_node(t);
                if (nxt < 0) { sh_htree_free(t); return -1; }
                if (bit) t->nodes[cur].right = nxt;
                else t->nodes[cur].left = nxt;
            }
            cur = nxt;
        }
        t->nodes[cur].sym = sym;
    }
    return 0;
}

static int sh_htree_read(ShLBit *br, const ShHTree *t) {
    if (t->is_single) return t->single_sym;
    if (!t->nodes) { br->err = 1; return 0; }
    int cur = 0;
    while (cur >= 0) {
        if (t->nodes[cur].sym >= 0) return t->nodes[cur].sym;
        uint32_t bit = sh_lbit_read(br, 1);
        if (br->err) return 0;
        cur = bit ? t->nodes[cur].right : t->nodes[cur].left;
    }
    br->err = 1;
    return 0;
}

static int sh_vp8l_read_huffman_code(ShLBit *br, int alpha_size, ShHTree *out) {
    memset(out, 0, sizeof(*out));
    int *lengths = (int *)calloc((size_t)alpha_size, sizeof(int));
    if (!lengths) return -1;
    uint32_t simple = sh_lbit_read(br, 1);
    if (br->err) { free(lengths); return -1; }
    if (simple) {
        int num_syms = (int)sh_lbit_read(br, 1) + 1;
        int is_first_8 = (int)sh_lbit_read(br, 1);
        int sym0 = (int)sh_lbit_read(br, is_first_8 ? 8 : 1);
        if (br->err || sym0 >= alpha_size) { free(lengths); return -1; }
        lengths[sym0] = 1;
        if (num_syms == 2) {
            int sym1 = (int)sh_lbit_read(br, 8);
            if (br->err || sym1 >= alpha_size) { free(lengths); return -1; }
            lengths[sym1] = 1;
        }
        int rc = sh_htree_build(out, lengths, alpha_size);
        free(lengths);
        return rc;
    }
    static const int cl_order[19] = {
        17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
    };
    int cl_lens[19];
    memset(cl_lens, 0, sizeof(cl_lens));
    int num_cl = (int)sh_lbit_read(br, 4) + 4;
    if (br->err || num_cl > 19) { free(lengths); return -1; }
    for (int i = 0; i < num_cl; i++) {
        cl_lens[cl_order[i]] = (int)sh_lbit_read(br, 3);
    }
    ShHTree cl_tree;
    if (br->err || sh_htree_build(&cl_tree, cl_lens, 19) != 0) {
        free(lengths);
        return -1;
    }
    int max_sym = alpha_size;
    if (sh_lbit_read(br, 1)) {
        int lbits = 2 + 2 * (int)sh_lbit_read(br, 3);
        max_sym = 2 + (int)sh_lbit_read(br, lbits);
        if (br->err || max_sym > alpha_size) {
            sh_htree_free(&cl_tree);
            free(lengths);
            return -1;
        }
    }
    int sym = 0, prev_len = 8;
    while (sym < alpha_size && max_sym > 0) {
        int code = sh_htree_read(br, &cl_tree);
        if (br->err) break;
        max_sym--;
        if (code < 16) {
            lengths[sym++] = code;
            if (code != 0) prev_len = code;
        } else {
            int val = (code == 16) ? prev_len : 0;
            int rep = (code == 16) ? (3 + (int)sh_lbit_read(br, 2))
                    : (code == 17) ? (3 + (int)sh_lbit_read(br, 3))
                                   : (11 + (int)sh_lbit_read(br, 7));
            if (br->err || sym + rep > alpha_size) {
                sh_htree_free(&cl_tree);
                free(lengths);
                return -1;
            }
            for (int r = 0; r < rep; r++) lengths[sym++] = val;
        }
    }
    sh_htree_free(&cl_tree);
    int rc = br->err ? -1 : sh_htree_build(out, lengths, alpha_size);
    free(lengths);
    return rc;
}

static uint32_t sh_vp8l_add_px(uint32_t a, uint32_t b) {
    uint32_t al = ((a >> 24) + (b >> 24)) & 0xFFU;
    uint32_t r = ((a >> 16) + (b >> 16)) & 0xFFU;
    uint32_t g = ((a >> 8) + (b >> 8)) & 0xFFU;
    uint32_t bl = (a + b) & 0xFFU;
    return (al << 24) | (r << 16) | (g << 8) | bl;
}

static int sh_vp8l_avg2(int a, int b) { return (a + b) / 2; }

static uint32_t sh_vp8l_avg2_px(uint32_t a, uint32_t b) {
    uint32_t al = (((a >> 24) & 0xFFU) + ((b >> 24) & 0xFFU)) >> 1;
    uint32_t r = (((a >> 16) & 0xFFU) + ((b >> 16) & 0xFFU)) >> 1;
    uint32_t g = (((a >> 8) & 0xFFU) + ((b >> 8) & 0xFFU)) >> 1;
    uint32_t bl = ((a & 0xFFU) + (b & 0xFFU)) >> 1;
    return (al << 24) | (r << 16) | (g << 8) | bl;
}

static uint32_t sh_vp8l_clamp_add_sub(uint32_t a, uint32_t b, uint32_t c) {
    int out[4];
    for (int i = 0; i < 4; i++) {
        int shift = i * 8;
        int va = (int)((a >> shift) & 0xFFU);
        int vb = (int)((b >> shift) & 0xFFU);
        int vc = (int)((c >> shift) & 0xFFU);
        int v = va + vb - vc;
        out[i] = (v < 0) ? 0 : (v > 255) ? 255 : v;
    }
    return ((uint32_t)out[3] << 24) | ((uint32_t)out[2] << 16) | ((uint32_t)out[1] << 8) | (uint32_t)out[0];
}

static uint32_t sh_vp8l_clamp_add_sub_half(uint32_t a, uint32_t b) {
    int out[4];
    for (int i = 0; i < 4; i++) {
        int shift = i * 8;
        int va = (int)((a >> shift) & 0xFFU);
        int vb = (int)((b >> shift) & 0xFFU);
        int v = va + (va - vb) / 2;
        out[i] = (v < 0) ? 0 : (v > 255) ? 255 : v;
    }
    return ((uint32_t)out[3] << 24) | ((uint32_t)out[2] << 16) | ((uint32_t)out[1] << 8) | (uint32_t)out[0];
}

static uint32_t sh_vp8l_select_px(uint32_t a, uint32_t b, uint32_t c) {
    int pa = 0, pb = 0;
    for (int i = 0; i < 4; i++) {
        int shift = i * 8;
        int va = (int)((a >> shift) & 0xFFU);
        int vb = (int)((b >> shift) & 0xFFU);
        int vc = (int)((c >> shift) & 0xFFU);
        int da = vb - vc; if (da < 0) da = -da;
        int db = va - vc; if (db < 0) db = -db;
        pa += da;
        pb += db;
    }
    return (pa <= pb) ? a : b;
}

static int8_t sh_vp8l_color_delta(uint8_t t, uint8_t c) {
    int prod = (int)(int8_t)t * (int)(int8_t)c;
    return (int8_t)(prod >> 5);
}

typedef struct {
    int type;
    uint32_t bits;
    uint32_t xsize;
    uint32_t ysize;
    uint32_t *data;
} ShVp8lTransform;

static uint32_t sh_vp8l_sub_size(uint32_t size, uint32_t bits) {
    return (size + (1U << bits) - 1U) >> bits;
}

static uint32_t sh_vp8l_prefix_val(ShLBit *br, int prefix_code) {
    if (prefix_code < 4) return (uint32_t)(prefix_code + 1);
    int extra = (prefix_code - 2) >> 1;
    uint32_t offset = (uint32_t)(2 + (prefix_code & 1)) << extra;
    return offset + sh_lbit_read(br, extra) + 1U;
}

static int sh_vp8l_distance_to_offset(int dist_code, uint32_t xsize) {
    static const int8_t dmap[120][2] = {
        {0,1},{1,0},{1,1},{-1,1},{0,2},{2,0},{1,2},{-1,2},{2,1},{-2,1},{2,2},{-2,2},
        {0,3},{3,0},{1,3},{-1,3},{3,1},{-3,1},{2,3},{-2,3},{3,2},{-3,2},{0,4},{4,0},
        {1,4},{-1,4},{4,1},{-4,1},{3,3},{-3,3},{2,4},{-2,4},{4,2},{-4,2},{0,5},{3,4},
        {-3,4},{4,3},{-4,3},{5,0},{1,5},{-1,5},{5,1},{-5,1},{2,5},{-2,5},{5,2},{-5,2},
        {4,4},{-4,4},{3,5},{-3,5},{5,3},{-5,3},{0,6},{6,0},{1,6},{-1,6},{6,1},{-6,1},
        {2,6},{-2,6},{6,2},{-6,2},{4,5},{-4,5},{5,4},{-5,4},{3,6},{-3,6},{6,3},{-6,3},
        {0,7},{7,0},{1,7},{-1,7},{5,5},{-5,5},{7,1},{-7,1},{4,6},{-4,6},{6,4},{-6,4},
        {2,7},{-2,7},{7,2},{-7,2},{3,7},{-3,7},{7,3},{-7,3},{5,6},{-5,6},{6,5},{-6,5},
        {8,0},{4,7},{-4,7},{7,4},{-7,4},{8,1},{8,2},{6,6},{-6,6},{8,3},{5,7},{-5,7},
        {7,5},{-7,5},{8,4},{6,7},{-6,7},{7,6},{-7,6},{8,5},{7,7},{-7,7},{8,6},{8,7}
    };
    if (dist_code > 120) return dist_code - 120;
    int xi = dmap[dist_code - 1][0];
    int yi = dmap[dist_code - 1][1];
    int off = xi + yi * (int)xsize;
    return (off < 1) ? 1 : off;
}

static uint32_t *sh_vp8l_decode_image_data(
    ShLBit *br, uint32_t w, uint32_t h, int top_level
) {
    ShVp8lTransform tr[4];
    memset(tr, 0, sizeof(tr));
    int ntr = 0;
    uint32_t cur_w = w;
    uint32_t *cache = NULL;
    uint32_t *huff_img = NULL;

    if (top_level) {
        int seen_mask = 0;
        while (sh_lbit_read(br, 1)) {
            if (br->err || ntr >= 4) goto fail;
            int ttype = (int)sh_lbit_read(br, 2);
            if (br->err || (seen_mask & (1 << ttype))) goto fail;
            seen_mask |= (1 << ttype);
            tr[ntr].type = ttype;
            if (ttype == 0 || ttype == 1) {
                tr[ntr].bits = sh_lbit_read(br, 3) + 2U;
                tr[ntr].xsize = sh_vp8l_sub_size(cur_w, tr[ntr].bits);
                tr[ntr].ysize = sh_vp8l_sub_size(h, tr[ntr].bits);
                tr[ntr].data = sh_vp8l_decode_image_data(br, tr[ntr].xsize, tr[ntr].ysize, 0);
                if (!tr[ntr].data) goto fail;
            } else if (ttype == 3) {
                uint32_t pal_sz = sh_lbit_read(br, 8) + 1U;
                tr[ntr].xsize = pal_sz;
                tr[ntr].ysize = 1U;
                tr[ntr].data = sh_vp8l_decode_image_data(br, pal_sz, 1U, 0);
                if (!tr[ntr].data) goto fail;
                for (uint32_t i = 1U; i < pal_sz; i++) {
                    tr[ntr].data[i] = sh_vp8l_add_px(tr[ntr].data[i], tr[ntr].data[i - 1U]);
                }
                tr[ntr].bits = (pal_sz <= 2U) ? 3U : (pal_sz <= 4U) ? 2U : (pal_sz <= 16U) ? 1U : 0U;
                cur_w = sh_vp8l_sub_size(cur_w, tr[ntr].bits);
            }
            ntr++;
        }
    }

    int cc_bits = 0;
    int cache_size = 0;
    if (sh_lbit_read(br, 1)) {
        cc_bits = (int)sh_lbit_read(br, 4);
        if (br->err || cc_bits < 1 || cc_bits > 11) goto fail;
        cache_size = 1 << cc_bits;
        cache = (uint32_t *)calloc((size_t)cache_size, sizeof(uint32_t));
        if (!cache) goto fail;
    }

    uint32_t huff_bits = 0U, huff_xsize = 1U;
    int num_groups = 1;
    if (top_level && sh_lbit_read(br, 1)) {
        huff_bits = sh_lbit_read(br, 3) + 2U;
        huff_xsize = sh_vp8l_sub_size(cur_w, huff_bits);
        uint32_t huff_ysize = sh_vp8l_sub_size(h, huff_bits);
        huff_img = sh_vp8l_decode_image_data(br, huff_xsize, huff_ysize, 0);
        if (!huff_img) goto fail;
        int max_g = 0;
        for (size_t i = 0U; i < (size_t)huff_xsize * (size_t)huff_ysize; i++) {
            int g = (int)((huff_img[i] >> 8) & 0xFFFFU);
            if (g > max_g) max_g = g;
        }
        num_groups = max_g + 1;
    }

    ShHTree *groups = (ShHTree *)calloc((size_t)num_groups * 5U, sizeof(ShHTree));
    if (!groups) goto fail;
    for (int g = 0; g < num_groups; g++) {
        int sizes[5] = { 256 + 24 + cache_size, 256, 256, 256, 40 };
        for (int k = 0; k < 5; k++) {
            if (sh_vp8l_read_huffman_code(br, sizes[k], &groups[g * 5 + k]) != 0) {
                for (int j = 0; j < num_groups * 5; j++) sh_htree_free(&groups[j]);
                free(groups);
                goto fail;
            }
        }
    }

    size_t npx = (size_t)cur_w * (size_t)h;
    uint32_t *pixels = (uint32_t *)calloc(npx, sizeof(uint32_t));
    if (!pixels) {
        for (int j = 0; j < num_groups * 5; j++) sh_htree_free(&groups[j]);
        free(groups);
        goto fail;
    }

    uint32_t mask = huff_img ? ((1U << huff_bits) - 1U) : 0U;
    size_t i = 0U;
    uint32_t x = 0U, y = 0U;
    while (i < npx) {
        int gid = 0;
        if (huff_img) {
            uint32_t hy = y >> huff_bits;
            uint32_t hx = x >> huff_bits;
            gid = (int)((huff_img[(size_t)hy * (size_t)huff_xsize + (size_t)hx] >> 8) & 0xFFFFU);
        }
        (void)mask;
        ShHTree *hg = &groups[gid * 5];
        int sym = sh_htree_read(br, &hg[0]);
        if (br->err) break;
        if (sym < 256) {
            uint32_t r = (uint32_t)sh_htree_read(br, &hg[1]) & 0xFFU;
            uint32_t b = (uint32_t)sh_htree_read(br, &hg[2]) & 0xFFU;
            uint32_t a = (uint32_t)sh_htree_read(br, &hg[3]) & 0xFFU;
            if (br->err) break;
            uint32_t px = (a << 24) | (r << 16) | ((uint32_t)sym << 8) | b;
            pixels[i++] = px;
            if (cache) cache[(0x1e35a7bdU * px) >> (32 - cc_bits)] = px;
            if (++x == cur_w) { x = 0U; y++; }
        } else if (sym < 280) {
            uint32_t copy_len = sh_vp8l_prefix_val(br, sym - 256);
            int dsym = sh_htree_read(br, &hg[4]);
            if (br->err) break;
            int dcode = (int)sh_vp8l_prefix_val(br, dsym);
            int dist = sh_vp8l_distance_to_offset(dcode, cur_w);
            if ((size_t)dist > i || i + (size_t)copy_len > npx) { br->err = 1; break; }
            for (uint32_t c = 0U; c < copy_len; c++) {
                uint32_t px = pixels[i - (size_t)dist];
                pixels[i++] = px;
                if (cache) cache[(0x1e35a7bdU * px) >> (32 - cc_bits)] = px;
                if (++x == cur_w) { x = 0U; y++; }
            }
        } else {
            int idx = sym - 280;
            if (!cache || idx < 0 || idx >= cache_size) { br->err = 1; break; }
            uint32_t px = cache[idx];
            pixels[i++] = px;
            if (cache) cache[(0x1e35a7bdU * px) >> (32 - cc_bits)] = px;
            if (++x == cur_w) { x = 0U; y++; }
        }
    }

    for (int j = 0; j < num_groups * 5; j++) sh_htree_free(&groups[j]);
    free(groups);
    free(cache);
    free(huff_img);
    if (br->err) {
        free(pixels);
        for (int t = 0; t < ntr; t++) free(tr[t].data);
        return NULL;
    }

    /* Inverse transforms in reverse order */
    uint32_t iw = cur_w;
    for (int t = ntr - 1; t >= 0; t--) {
        if (tr[t].type == 3) {
            uint32_t *out_px = (uint32_t *)malloc((size_t)w * (size_t)h * sizeof(uint32_t));
            if (!out_px) { free(pixels); for (int k = 0; k < ntr; k++) free(tr[k].data); return NULL; }
            uint32_t bits = tr[t].bits;
            uint32_t pmask = (bits == 0U) ? 0xFFU : ((1U << (8U >> bits)) - 1U);
            uint32_t per = 1U << bits;
            uint32_t sh_step = 8U >> bits;
            uint32_t psize = tr[t].xsize;
            for (uint32_t ry = 0U; ry < h; ry++) {
                for (uint32_t rx = 0U; rx < w; rx++) {
                    uint32_t packed = (pixels[(size_t)ry * (size_t)iw + (size_t)(rx >> bits)] >> 8) & 0xFFU;
                    uint32_t idx = (bits == 0U) ? packed : ((packed >> ((rx & (per - 1U)) * sh_step)) & pmask);
                    out_px[(size_t)ry * (size_t)w + (size_t)rx] = (idx < psize) ? tr[t].data[idx] : 0U;
                }
            }
            free(pixels);
            pixels = out_px;
            iw = w;
        } else if (tr[t].type == 2) {
            for (size_t p = 0U; p < (size_t)iw * (size_t)h; p++) {
                uint32_t px = pixels[p];
                uint32_t g = (px >> 8) & 0xFFU;
                uint32_t r = ((px >> 16) + g) & 0xFFU;
                uint32_t b = (px + g) & 0xFFU;
                pixels[p] = (px & 0xFF00FF00U) | (r << 16) | b;
            }
        } else if (tr[t].type == 1) {
            uint32_t bshift = tr[t].bits;
            for (uint32_t ry = 0U; ry < h; ry++) {
                uint32_t ty = ry >> bshift;
                for (uint32_t rx = 0U; rx < iw; rx++) {
                    uint32_t tx = rx >> bshift;
                    uint32_t mult = tr[t].data[(size_t)ty * (size_t)tr[t].xsize + (size_t)tx];
                    uint8_t g_to_r = (uint8_t)(mult & 0xFFU);
                    uint8_t g_to_b = (uint8_t)((mult >> 8) & 0xFFU);
                    uint8_t r_to_b = (uint8_t)((mult >> 16) & 0xFFU);
                    uint32_t px = pixels[(size_t)ry * (size_t)iw + (size_t)rx];
                    uint8_t g = (uint8_t)((px >> 8) & 0xFFU);
                    uint8_t r = (uint8_t)((px >> 16) & 0xFFU);
                    uint8_t b = (uint8_t)(px & 0xFFU);
                    r = (uint8_t)(r + sh_vp8l_color_delta(g_to_r, g));
                    b = (uint8_t)(b + sh_vp8l_color_delta(g_to_b, g) + sh_vp8l_color_delta(r_to_b, r));
                    pixels[(size_t)ry * (size_t)iw + (size_t)rx] = (px & 0xFF00FF00U) | ((uint32_t)r << 16) | (uint32_t)b;
                }
            }
        } else if (tr[t].type == 0) {
            uint32_t bshift = tr[t].bits;
            for (uint32_t ry = 0U; ry < h; ry++) {
                for (uint32_t rx = 0U; rx < iw; rx++) {
                    uint32_t pred;
                    if (ry == 0U && rx == 0U) {
                        pred = 0xFF000000U;
                    } else if (ry == 0U) {
                        pred = pixels[rx - 1U];
                    } else if (rx == 0U) {
                        pred = pixels[(size_t)(ry - 1U) * (size_t)iw];
                    } else {
                        uint32_t ty = ry >> bshift, tx = rx >> bshift;
                        int mode = (int)((tr[t].data[(size_t)ty * (size_t)tr[t].xsize + (size_t)tx] >> 8) & 0xFFU);
                        uint32_t l = pixels[(size_t)ry * (size_t)iw + (size_t)(rx - 1U)];
                        uint32_t top = pixels[(size_t)(ry - 1U) * (size_t)iw + (size_t)rx];
                        uint32_t tl = pixels[(size_t)(ry - 1U) * (size_t)iw + (size_t)(rx - 1U)];
                        uint32_t trp = (rx + 1U < iw) ? pixels[(size_t)(ry - 1U) * (size_t)iw + (size_t)(rx + 1U)]
                                                      : pixels[(size_t)ry * (size_t)iw];
                        switch (mode) {
                            case 0: pred = 0xFF000000U; break;
                            case 1: pred = l; break;
                            case 2: pred = top; break;
                            case 3: pred = trp; break;
                            case 4: pred = tl; break;
                            case 5: pred = sh_vp8l_avg2_px(sh_vp8l_avg2_px(l, trp), top); break;
                            case 6: pred = sh_vp8l_avg2_px(l, tl); break;
                            case 7: pred = sh_vp8l_avg2_px(l, top); break;
                            case 8: pred = sh_vp8l_avg2_px(tl, top); break;
                            case 9: pred = sh_vp8l_avg2_px(top, trp); break;
                            case 10: pred = sh_vp8l_avg2_px(sh_vp8l_avg2_px(l, tl), sh_vp8l_avg2_px(top, trp)); break;
                            case 11: pred = sh_vp8l_select_px(l, top, tl); break;
                            case 12: pred = sh_vp8l_clamp_add_sub(l, top, tl); break;
                            case 13: pred = sh_vp8l_clamp_add_sub_half(sh_vp8l_avg2_px(l, top), tl); break;
                            default: pred = 0xFF000000U; break;
                        }
                    }
                    pixels[(size_t)ry * (size_t)iw + (size_t)rx] =
                        sh_vp8l_add_px(pixels[(size_t)ry * (size_t)iw + (size_t)rx], pred);
                }
            }
        }
        free(tr[t].data);
        tr[t].data = NULL;
    }
    (void)sh_vp8l_avg2;
    return pixels;

fail:
    free(cache);
    free(huff_img);
    for (int t = 0; t < 4; t++) free(tr[t].data);
    return NULL;
}

static int sh_webp_vp8l_decode_mem(const uint8_t *data, size_t len, ShAnimImg *out) {
    memset(out, 0, sizeof(*out));
    const uint8_t *chunk = NULL;
    size_t clen = 0U;
    uint32_t w = 0U, h = 0U;
    if (sh_webp_find_vp8l(data, len, &chunk, &clen, &w, &h) != 0 || clen < 5U) return -1;
    if ((uint64_t)w * (uint64_t)h * 4ULL > SYL_MAX_TEX_BYTES) return -1;

    ShLBit br;
    memset(&br, 0, sizeof(br));
    br.src = chunk + 5U;
    br.len = clen - 5U;
    uint32_t *argb = sh_vp8l_decode_image_data(&br, w, h, 1);
    if (!argb) return -1;

    size_t npx = (size_t)w * (size_t)h;
    uint8_t *bgra = (uint8_t *)malloc(npx * 4U);
    if (!bgra) { free(argb); return -1; }
    for (size_t i = 0U; i < npx; i++) {
        uint32_t p = argb[i];
        uint8_t a = (uint8_t)((p >> 24) & 0xFFU);
        uint8_t r = (uint8_t)((p >> 16) & 0xFFU);
        uint8_t g = (uint8_t)((p >> 8) & 0xFFU);
        uint8_t b = (uint8_t)(p & 0xFFU);
        bgra[i * 4U + 0U] = sh_premul(b, a);
        bgra[i * 4U + 1U] = sh_premul(g, a);
        bgra[i * 4U + 2U] = sh_premul(r, a);
        bgra[i * 4U + 3U] = a;
    }
    free(argb);
    out->w = w;
    out->h = h;
    size_t total = 0U;
    if (sh_anim_push_frame(out, bgra, 0U, &total) != 0) return -1;
    return 0;
}

/* --- Unified Format Peek & Animated Decode Dispatcher --- */

static int sh_img_peek_mem(const uint8_t *data, size_t len, uint32_t *out_w, uint32_t *out_h) {
    if (!data || len < 10U) return -1;
    if (data[0] == 137U) return sh_png_peek_mem(data, len, out_w, out_h);
    if (memcmp(data, "GIF", 3U) == 0) return sh_gif_peek_mem(data, len, out_w, out_h);
    if (len >= 12U && memcmp(data, "RIFF", 4U) == 0 && memcmp(data + 8U, "WEBP", 4U) == 0) {
        return sh_webp_find_vp8l(data, len, NULL, NULL, out_w, out_h);
    }
    return -1;
}

static int sh_img_peek_file_cstr(const char *path, uint32_t *out_w, uint32_t *out_h) {
    if (!path) return -1;
    FILE *fp = fopen(path, "rb");
    if (!fp) return -1;
    uint8_t hdr[256];
    size_t got = fread(hdr, 1U, sizeof(hdr), fp);
    fclose(fp);
    if (got < 10U) return -1;
    if (got >= 12U && memcmp(hdr, "RIFF", 4U) == 0 && memcmp(hdr + 8U, "WEBP", 4U) == 0) {
        int rc = sh_webp_find_vp8l(hdr, got, NULL, NULL, out_w, out_h);
        if (rc == 0 || rc == -2) return rc;
        size_t flen = 0U;
        uint8_t *fb = sh_read_file_all_cstr(path, SYL_MAX_TEX_BYTES, &flen);
        if (!fb) return -1;
        rc = sh_webp_find_vp8l(fb, flen, NULL, NULL, out_w, out_h);
        free(fb);
        return rc;
    }
    return sh_img_peek_mem(hdr, got, out_w, out_h);
}

static int sh_anim_decode_mem(const uint8_t *data, size_t len, ShAnimImg *out) {
    if (!data || len < 10U) return -1;
    if (data[0] == 137U) return sh_apng_decode_mem(data, len, out);
    if (memcmp(data, "GIF", 3U) == 0) return sh_gif_decode_mem(data, len, out);
    if (len >= 12U && memcmp(data, "RIFF", 4U) == 0 && memcmp(data + 8U, "WEBP", 4U) == 0) {
        return sh_webp_vp8l_decode_mem(data, len, out);
    }
    return -1;
}

static int sh_anim_decode_file_cstr(const char *path, ShAnimImg *out) {
    size_t flen = 0U;
    uint8_t *fb = sh_read_file_all_cstr(path, SYL_MAX_TEX_BYTES, &flen);
    if (!fb) return -1;
    int rc = sh_anim_decode_mem(fb, flen, out);
    free(fb);
    return rc;
}

#ifndef SYLPHIRA_FFI_STANDALONE

typedef struct {
    int in_use;
    ShAnimImg img;
} ShAnimSlot;

static ShAnimSlot g_anim_slots[SYL_MAX_ANIMS];

int32_t syl_img_peek_size(int32_t path_h, int32_t out_wh_h) {
    if (out_wh_h <= 0 || r4_len(out_wh_h) < 8) return -1;
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return -1;
    uint32_t w = 0U, h = 0U;
    int rc = sh_img_peek_file_cstr(p, &w, &h);
    free(p);
    if (rc != 0) return rc;
    (void)r4_set32(out_wh_h, 0, (int32_t)w);
    (void)r4_set32(out_wh_h, 1, (int32_t)h);
    return 0;
}

int32_t syl_anim_open(int32_t path_h, int32_t out_wh_h) {
    if (out_wh_h <= 0 || r4_len(out_wh_h) < 8) return 0;
    int slot = -1;
    for (int i = 0; i < SYL_MAX_ANIMS; i++) {
        if (!g_anim_slots[i].in_use) { slot = i; break; }
    }
    if (slot < 0) return 0;
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return 0;
    memset(&g_anim_slots[slot].img, 0, sizeof(ShAnimImg));
    int rc = sh_anim_decode_file_cstr(p, &g_anim_slots[slot].img);
    free(p);
    if (rc != 0 || g_anim_slots[slot].img.nframes == 0U) {
        sh_anim_free_contents(&g_anim_slots[slot].img);
        return 0;
    }
    g_anim_slots[slot].in_use = 1;
    g_syl_live_scenes++;
    (void)r4_set32(out_wh_h, 0, (int32_t)g_anim_slots[slot].img.w);
    (void)r4_set32(out_wh_h, 1, (int32_t)g_anim_slots[slot].img.h);
    return slot + 1;
}

int32_t syl_anim_free(int32_t aid) {
    if (aid <= 0 || aid > SYL_MAX_ANIMS) return 0;
    ShAnimSlot *s = &g_anim_slots[aid - 1];
    if (!s->in_use) return 0;
    sh_anim_free_contents(&s->img);
    s->in_use = 0;
    g_syl_live_scenes--;
    return 0;
}

int32_t syl_anim_frame_count(int32_t aid) {
    if (aid <= 0 || aid > SYL_MAX_ANIMS) return 0;
    ShAnimSlot *s = &g_anim_slots[aid - 1];
    if (!s->in_use) return 0;
    return (int32_t)s->img.nframes;
}

int32_t syl_anim_frame_delay_ms(int32_t aid, int32_t idx) {
    if (aid <= 0 || aid > SYL_MAX_ANIMS || idx < 0) return 0;
    ShAnimSlot *s = &g_anim_slots[aid - 1];
    if (!s->in_use || (uint32_t)idx >= s->img.nframes) return 0;
    return (int32_t)s->img.frames[idx].delay_ms;
}

int32_t syl_anim_blit_framed(
    int32_t aid, int32_t idx, int32_t dst_h, int32_t dw, int32_t dh, int32_t framing
) {
    if (aid <= 0 || aid > SYL_MAX_ANIMS || dst_h <= 0 || dw <= 0 || dh <= 0) return -1;
    ShAnimSlot *s = &g_anim_slots[aid - 1];
    if (!s->in_use || s->img.nframes == 0U) return -1;
    uint32_t fi = (idx >= 0 && (uint32_t)idx < s->img.nframes) ? (uint32_t)idx : 0U;
    size_t dneed = (size_t)dw * (size_t)dh * 4U;
    if ((size_t)r4_len(dst_h) < dneed) return -1;
    uint8_t *dst = (uint8_t *)malloc(dneed);
    if (!dst) return -1;
    sh_blit_framed_mem(
        s->img.frames[fi].bgra, s->img.w, s->img.h, dst, (uint32_t)dw, (uint32_t)dh, framing
    );
    sh_write_bytes(dst_h, dst, dneed);
    free(dst);
    return 0;
}

/* Strictly gated on validated SYLPHIRA_CUBISM_CORE_PATH; never auto-loads untrusted binaries. */
int32_t syl_cubism_probe(int32_t core_path_h, int32_t out_info_h) {
    char *req = sh_dup_cstr(core_path_h, NULL);
    uint32_t ver = 0U, moc_ver = 0U;
    int full_abi = 0;
    int rc = sh_cubism_probe_cstr(req, &ver, &moc_ver, &full_abi);
    free(req);
    if (out_info_h > 0 && r4_len(out_info_h) >= 8) {
        (void)r4_set32(out_info_h, 0, (int32_t)ver);
        (void)r4_set32(out_info_h, 1, (int32_t)moc_ver);
        if (r4_len(out_info_h) >= 12) {
            (void)r4_set32(out_info_h, 2, (int32_t)full_abi);
        }
    }
    return (int32_t)rc;
}

int32_t syl_png_peek_size(int32_t path_h, int32_t out_wh_h) {
    if (out_wh_h <= 0 || r4_len(out_wh_h) < 8) return -1;
    char *p = sh_dup_cstr(path_h, NULL);
    if (!p) return -1;
    FILE *fp = fopen(p, "rb");
    free(p);
    if (!fp) return -1;
    uint8_t hdr[24];
    size_t got = fread(hdr, 1U, 24U, fp);
    fclose(fp);
    static const uint8_t expect[16] = {
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 'I', 'H', 'D', 'R'
    };
    if (got != 24U || memcmp(hdr, expect, 16U) != 0) return -1;
    uint32_t w = sh_get_be32(hdr + 16U);
    uint32_t h = sh_get_be32(hdr + 20U);
    if (w == 0 || h == 0 || w > SYL_MAX_TEX_DIM || h > SYL_MAX_TEX_DIM) return -2;
    (void)r4_set32(out_wh_h, 0, (int32_t)w);
    (void)r4_set32(out_wh_h, 1, (int32_t)h);
    return 0;
}

int32_t syl_png_decode_bgra(int32_t path_h, int32_t out_wh_h) {
    if (out_wh_h <= 0 || r4_len(out_wh_h) < 8) return -1;
    int32_t fh = syl_file_read_max(path_h, (int32_t)(SYL_MAX_TEX_BYTES));
    if (fh <= 0) return -1;
    size_t flen = 0;
    uint8_t *fbytes = sh_dup_bytes(fh, &flen);
    (void)r4_free(fh);
    if (!fbytes) return -1;
    uint32_t w = 0, h = 0;
    uint8_t *bgra = sh_png_decode_mem(fbytes, flen, &w, &h, 1);
    free(fbytes);
    if (!bgra) return -1;
    (void)r4_set32(out_wh_h, 0, (int32_t)w);
    (void)r4_set32(out_wh_h, 1, (int32_t)h);
    int32_t out_h = sh_make_handle(bgra, (size_t)w * (size_t)h * 4U);
    free(bgra);
    return out_h;
}

int32_t syl_png_encode_bgra(int32_t bgra_h, int32_t w, int32_t h) {
    if (bgra_h <= 0 || w <= 0 || h <= 0) return -1;
    size_t need = (size_t)w * (size_t)h * 4U;
    if ((size_t)r4_len(bgra_h) < need) return -1;
    uint8_t *src = (uint8_t *)malloc(need);
    if (!src) return -1;
    sh_read_bytes(bgra_h, src, need);
    size_t plen = 0;
    uint8_t *png = sh_png_encode_rgba_mem(src, (uint32_t)w, (uint32_t)h, &plen);
    free(src);
    if (!png) return -1;
    int32_t out_h = sh_make_handle(png, plen);
    free(png);
    return out_h;
}

/* framing: 0=full, 1=waist (0.58), 2=bust (0.36) — matches crates/sylphira-embed/src/model.rs */
int32_t syl_sprite_blit_framed(
    int32_t src_h, int32_t sw, int32_t sh,
    int32_t dst_h, int32_t dw, int32_t dh,
    int32_t framing
) {
    if (src_h <= 0 || dst_h <= 0 || sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0) return -1;
    size_t sneed = (size_t)sw * (size_t)sh * 4U;
    size_t dneed = (size_t)dw * (size_t)dh * 4U;
    if ((size_t)r4_len(src_h) < sneed || (size_t)r4_len(dst_h) < dneed) return -1;
    uint8_t *src = (uint8_t *)malloc(sneed);
    uint8_t *dst = (uint8_t *)calloc(1, dneed);
    if (!src || !dst) { free(src); free(dst); return -1; }
    sh_read_bytes(src_h, src, sneed);

    uint32_t crop_x = 0, crop_y = 0, crop_w = (uint32_t)sw, crop_h = (uint32_t)sh;
    if (framing == 1 || framing == 2) {
        double vf = (framing == 2) ? 0.36 : 0.58;
        int32_t ch = (int32_t)floor((double)sh * vf + 0.5);
        if (ch < 1) ch = 1;
        if (ch > sh) ch = sh;
        int32_t tw = (int32_t)floor((double)ch * (double)dw / (double)dh + 0.5);
        if (tw < 1) tw = 1;
        if (tw > sw) tw = sw;
        crop_x = (uint32_t)((sw - tw) / 2);
        crop_y = 0;
        crop_w = (uint32_t)tw;
        crop_h = (uint32_t)ch;
    }
    double sx = (double)dw / (double)crop_w;
    double sy = (double)dh / (double)crop_h;
    double scale = (sx < sy) ? sx : sy;
    uint32_t rw = (uint32_t)floor((double)crop_w * scale + 0.5);
    uint32_t rh = (uint32_t)floor((double)crop_h * scale + 0.5);
    if (rw < 1U) rw = 1U;
    if (rw > (uint32_t)dw) rw = (uint32_t)dw;
    if (rh < 1U) rh = 1U;
    if (rh > (uint32_t)dh) rh = (uint32_t)dh;
    uint32_t left = ((uint32_t)dw - rw) / 2U;
    uint32_t top = ((uint32_t)dh - rh) / 2U;
    for (uint32_t y = 0; y < rh; y++) {
        uint32_t sy_i = crop_y + (y * crop_h) / rh;
        for (uint32_t x = 0; x < rw; x++) {
            uint32_t sx_i = crop_x + (x * crop_w) / rw;
            memcpy(
                dst + (((size_t)(y + top) * (size_t)dw + (size_t)(x + left)) * 4U),
                src + (((size_t)sy_i * (size_t)sw + (size_t)sx_i) * 4U),
                4U
            );
        }
    }
    sh_write_bytes(dst_h, dst, dneed);
    free(src);
    free(dst);
    return 0;
}

/* ============================================================================
 * VRM 0.x / 1.0 Scene, Verlet SpringBone Solver & MToon Software Rasterizer
 * ============================================================================ */

static float g_srgb_lut[256];
static int g_srgb_lut_init = 0;
static void sh_srgb_lut_ensure(void) {
    if (g_srgb_lut_init) return;
    for (int i = 0; i < 256; i++) {
        float c = (float)i / 255.0f;
        g_srgb_lut[i] = (c <= 0.04045f) ? (c / 12.92f) : powf((c + 0.055f) / 1.055f, 2.4f);
    }
    g_srgb_lut_init = 1;
}

static uint8_t sh_lin_to_srgb_u8(float c) {
    c = sh_clampf(c, 0.0f, 1.0f);
    float s = (c <= 0.0031308f) ? (c * 12.92f) : (1.055f * powf(c, 1.0f / 2.4f) - 0.055f);
    int v = (int)(s * 255.0f + 0.5f);
    if (v < 0) v = 0;
    if (v > 255) v = 255;
    return (uint8_t)v;
}

static float sh_smoothstep(float e0, float e1, float x) {
    if (e1 <= e0 + 1e-4f) return (x >= e0) ? 1.0f : 0.0f;
    float t = sh_clampf((x - e0) / (e1 - e0), 0.0f, 1.0f);
    return t * t * (3.0f - 2.0f * t);
}

typedef struct {
    Vec3 base_pos;
    Vec3 base_norm;
    float u, v;
    uint16_t joints[4];
    float weights[4];
    Vec3 cur_pos;
    Vec3 cur_norm;
} ShVert;

typedef struct {
    uint32_t i0, i1, i2;
    int32_t mat_idx;
} ShTri;

typedef struct {
    int32_t prim_idx;
    int32_t morph_idx;
    uint32_t vstart;
    uint32_t vcount;
    Vec3 *deltas;
} ShMorph;

typedef struct {
    int32_t expr_slot; /* 0=aa,1=ih,2=ou,3=ee,4=oh,5=blink,6=blinkL,7=blinkR,8=happy,9=angry,10=sad,11=relaxed,12=surprised */
    int32_t prim_idx;
    int32_t morph_idx;
    float weight;
    int32_t is_binary;
    int32_t override_blink;
    int32_t override_mouth;
    int32_t override_look;
} ShExprBind;

typedef struct {
    int32_t parent;
    int32_t role; /* 1=hips,2=spine,3=chest,4=upperChest,5=neck,6=head,7=lEye,8=rEye,9=lArm,10=rArm */
    Vec3 rest_t;
    Quat rest_r;
    Vec3 rest_s;
    Quat pose_r;
    Mat4 ibm;
    int has_ibm;
    Mat4 world;
} ShNode;

typedef struct {
    Vec4 base_color;
    Vec3 shade_color;
    float shade_shift;
    float shade_toony;
    Vec3 rim_color;
    float rim_power;
    float rim_lift;
    float rim_mix;
    Vec3 emissive;
    Vec3 matcap;
    int32_t outline_mode; /* 0=none, 1=world, 2=screen */
    float outline_width;
    Vec3 outline_color;
    float outline_mix;
    int32_t alpha_mode; /* 0=opaque, 1=mask, 2=blend */
    float alpha_cutoff;
    int32_t tex_idx;
    int32_t double_sided;
} ShMat;

typedef struct {
    uint8_t *rgba;
    uint32_t w, h;
} ShTex;

typedef struct {
    int32_t node;
    float hit_radius;
    float stiffness;
    float drag;
    float gravity_power;
    Vec3 gravity_dir;
    float bone_len;
    Vec3 rest_local_dir;
    Quat init_local_rot;
    Vec3 prev_tail;
    Vec3 curr_tail;
} ShSpringJoint;

typedef struct {
    ShSpringJoint *joints;
    int njoints;
    int collider_group;
} ShSpringChain;

typedef struct {
    int32_t node;
    int32_t is_capsule;
    Vec3 offset;
    Vec3 tail;
    float radius;
    int32_t group;
} ShCollider;

typedef struct {
    int in_use;
    int vrm0_flip_z;
    ShVert *verts; int nverts; int cap_verts;
    ShTri *tris; int ntris; int cap_tris;
    ShNode *nodes; int nnodes; int cap_nodes;
    ShMat *mats; int nmats; int cap_mats;
    ShTex *texs; int ntexs; int cap_texs;
    ShMorph *morphs; int nmorphs; int cap_morphs;
    ShExprBind *ebinds; int nebinds; int cap_ebinds;
    ShSpringChain *chains; int nchains; int cap_chains;
    ShCollider *cols; int ncols; int cap_cols;
    int32_t prim_vstart[256];
    int32_t prim_vcount[256];
    int nprims;
    float expr_weights[16];
    float sim_time;
    Vec3 bmin, bmax;
    int bounds_valid;
    int springs_init;
    /* Persistent render buffers (zero per-frame malloc) */
    uint8_t *bgra;
    float *depth;
    uint32_t buf_w, buf_h;
    int last_nonempty;
} ShVrmScene;

static ShVrmScene g_vrm_scenes[SYL_MAX_SCENES];

static void sh_mat_default(ShMat *m) {
    memset(m, 0, sizeof(*m));
    m->base_color = (Vec4){0.92f, 0.88f, 0.86f, 1.0f};
    m->shade_color = (Vec3){0.62f, 0.56f, 0.64f};
    m->shade_shift = -0.05f;
    m->shade_toony = 0.85f;
    m->rim_color = (Vec3){0.22f, 0.25f, 0.36f};
    m->rim_power = 3.0f;
    m->rim_lift = 0.05f;
    m->rim_mix = 0.45f;
    m->outline_mode = 1;
    m->outline_width = 0.008f;
    m->outline_color = (Vec3){0.12f, 0.08f, 0.14f};
    m->outline_mix = 0.35f;
    m->alpha_mode = 0;
    m->alpha_cutoff = 0.5f;
    m->tex_idx = -1;
    m->double_sided = 1;
}

int32_t syl_vrm_scene_new(int32_t vrm0_flip_z, int32_t cap_verts, int32_t cap_tris, int32_t cap_nodes) {
    int slot = -1;
    for (int i = 0; i < SYL_MAX_SCENES; i++) {
        if (!g_vrm_scenes[i].in_use) { slot = i; break; }
    }
    if (slot < 0) return -1;
    if (cap_verts < 16) cap_verts = 16;
    if (cap_tris < 16) cap_tris = 16;
    if (cap_nodes < 16) cap_nodes = 16;
    ShVrmScene *sc = &g_vrm_scenes[slot];
    memset(sc, 0, sizeof(*sc));
    sc->in_use = 1;
    sc->vrm0_flip_z = vrm0_flip_z ? 1 : 0;
    sc->verts = (ShVert *)calloc((size_t)cap_verts, sizeof(ShVert));
    sc->cap_verts = cap_verts;
    sc->tris = (ShTri *)calloc((size_t)cap_tris, sizeof(ShTri));
    sc->cap_tris = cap_tris;
    sc->nodes = (ShNode *)calloc((size_t)cap_nodes, sizeof(ShNode));
    sc->cap_nodes = cap_nodes;
    for (int i = 0; i < cap_nodes; i++) {
        sc->nodes[i].parent = -1;
        sc->nodes[i].rest_r = q_ident();
        sc->nodes[i].pose_r = q_ident();
        sc->nodes[i].rest_s = (Vec3){1.0f, 1.0f, 1.0f};
        sc->nodes[i].ibm = m4_ident();
        sc->nodes[i].world = m4_ident();
    }
    sc->mats = (ShMat *)calloc(64, sizeof(ShMat));
    sc->cap_mats = 64;
    for (int i = 0; i < 64; i++) sh_mat_default(&sc->mats[i]);
    sc->nmats = 1;
    sc->bmin = (Vec3){-0.4f, 0.0f, -0.4f};
    sc->bmax = (Vec3){0.4f, 1.6f, 0.4f};
    g_syl_live_scenes++;
    return slot + 1;
}

int32_t syl_vrm_free(int32_t sid) {
    if (sid <= 0 || sid > SYL_MAX_SCENES) return 0;
    ShVrmScene *sc = &g_vrm_scenes[sid - 1];
    if (!sc->in_use) return 0;
    free(sc->verts);
    free(sc->tris);
    free(sc->nodes);
    free(sc->mats);
    for (int i = 0; i < sc->ntexs; i++) free(sc->texs[i].rgba);
    free(sc->texs);
    for (int i = 0; i < sc->nmorphs; i++) free(sc->morphs[i].deltas);
    free(sc->morphs);
    free(sc->ebinds);
    for (int i = 0; i < sc->nchains; i++) free(sc->chains[i].joints);
    free(sc->chains);
    free(sc->cols);
    free(sc->bgra);
    free(sc->depth);
    memset(sc, 0, sizeof(*sc));
    g_syl_live_scenes--;
    return 0;
}

static ShVrmScene *sh_vrm_get(int32_t sid) {
    if (sid <= 0 || sid > SYL_MAX_SCENES) return NULL;
    return g_vrm_scenes[sid - 1].in_use ? &g_vrm_scenes[sid - 1] : NULL;
}

static int sh_vrm_ensure_verts(ShVrmScene *sc, int need) {
    if (need <= sc->cap_verts) return 0;
    int ncap = sc->cap_verts;
    while (ncap < need) ncap *= 2;
    ShVert *nv = (ShVert *)realloc(sc->verts, (size_t)ncap * sizeof(ShVert));
    if (!nv) return -1;
    memset(nv + sc->cap_verts, 0, (size_t)(ncap - sc->cap_verts) * sizeof(ShVert));
    sc->verts = nv; sc->cap_verts = ncap;
    return 0;
}

static int sh_vrm_ensure_tris(ShVrmScene *sc, int need) {
    if (need <= sc->cap_tris) return 0;
    int ncap = sc->cap_tris;
    while (ncap < need) ncap *= 2;
    ShTri *nt = (ShTri *)realloc(sc->tris, (size_t)ncap * sizeof(ShTri));
    if (!nt) return -1;
    sc->tris = nt; sc->cap_tris = ncap;
    return 0;
}

static int sh_vrm_ensure_nodes(ShVrmScene *sc, int need) {
    if (need <= sc->cap_nodes) return 0;
    int ncap = sc->cap_nodes;
    while (ncap < need) ncap *= 2;
    ShNode *nn = (ShNode *)realloc(sc->nodes, (size_t)ncap * sizeof(ShNode));
    if (!nn) return -1;
    for (int i = sc->cap_nodes; i < ncap; i++) {
        memset(&nn[i], 0, sizeof(ShNode));
        nn[i].parent = -1;
        nn[i].rest_r = q_ident();
        nn[i].pose_r = q_ident();
        nn[i].rest_s = (Vec3){1.0f, 1.0f, 1.0f};
        nn[i].ibm = m4_ident();
        nn[i].world = m4_ident();
    }
    sc->nodes = nn; sc->cap_nodes = ncap;
    return 0;
}

static void sh_vrm_expand_bounds(ShVrmScene *sc, Vec3 p) {
    if (!isfinite(p.x) || !isfinite(p.y) || !isfinite(p.z)) return;
    if (!sc->bounds_valid) {
        sc->bmin = sc->bmax = p;
        sc->bounds_valid = 1;
        return;
    }
    if (p.x < sc->bmin.x) sc->bmin.x = p.x;
    if (p.y < sc->bmin.y) sc->bmin.y = p.y;
    if (p.z < sc->bmin.z) sc->bmin.z = p.z;
    if (p.x > sc->bmax.x) sc->bmax.x = p.x;
    if (p.y > sc->bmax.y) sc->bmax.y = p.y;
    if (p.z > sc->bmax.z) sc->bmax.z = p.z;
}

/* spec_h (16 x i32 = 64 bytes):
 *  [0]=pos_off, [1]=pos_stride, [2]=vcount,
 *  [3]=norm_off (-1 none), [4]=norm_stride,
 *  [5]=uv_off (-1 none), [6]=uv_stride,
 *  [7]=joints_off (-1 none), [8]=joints_ctype (5121 u8, 5123 u16), [9]=joints_stride,
 *  [10]=weights_off (-1 none), [11]=weights_stride,
 *  [12]=idx_off (-1 none), [13]=idx_ctype (5121 u8, 5123 u16, 5125 u32), [14]=idx_count,
 *  [15]=prim_idx */
int32_t syl_vrm_add_mesh_from_bin(int32_t sid, int32_t bin_h, int32_t spec_h, int32_t mat_idx) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || bin_h <= 0 || spec_h <= 0 || r4_len(spec_h) < 64) return -1;
    int32_t blen = r4_len(bin_h);
    if (blen <= 0) return -1;
    int32_t pos_off = r4_get32(spec_h, 0);
    int32_t pos_stride = r4_get32(spec_h, 1); if (pos_stride < 12) pos_stride = 12;
    int32_t vcount = r4_get32(spec_h, 2);
    int32_t norm_off = r4_get32(spec_h, 3);
    int32_t norm_stride = r4_get32(spec_h, 4); if (norm_stride < 12) norm_stride = 12;
    int32_t uv_off = r4_get32(spec_h, 5);
    int32_t uv_stride = r4_get32(spec_h, 6); if (uv_stride < 8) uv_stride = 8;
    int32_t j_off = r4_get32(spec_h, 7);
    int32_t j_ctype = r4_get32(spec_h, 8);
    int32_t j_stride = r4_get32(spec_h, 9);
    int32_t w_off = r4_get32(spec_h, 10);
    int32_t w_stride = r4_get32(spec_h, 11); if (w_stride < 16) w_stride = 16;
    int32_t idx_off = r4_get32(spec_h, 12);
    int32_t idx_ctype = r4_get32(spec_h, 13);
    int32_t idx_count = r4_get32(spec_h, 14);
    int32_t prim_idx = r4_get32(spec_h, 15);
    if (vcount <= 0 || pos_off < 0 || (int64_t)pos_off + (int64_t)(vcount - 1) * pos_stride + 12 > blen) return -1;

    uint8_t *bin = (uint8_t *)malloc((size_t)blen);
    if (!bin) return -1;
    sh_read_bytes(bin_h, bin, (size_t)blen);

    int32_t vstart = sc->nverts;
    if (sh_vrm_ensure_verts(sc, vstart + vcount) != 0) { free(bin); return -1; }
    float flip = sc->vrm0_flip_z ? -1.0f : 1.0f;

    for (int32_t i = 0; i < vcount; i++) {
        ShVert *v = &sc->verts[vstart + i];
        const uint8_t *pp = bin + (size_t)pos_off + (size_t)i * (size_t)pos_stride;
        float px = sh_u2f(sh_get_le32(pp));
        float py = sh_u2f(sh_get_le32(pp + 4U));
        float pz = sh_u2f(sh_get_le32(pp + 8U));
        v->base_pos = (Vec3){sh_finite_or(px, 0.0f) * flip, sh_finite_or(py, 0.0f), sh_finite_or(pz, 0.0f) * flip};
        v->cur_pos = v->base_pos;
        sh_vrm_expand_bounds(sc, v->base_pos);
        if (norm_off >= 0 && (int64_t)norm_off + (int64_t)i * norm_stride + 12 <= blen) {
            const uint8_t *np = bin + (size_t)norm_off + (size_t)i * (size_t)norm_stride;
            float nx = sh_u2f(sh_get_le32(np));
            float ny = sh_u2f(sh_get_le32(np + 4U));
            float nz = sh_u2f(sh_get_le32(np + 8U));
            v->base_norm = v3_norm((Vec3){nx * flip, ny, nz * flip}, (Vec3){0.0f, 0.0f, 1.0f});
        } else {
            v->base_norm = (Vec3){0.0f, 0.0f, 1.0f};
        }
        v->cur_norm = v->base_norm;
        if (uv_off >= 0 && (int64_t)uv_off + (int64_t)i * uv_stride + 8 <= blen) {
            const uint8_t *up = bin + (size_t)uv_off + (size_t)i * (size_t)uv_stride;
            v->u = sh_finite_or(sh_u2f(sh_get_le32(up)), 0.0f);
            v->v = sh_finite_or(sh_u2f(sh_get_le32(up + 4U)), 0.0f);
        }
        if (j_off >= 0) {
            int js = (j_ctype == 5123) ? 8 : 4;
            int st = (j_stride >= js) ? j_stride : js;
            if ((int64_t)j_off + (int64_t)i * st + js <= blen) {
                const uint8_t *jp = bin + (size_t)j_off + (size_t)i * (size_t)st;
                for (int k = 0; k < 4; k++) {
                    v->joints[k] = (j_ctype == 5123) ? sh_get_le16(jp + k * 2) : (uint16_t)jp[k];
                }
            }
        }
        if (w_off >= 0 && (int64_t)w_off + (int64_t)i * w_stride + 16 <= blen) {
            const uint8_t *wp = bin + (size_t)w_off + (size_t)i * (size_t)w_stride;
            float ws = 0.0f;
            for (int k = 0; k < 4; k++) {
                v->weights[k] = sh_clampf(sh_u2f(sh_get_le32(wp + k * 4)), 0.0f, 1.0f);
                ws += v->weights[k];
            }
            if (ws > 1e-5f) {
                for (int k = 0; k < 4; k++) v->weights[k] /= ws;
            }
        }
    }
    sc->nverts = vstart + vcount;
    if (prim_idx >= 0 && prim_idx < 256) {
        sc->prim_vstart[prim_idx] = vstart;
        sc->prim_vcount[prim_idx] = vcount;
        if (prim_idx + 1 > sc->nprims) sc->nprims = prim_idx + 1;
    }

    int32_t tris_added = 0;
    if (idx_off >= 0 && idx_count >= 3) {
        int esz = (idx_ctype == 5125) ? 4 : (idx_ctype == 5123) ? 2 : 1;
        if ((int64_t)idx_off + (int64_t)idx_count * esz <= blen) {
            int nt = idx_count / 3;
            if (sh_vrm_ensure_tris(sc, sc->ntris + nt) == 0) {
                for (int t = 0; t < nt; t++) {
                    uint32_t ia[3];
                    for (int k = 0; k < 3; k++) {
                        const uint8_t *ip = bin + (size_t)idx_off + (size_t)(t * 3 + k) * (size_t)esz;
                        ia[k] = (idx_ctype == 5125) ? sh_get_le32(ip) : (idx_ctype == 5123) ? sh_get_le16(ip) : ip[0];
                    }
                    if (ia[0] < (uint32_t)vcount && ia[1] < (uint32_t)vcount && ia[2] < (uint32_t)vcount) {
                        sc->tris[sc->ntris].i0 = (uint32_t)vstart + ia[0];
                        sc->tris[sc->ntris].i1 = (uint32_t)vstart + ia[1];
                        sc->tris[sc->ntris].i2 = (uint32_t)vstart + ia[2];
                        sc->tris[sc->ntris].mat_idx = (mat_idx >= 0 && mat_idx < sc->nmats) ? mat_idx : 0;
                        sc->ntris++;
                        tris_added++;
                    }
                }
            }
        }
    } else if (vcount >= 3) {
        int nt = vcount / 3;
        if (sh_vrm_ensure_tris(sc, sc->ntris + nt) == 0) {
            for (int t = 0; t < nt; t++) {
                sc->tris[sc->ntris].i0 = (uint32_t)(vstart + t * 3);
                sc->tris[sc->ntris].i1 = (uint32_t)(vstart + t * 3 + 1);
                sc->tris[sc->ntris].i2 = (uint32_t)(vstart + t * 3 + 2);
                sc->tris[sc->ntris].mat_idx = (mat_idx >= 0 && mat_idx < sc->nmats) ? mat_idx : 0;
                sc->ntris++;
                tris_added++;
            }
        }
    }
    free(bin);
    return tris_added;
}

int32_t syl_vrm_add_morph_from_bin(int32_t sid, int32_t bin_h, int32_t prim_idx, int32_t morph_idx, int32_t byte_off, int32_t vcount) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || bin_h <= 0 || prim_idx < 0 || prim_idx >= 256 || vcount <= 0) return -1;
    if (byte_off < 0 || (int64_t)byte_off + (int64_t)vcount * 12 > r4_len(bin_h)) return -1;
    if (sc->prim_vcount[prim_idx] <= 0 || vcount > sc->prim_vcount[prim_idx]) return -1;
    if (sc->nmorphs >= sc->cap_morphs) {
        int ncap = (sc->cap_morphs == 0) ? 16 : sc->cap_morphs * 2;
        ShMorph *nm = (ShMorph *)realloc(sc->morphs, (size_t)ncap * sizeof(ShMorph));
        if (!nm) return -1;
        sc->morphs = nm; sc->cap_morphs = ncap;
    }
    Vec3 *deltas = (Vec3 *)calloc((size_t)vcount, sizeof(Vec3));
    if (!deltas) return -1;
    uint8_t *bin = (uint8_t *)malloc((size_t)vcount * 12U);
    if (!bin) { free(deltas); return -1; }
    for (int i = 0; i < vcount * 12; i++) bin[i] = (uint8_t)r4_get8(bin_h, byte_off + i);
    float flip = sc->vrm0_flip_z ? -1.0f : 1.0f;
    for (int i = 0; i < vcount; i++) {
        const uint8_t *pp = bin + (size_t)i * 12U;
        deltas[i] = (Vec3){
            sh_finite_or(sh_u2f(sh_get_le32(pp)), 0.0f) * flip,
            sh_finite_or(sh_u2f(sh_get_le32(pp + 4U)), 0.0f),
            sh_finite_or(sh_u2f(sh_get_le32(pp + 8U)), 0.0f) * flip
        };
    }
    free(bin);
    ShMorph *m = &sc->morphs[sc->nmorphs++];
    m->prim_idx = prim_idx;
    m->morph_idx = morph_idx;
    m->vstart = (uint32_t)sc->prim_vstart[prim_idx];
    m->vcount = (uint32_t)vcount;
    m->deltas = deltas;
    return 0;
}

/* data_h: 10 floats (tx,ty,tz, qx,qy,qz,qw, sx,sy,sz) */
int32_t syl_vrm_set_node(int32_t sid, int32_t idx, int32_t parent, int32_t role, int32_t data_h) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || idx < 0 || idx > 4096) return -1;
    if (sh_vrm_ensure_nodes(sc, idx + 1) != 0) return -1;
    if (idx + 1 > sc->nnodes) sc->nnodes = idx + 1;
    ShNode *n = &sc->nodes[idx];
    if (parent >= -1) n->parent = parent;
    if (role >= 0) n->role = role;
    if (data_h > 0 && r4_len(data_h) >= 40) {
        float flip = sc->vrm0_flip_z ? -1.0f : 1.0f;
        n->rest_t = (Vec3){sh_i2f(r4_get32(data_h, 0)) * flip, sh_i2f(r4_get32(data_h, 1)), sh_i2f(r4_get32(data_h, 2)) * flip};
        n->rest_r = q_norm((Quat){sh_i2f(r4_get32(data_h, 3)), sh_i2f(r4_get32(data_h, 4)), sh_i2f(r4_get32(data_h, 5)), sh_i2f(r4_get32(data_h, 6))});
        n->rest_s = (Vec3){sh_i2f(r4_get32(data_h, 7)), sh_i2f(r4_get32(data_h, 8)), sh_i2f(r4_get32(data_h, 9))};
        if (fabsf(n->rest_s.x) < 1e-5f) n->rest_s.x = 1.0f;
        if (fabsf(n->rest_s.y) < 1e-5f) n->rest_s.y = 1.0f;
        if (fabsf(n->rest_s.z) < 1e-5f) n->rest_s.z = 1.0f;
        n->pose_r = n->rest_r;
    }
    return 0;
}

/* data_h: 24 i32 slots (baseRGBA[0..3], shadeRGB[4..6], shift[7], toony[8],
 * rimRGB[9..11], rimPow[12], rimLift[13], rimMix[14], emissiveRGB[15..17],
 * outlineMode[18] int, outlineWidth[19], outlineRGB[20..22], alphaMode[23] int) */
int32_t syl_vrm_set_mat(int32_t sid, int32_t mat_idx, int32_t data_h, int32_t tex_idx, int32_t alpha_cutoff_b) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || mat_idx < 0 || mat_idx >= 512) return -1;
    if (mat_idx >= sc->cap_mats) {
        int ncap = sc->cap_mats;
        while (ncap <= mat_idx) ncap *= 2;
        ShMat *nm = (ShMat *)realloc(sc->mats, (size_t)ncap * sizeof(ShMat));
        if (!nm) return -1;
        for (int i = sc->cap_mats; i < ncap; i++) sh_mat_default(&nm[i]);
        sc->mats = nm; sc->cap_mats = ncap;
    }
    if (mat_idx + 1 > sc->nmats) sc->nmats = mat_idx + 1;
    ShMat *m = &sc->mats[mat_idx];
    sh_mat_default(m);
    if (data_h > 0 && r4_len(data_h) >= 96) {
        m->base_color = (Vec4){sh_i2f(r4_get32(data_h, 0)), sh_i2f(r4_get32(data_h, 1)), sh_i2f(r4_get32(data_h, 2)), sh_i2f(r4_get32(data_h, 3))};
        m->shade_color = (Vec3){sh_i2f(r4_get32(data_h, 4)), sh_i2f(r4_get32(data_h, 5)), sh_i2f(r4_get32(data_h, 6))};
        m->shade_shift = sh_clampf(sh_i2f(r4_get32(data_h, 7)), -1.0f, 1.0f);
        m->shade_toony = sh_clampf(sh_i2f(r4_get32(data_h, 8)), 0.0f, 1.0f);
        m->rim_color = (Vec3){sh_i2f(r4_get32(data_h, 9)), sh_i2f(r4_get32(data_h, 10)), sh_i2f(r4_get32(data_h, 11))};
        m->rim_power = sh_clampf(sh_i2f(r4_get32(data_h, 12)), 0.05f, 32.0f);
        m->rim_lift = sh_clampf(sh_i2f(r4_get32(data_h, 13)), -1.0f, 1.0f);
        m->rim_mix = sh_clampf(sh_i2f(r4_get32(data_h, 14)), 0.0f, 1.0f);
        m->emissive = (Vec3){sh_i2f(r4_get32(data_h, 15)), sh_i2f(r4_get32(data_h, 16)), sh_i2f(r4_get32(data_h, 17))};
        m->outline_mode = r4_get32(data_h, 18);
        m->outline_width = sh_clampf(sh_i2f(r4_get32(data_h, 19)), 0.0f, 0.05f);
        m->outline_color = (Vec3){sh_i2f(r4_get32(data_h, 20)), sh_i2f(r4_get32(data_h, 21)), sh_i2f(r4_get32(data_h, 22))};
        m->alpha_mode = r4_get32(data_h, 23);
    }
    m->tex_idx = tex_idx;
    m->alpha_cutoff = sh_clampf(sh_i2f(alpha_cutoff_b), 0.0f, 1.0f);
    return 0;
}

int32_t syl_vrm_set_expr_bind(
    int32_t sid, int32_t expr_slot, int32_t prim_idx, int32_t morph_idx,
    int32_t weight_b, int32_t flags
) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || expr_slot < 0 || expr_slot >= 16) return -1;
    if (sc->nebinds >= sc->cap_ebinds) {
        int ncap = (sc->cap_ebinds == 0) ? 16 : sc->cap_ebinds * 2;
        ShExprBind *nb = (ShExprBind *)realloc(sc->ebinds, (size_t)ncap * sizeof(ShExprBind));
        if (!nb) return -1;
        sc->ebinds = nb; sc->cap_ebinds = ncap;
    }
    ShExprBind *e = &sc->ebinds[sc->nebinds++];
    e->expr_slot = expr_slot;
    e->prim_idx = prim_idx;
    e->morph_idx = morph_idx;
    e->weight = sh_clampf(sh_i2f(weight_b), 0.0f, 1.0f);
    e->is_binary = (flags & 1) ? 1 : 0;
    e->override_blink = (flags >> 1) & 3;
    e->override_mouth = (flags >> 3) & 3;
    e->override_look = (flags >> 5) & 3;
    return 0;
}

int32_t syl_vrm_add_spring(int32_t sid, int32_t node_idx, int32_t stiff_b, int32_t drag_b, int32_t grav_b, int32_t radius_b, int32_t group) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || node_idx < 0 || node_idx >= sc->nnodes) return -1;
    if (sc->nchains >= sc->cap_chains) {
        int ncap = (sc->cap_chains == 0) ? 8 : sc->cap_chains * 2;
        ShSpringChain *nc = (ShSpringChain *)realloc(sc->chains, (size_t)ncap * sizeof(ShSpringChain));
        if (!nc) return -1;
        sc->chains = nc; sc->cap_chains = ncap;
    }
    ShSpringJoint *j = (ShSpringJoint *)calloc(1, sizeof(ShSpringJoint));
    if (!j) return -1;
    j->node = node_idx;
    j->stiffness = sh_clampf(sh_i2f(stiff_b), 0.0f, 4.0f);
    j->drag = sh_clampf(sh_i2f(drag_b), 0.0f, 1.0f);
    j->gravity_power = sh_clampf(sh_i2f(grav_b), 0.0f, 4.0f);
    j->gravity_dir = (Vec3){0.0f, -1.0f, 0.0f};
    j->hit_radius = sh_clampf(sh_i2f(radius_b), 0.0f, 0.5f);
    j->bone_len = 0.09f;
    j->rest_local_dir = (Vec3){0.0f, -1.0f, 0.0f};
    j->init_local_rot = sc->nodes[node_idx].rest_r;
    ShSpringChain *c = &sc->chains[sc->nchains++];
    c->joints = j;
    c->njoints = 1;
    c->collider_group = group;
    return 0;
}

int32_t syl_vrm_add_collider(int32_t sid, int32_t node_idx, int32_t group, int32_t ox_b, int32_t oy_b, int32_t oz_b, int32_t radius_b) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || node_idx < 0 || node_idx >= sc->nnodes) return -1;
    if (sc->ncols >= sc->cap_cols) {
        int ncap = (sc->cap_cols == 0) ? 8 : sc->cap_cols * 2;
        ShCollider *nc = (ShCollider *)realloc(sc->cols, (size_t)ncap * sizeof(ShCollider));
        if (!nc) return -1;
        sc->cols = nc; sc->cap_cols = ncap;
    }
    ShCollider *cl = &sc->cols[sc->ncols++];
    cl->node = node_idx;
    cl->is_capsule = 0;
    cl->group = group;
    cl->offset = (Vec3){sh_i2f(ox_b), sh_i2f(oy_b), sh_i2f(oz_b)};
    cl->tail = cl->offset;
    cl->radius = sh_clampf(sh_i2f(radius_b), 0.005f, 1.0f);
    return 0;
}

/* Procedural stylized humanoid avatar builder (for headless benchmark / fallback) */
static void sh_add_uv_sphere(ShVrmScene *sc, Vec3 c, float rx, float ry, float rz, int stacks, int slices, int mat_idx, int joint_idx) {
    int base_v = sc->nverts;
    int nv = (stacks + 1) * (slices + 1);
    int nt = stacks * slices * 2;
    if (sh_vrm_ensure_verts(sc, base_v + nv) != 0 || sh_vrm_ensure_tris(sc, sc->ntris + nt) != 0) return;
    for (int st = 0; st <= stacks; st++) {
        float phi = SYL_PI_F * (float)st / (float)stacks;
        float sp = sinf(phi), cp = cosf(phi);
        for (int sl = 0; sl <= slices; sl++) {
            float th = 2.0f * SYL_PI_F * (float)sl / (float)slices;
            float nx = sp * sinf(th), ny = cp, nz = sp * cosf(th);
            ShVert *v = &sc->verts[sc->nverts++];
            v->base_pos = (Vec3){c.x + nx * rx, c.y + ny * ry, c.z + nz * rz};
            v->base_norm = v3_norm((Vec3){nx / rx, ny / ry, nz / rz}, (Vec3){0.0f, 1.0f, 0.0f});
            v->cur_pos = v->base_pos;
            v->cur_norm = v->base_norm;
            v->u = (float)sl / (float)slices;
            v->v = (float)st / (float)stacks;
            v->joints[0] = (uint16_t)joint_idx;
            v->weights[0] = 1.0f;
            sh_vrm_expand_bounds(sc, v->base_pos);
        }
    }
    for (int st = 0; st < stacks; st++) {
        for (int sl = 0; sl < slices; sl++) {
            uint32_t a = (uint32_t)(base_v + st * (slices + 1) + sl);
            uint32_t b = a + (uint32_t)(slices + 1);
            ShTri *t1 = &sc->tris[sc->ntris++];
            t1->i0 = a; t1->i1 = b; t1->i2 = a + 1U; t1->mat_idx = mat_idx;
            ShTri *t2 = &sc->tris[sc->ntris++];
            t2->i0 = a + 1U; t2->i1 = b; t2->i2 = b + 1U; t2->mat_idx = mat_idx;
        }
    }
}

int32_t syl_vrm_build_procedural(int32_t sid) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc) return -1;
    sc->bounds_valid = 0;
    sc->nverts = 0; sc->ntris = 0;
    /* Nodes: 0=hips, 1=spine, 2=head, 3=hairL, 4=hairR */
    (void)sh_vrm_ensure_nodes(sc, 5);
    sc->nnodes = 5;
    sc->nodes[0].parent = -1; sc->nodes[0].role = 1; sc->nodes[0].rest_t = (Vec3){0.0f, 0.85f, 0.0f};
    sc->nodes[1].parent = 0;  sc->nodes[1].role = 2; sc->nodes[1].rest_t = (Vec3){0.0f, 0.30f, 0.0f};
    sc->nodes[2].parent = 1;  sc->nodes[2].role = 6; sc->nodes[2].rest_t = (Vec3){0.0f, 0.25f, 0.0f};
    sc->nodes[3].parent = 2;  sc->nodes[3].role = 0; sc->nodes[3].rest_t = (Vec3){-0.14f, 0.02f, 0.02f};
    sc->nodes[4].parent = 2;  sc->nodes[4].role = 0; sc->nodes[4].rest_t = (Vec3){0.14f, 0.02f, 0.02f};
    /* Materials: 0=skin, 1=hair, 2=outfit, 3=eye */
    sc->nmats = 4;
    sh_mat_default(&sc->mats[0]);
    sc->mats[0].base_color = (Vec4){0.99f, 0.87f, 0.82f, 1.0f};
    sc->mats[0].shade_color = (Vec3){0.82f, 0.62f, 0.64f};
    sc->mats[0].rim_color = (Vec3){0.26f, 0.20f, 0.24f};
    sc->mats[0].outline_width = 0.005f;
    sh_mat_default(&sc->mats[1]);
    sc->mats[1].base_color = (Vec4){0.36f, 0.42f, 0.88f, 1.0f};
    sc->mats[1].shade_color = (Vec3){0.16f, 0.18f, 0.46f};
    sc->mats[1].rim_color = (Vec3){0.35f, 0.55f, 0.95f};
    sc->mats[1].outline_width = 0.006f;
    sh_mat_default(&sc->mats[2]);
    sc->mats[2].base_color = (Vec4){0.18f, 0.20f, 0.34f, 1.0f};
    sc->mats[2].shade_color = (Vec3){0.08f, 0.09f, 0.18f};
    sc->mats[2].rim_color = (Vec3){0.24f, 0.34f, 0.68f};
    sc->mats[2].outline_width = 0.006f;
    sh_mat_default(&sc->mats[3]);
    sc->mats[3].base_color = (Vec4){0.14f, 0.16f, 0.38f, 1.0f};
    sc->mats[3].shade_color = (Vec3){0.05f, 0.06f, 0.18f};
    sc->mats[3].emissive = (Vec3){0.18f, 0.26f, 0.55f};
    sc->mats[3].outline_mode = 0;

    /* Head + neck + torso + arms + hair crown + twin hair locks + eyes */
    sh_add_uv_sphere(sc, (Vec3){0.0f, 1.40f, 0.0f}, 0.135f, 0.155f, 0.13f, 16, 20, 0, 2);
    sh_add_uv_sphere(sc, (Vec3){0.0f, 1.24f, 0.0f}, 0.052f, 0.07f, 0.052f, 8, 12, 0, 1);
    sh_add_uv_sphere(sc, (Vec3){0.0f, 1.02f, 0.0f}, 0.18f, 0.22f, 0.11f, 14, 18, 2, 1);
    sh_add_uv_sphere(sc, (Vec3){0.0f, 0.72f, 0.0f}, 0.15f, 0.19f, 0.10f, 12, 16, 2, 0);
    sh_add_uv_sphere(sc, (Vec3){-0.21f, 0.96f, 0.0f}, 0.055f, 0.20f, 0.055f, 10, 12, 2, 1);
    sh_add_uv_sphere(sc, (Vec3){0.21f, 0.96f, 0.0f}, 0.055f, 0.20f, 0.055f, 10, 12, 2, 1);
    /* Hair crown & side locks */
    sh_add_uv_sphere(sc, (Vec3){0.0f, 1.45f, -0.02f}, 0.155f, 0.155f, 0.15f, 14, 18, 1, 2);
    sh_add_uv_sphere(sc, (Vec3){-0.145f, 1.28f, 0.02f}, 0.048f, 0.16f, 0.052f, 10, 12, 1, 3);
    sh_add_uv_sphere(sc, (Vec3){0.145f, 1.28f, 0.02f}, 0.048f, 0.16f, 0.052f, 10, 12, 1, 4);
    /* Eyes */
    sh_add_uv_sphere(sc, (Vec3){-0.052f, 1.41f, 0.118f}, 0.026f, 0.032f, 0.015f, 8, 10, 3, 2);
    sh_add_uv_sphere(sc, (Vec3){0.052f, 1.41f, 0.118f}, 0.026f, 0.032f, 0.015f, 8, 10, 3, 2);
    /* Legs */
    sh_add_uv_sphere(sc, (Vec3){-0.075f, 0.34f, 0.0f}, 0.06f, 0.34f, 0.06f, 10, 12, 2, 0);
    sh_add_uv_sphere(sc, (Vec3){0.075f, 0.34f, 0.0f}, 0.06f, 0.34f, 0.06f, 10, 12, 2, 0);
    /* SpringBones on side locks + head sphere collider */
    (void)syl_vrm_add_spring(sid, 3, sh_f2i(0.75f), sh_f2i(0.35f), sh_f2i(0.25f), sh_f2i(0.03f), 0);
    (void)syl_vrm_add_spring(sid, 4, sh_f2i(0.75f), sh_f2i(0.35f), sh_f2i(0.25f), sh_f2i(0.03f), 0);
    (void)syl_vrm_add_collider(sid, 2, 0, sh_f2i(0.0f), sh_f2i(0.0f), sh_f2i(0.0f), sh_f2i(0.14f));
    return sc->ntris;
}

static void sh_vrm_fk(ShVrmScene *sc) {
    /* Simple topological sweep (handles parent < i in 1 pass, repeats if needed) */
    for (int i = 0; i < sc->nnodes; i++) {
        ShNode *n = &sc->nodes[i];
        Mat4 local = m4_from_trs(n->rest_t, n->pose_r, n->rest_s);
        if (n->parent >= 0 && n->parent < sc->nnodes && n->parent < i) {
            n->world = m4_mul(sc->nodes[n->parent].world, local);
        } else {
            n->world = local;
        }
    }
    for (int pass = 0; pass < 2; pass++) {
        for (int i = 0; i < sc->nnodes; i++) {
            ShNode *n = &sc->nodes[i];
            if (n->parent >= 0 && n->parent < sc->nnodes && n->parent > i) {
                Mat4 local = m4_from_trs(n->rest_t, n->pose_r, n->rest_s);
                n->world = m4_mul(sc->nodes[n->parent].world, local);
            }
        }
    }
}

/* pose_h (8 floats = 32 bytes):
 *  [0]=state_id (i32), [1]=mouth_open (f), [2]=mouth_form (f),
 *  [3]=blink (f), [4]=head_yaw (f rad), [5]=head_pitch (f rad),
 *  [6]=head_roll (f rad), [7]=breath (f 0..1) */
int32_t syl_vrm_step(int32_t sid, int32_t pose_h, int32_t dt_ms) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc) return -1;
    float dt = sh_clampf((float)dt_ms * 0.001f, 0.0f, 0.25f);
    sc->sim_time += dt;
    int32_t state = 0;
    float open = 0.0f, form = 0.0f, blink = 0.0f;
    float hyaw = 0.0f, hpitch = 0.0f, hroll = 0.0f, breath = 0.0f;
    if (pose_h > 0 && r4_len(pose_h) >= 32) {
        state = r4_get32(pose_h, 0);
        open = sh_clampf(sh_i2f(r4_get32(pose_h, 1)), 0.0f, 1.0f);
        form = sh_clampf(sh_i2f(r4_get32(pose_h, 2)), -1.0f, 1.0f);
        blink = sh_clampf(sh_i2f(r4_get32(pose_h, 3)), 0.0f, 1.0f);
        hyaw = sh_clampf(sh_i2f(r4_get32(pose_h, 4)), -0.9f, 0.9f);
        hpitch = sh_clampf(sh_i2f(r4_get32(pose_h, 5)), -0.7f, 0.7f);
        hroll = sh_clampf(sh_i2f(r4_get32(pose_h, 6)), -0.7f, 0.7f);
        breath = sh_clampf(sh_i2f(r4_get32(pose_h, 7)), 0.0f, 1.0f);
    }

    /* Reset node rotations and apply procedural state + tracking pose */
    float sway = sinf(sc->sim_time * 1.4f) * 0.04f;
    float bob = (breath > 0.0f ? (breath - 0.5f) : sinf(sc->sim_time * 2.2f)) * 0.015f;
    for (int i = 0; i < sc->nnodes; i++) {
        ShNode *n = &sc->nodes[i];
        n->pose_r = n->rest_r;
        if (n->role == 2 || n->role == 3) {
            n->pose_r = q_mul(n->rest_r, q_from_euler_yxz(sway, bob, 0.0f));
        } else if (n->role == 6) {
            float st_pitch = (state == 3) ? 0.14f : (state == 2) ? -0.06f : (state == 6) ? -0.08f : 0.0f;
            float st_roll = (state == 6) ? 0.12f : (state == 2) ? 0.05f : 0.0f;
            n->pose_r = q_mul(n->rest_r, q_from_euler_yxz(hyaw + sway * 0.7f, hpitch + st_pitch, hroll + st_roll));
        }
    }
    sh_vrm_fk(sc);

    /* Fixed-step Verlet SpringBone solver with sphere collider push-out */
    float step_dt = 1.0f / 60.0f;
    int substeps = (dt > 0.0f) ? ((int)ceilf(dt / step_dt)) : 0;
    if (substeps > 4) substeps = 4;
    if (!sc->springs_init) {
        for (int c = 0; c < sc->nchains; c++) {
            for (int k = 0; k < sc->chains[c].njoints; k++) {
                ShSpringJoint *j = &sc->chains[c].joints[k];
                Vec3 hw = {sc->nodes[j->node].world.m[12], sc->nodes[j->node].world.m[13], sc->nodes[j->node].world.m[14]};
                Vec3 tw = v3_add(hw, v3_scale(j->rest_local_dir, j->bone_len));
                j->prev_tail = j->curr_tail = tw;
            }
        }
        sc->springs_init = 1;
    }
    for (int sub = 0; sub < substeps; sub++) {
        for (int c = 0; c < sc->nchains; c++) {
            ShSpringChain *ch = &sc->chains[c];
            for (int k = 0; k < ch->njoints; k++) {
                ShSpringJoint *j = &ch->joints[k];
                ShNode *nd = &sc->nodes[j->node];
                Vec3 hw = {nd->world.m[12], nd->world.m[13], nd->world.m[14]};
                Quat parent_r = (nd->parent >= 0 && nd->parent < sc->nnodes) ? q_ident() : q_ident();
                (void)parent_r;
                Vec3 vel = v3_scale(v3_sub(j->curr_tail, j->prev_tail), 1.0f - j->drag);
                Vec3 next = v3_add(j->curr_tail, vel);
                next = v3_add(next, v3_scale(j->rest_local_dir, j->stiffness * step_dt));
                next = v3_add(next, v3_scale(j->gravity_dir, j->gravity_power * step_dt));
                Vec3 dir = v3_norm(v3_sub(next, hw), j->rest_local_dir);
                next = v3_add(hw, v3_scale(dir, j->bone_len));
                /* Collider push-out */
                for (int ci = 0; ci < sc->ncols; ci++) {
                    ShCollider *cl = &sc->cols[ci];
                    if (cl->group != ch->collider_group) continue;
                    Vec3 cc = m4_xform_pt(sc->nodes[cl->node].world, cl->offset);
                    Vec3 delta = v3_sub(next, cc);
                    float d = v3_len(delta);
                    float min_d = cl->radius + j->hit_radius;
                    if (d < min_d && d > 1e-5f) {
                        Vec3 pushed = v3_add(cc, v3_scale(delta, min_d / d));
                        Vec3 pdir = v3_norm(v3_sub(pushed, hw), j->rest_local_dir);
                        next = v3_add(hw, v3_scale(pdir, j->bone_len));
                    }
                }
                if (!isfinite(next.x) || !isfinite(next.y) || !isfinite(next.z)) {
                    next = v3_add(hw, v3_scale(j->rest_local_dir, j->bone_len));
                    j->curr_tail = next;
                }
                j->prev_tail = j->curr_tail;
                j->curr_tail = next;
                Quat delta_q = q_from_to(j->rest_local_dir, v3_norm(v3_sub(next, hw), j->rest_local_dir));
                nd->pose_r = q_mul(delta_q, j->init_local_rot);
            }
        }
        sh_vrm_fk(sc);
    }

    /* Update expression weights (respecting is_binary & override flags) */
    memset(sc->expr_weights, 0, sizeof(sc->expr_weights));
    float w_aa = open * (form > -0.25f ? 1.0f : 0.4f);
    float w_ih = open * (form > 0.3f ? form : 0.0f);
    float w_ou = open * (form < -0.3f ? -form : 0.0f);
    sc->expr_weights[0] = sh_clampf(w_aa, 0.0f, 1.0f);
    sc->expr_weights[1] = sh_clampf(w_ih, 0.0f, 1.0f);
    sc->expr_weights[2] = sh_clampf(w_ou, 0.0f, 1.0f);
    sc->expr_weights[5] = blink;
    sc->expr_weights[6] = blink;
    sc->expr_weights[7] = blink;
    if (state == 2) sc->expr_weights[8] = 1.0f;       /* excited -> happy */
    else if (state == 4) sc->expr_weights[9] = 1.0f;  /* angry */
    else if (state == 3) sc->expr_weights[10] = 1.0f; /* sad */
    else if (state == 10) { sc->expr_weights[11] = 0.8f; sc->expr_weights[5] = 1.0f; } /* dreaming */

    /* Apply morph target deltas to base vertices -> cur_pos */
    for (int i = 0; i < sc->nverts; i++) {
        sc->verts[i].cur_pos = sc->verts[i].base_pos;
        sc->verts[i].cur_norm = sc->verts[i].base_norm;
    }
    for (int bi = 0; bi < sc->nebinds; bi++) {
        ShExprBind *eb = &sc->ebinds[bi];
        float ew = sc->expr_weights[eb->expr_slot] * eb->weight;
        if (eb->is_binary) ew = (ew >= 0.5f) ? 1.0f : 0.0f;
        if (ew < 1e-4f) continue;
        for (int mi = 0; mi < sc->nmorphs; mi++) {
            ShMorph *mp = &sc->morphs[mi];
            if (mp->prim_idx == eb->prim_idx && mp->morph_idx == eb->morph_idx) {
                for (uint32_t k = 0; k < mp->vcount; k++) {
                    sc->verts[mp->vstart + k].cur_pos = v3_add(
                        sc->verts[mp->vstart + k].cur_pos,
                        v3_scale(mp->deltas[k], ew)
                    );
                }
            }
        }
    }

    /* Apply subtle rigid joint transform for procedural nodes (keeps VRM static triangles visible too!) */
    for (int i = 0; i < sc->nverts; i++) {
        ShVert *v = &sc->verts[i];
        if (v->weights[0] > 0.001f && v->joints[0] < (uint16_t)sc->nnodes) {
            ShNode *nd = &sc->nodes[v->joints[0]];
            if (nd->role == 6 || nd->role == 0) {
                /* Gentle articulated rotation around node pivot */
                Vec3 pivot = (nd->role == 6) ? (Vec3){0.0f, 1.32f, 0.0f} : (Vec3){0.0f, 1.40f, 0.0f};
                if (nd->role == 6) {
                    Vec3 rel = v3_sub(v->cur_pos, pivot);
                    Quat rq = q_mul(nd->pose_r, q_conj(nd->rest_r));
                    v->cur_pos = v3_add(pivot, q_rot(rq, rel));
                    v->cur_norm = v3_norm(q_rot(rq, v->cur_norm), v->cur_norm);
                } else if (v->joints[0] == 3 || v->joints[0] == 4) {
                    Vec3 rel = v3_sub(v->cur_pos, (Vec3){0.0f, 1.42f, 0.0f});
                    Quat rq = q_mul(nd->pose_r, q_conj(nd->rest_r));
                    v->cur_pos = v3_add((Vec3){0.0f, 1.42f, 0.0f}, q_rot(rq, rel));
                }
            }
        }
    }
    return 0;
}

static void sh_vrm_draw_tri(
    ShVrmScene *sc, const ShMat *mat,
    Vec4 c0, Vec4 c1, Vec4 c2,
    Vec3 w0, Vec3 w1, Vec3 w2,
    Vec3 n0, Vec3 n1, Vec3 n2,
    float u0, float v0, float u1, float v1, float u2, float v2,
    Vec3 eye, Vec3 light_dir, int outline_pass
) {
    uint32_t W = sc->buf_w, H = sc->buf_h;
    if (c0.w <= 0.05f || c1.w <= 0.05f || c2.w <= 0.05f) return;
    float iw0 = 1.0f / c0.w, iw1 = 1.0f / c1.w, iw2 = 1.0f / c2.w;
    float sx0 = (c0.x * iw0 * 0.5f + 0.5f) * (float)W;
    float sy0 = (0.5f - c0.y * iw0 * 0.5f) * (float)H;
    float sz0 = c0.z * iw0;
    float sx1 = (c1.x * iw1 * 0.5f + 0.5f) * (float)W;
    float sy1 = (0.5f - c1.y * iw1 * 0.5f) * (float)H;
    float sz1 = c1.z * iw1;
    float sx2 = (c2.x * iw2 * 0.5f + 0.5f) * (float)W;
    float sy2 = (0.5f - c2.y * iw2 * 0.5f) * (float)H;
    float sz2 = c2.z * iw2;

    float area = (sx1 - sx0) * (sy2 - sy0) - (sy1 - sy0) * (sx2 - sx0);
    if (fabsf(area) < 1e-4f) return;
    if (outline_pass) {
        if (area < 0.0f) return; /* Keep backfaces (CCW inverted hull) */
    } else if (!mat->double_sided && area > 0.0f) {
        return;
    }
    float inv_a = 1.0f / area;

    int minx = (int)floorf(fminf(sx0, fminf(sx1, sx2)));
    int maxx = (int)ceilf(fmaxf(sx0, fmaxf(sx1, sx2)));
    int miny = (int)floorf(fminf(sy0, fminf(sy1, sy2)));
    int maxy = (int)ceilf(fmaxf(sy0, fmaxf(sy1, sy2)));
    if (minx < 0) minx = 0;
    if (maxx >= (int)W) maxx = (int)W - 1;
    if (miny < 0) miny = 0;
    if (maxy >= (int)H) maxy = (int)H - 1;
    if (minx > maxx || miny > maxy) return;

    float min_val = mat->shade_shift;
    float max_val = min_val + (1.0f - min_val) * (1.0f - mat->shade_toony);
    uint8_t out_b = 0, out_g = 0, out_r = 0;
    if (outline_pass) {
        out_r = sh_lin_to_srgb_u8(mat->outline_color.x);
        out_g = sh_lin_to_srgb_u8(mat->outline_color.y);
        out_b = sh_lin_to_srgb_u8(mat->outline_color.z);
    }

    float dx01 = sy0 - sy1, dy01 = sx1 - sx0;
    float dx12 = sy1 - sy2, dy12 = sx2 - sx1;
    float dx20 = sy2 - sy0, dy20 = sx0 - sx2;
    const ShTex *tex = (mat->tex_idx >= 0 && mat->tex_idx < sc->ntexs) ? &sc->texs[mat->tex_idx] : NULL;
    float sign = (area > 0.0f) ? -1.0f : 1.0f;
    float inv_abs_a = (inv_a > 0.0f) ? inv_a : -inv_a;

    /* Per-triangle centroid lighting optimization for fast MToon fill on large triangles */
    Vec3 fn = v3_norm(v3_add(v3_add(n0, n1), n2), (Vec3){0.0f, 0.0f, 1.0f});
    if (v3_dot(fn, v3_sub(eye, v3_scale(v3_add(v3_add(w0, w1), w2), 0.3333f))) < 0.0f) {
        fn = v3_scale(fn, -1.0f);
    }
    int simple_shade = (!tex && !outline_pass && ((maxx - minx) * (maxy - miny) < 1024));
    uint8_t flat_b = 0, flat_g = 0, flat_r = 0, flat_a = 255;
    if (simple_shade) {
        float ndl = v3_dot(fn, light_dir);
        float li = sh_smoothstep(min_val, max_val, ndl);
        Vec3 col = {
            mat->shade_color.x + (mat->base_color.x - mat->shade_color.x) * li + mat->emissive.x,
            mat->shade_color.y + (mat->base_color.y - mat->shade_color.y) * li + mat->emissive.y,
            mat->shade_color.z + (mat->base_color.z - mat->shade_color.z) * li + mat->emissive.z
        };
        Vec3 wc = v3_scale(v3_add(v3_add(w0, w1), w2), 0.3333f);
        Vec3 vdir = v3_norm(v3_sub(eye, wc), (Vec3){0.0f, 0.0f, 1.0f});
        float rim = sh_clampf(1.0f - fmaxf(v3_dot(fn, vdir), 0.0f) + mat->rim_lift, 0.0f, 1.0f);
        float rim_f = powf(rim, mat->rim_power) * (1.0f - mat->rim_mix + li * mat->rim_mix);
        col.x += mat->rim_color.x * rim_f;
        col.y += mat->rim_color.y * rim_f;
        col.z += mat->rim_color.z * rim_f;
        float alpha = (mat->alpha_mode == 2) ? sh_clampf(mat->base_color.w, 0.0f, 1.0f) : 1.0f;
        flat_a = (uint8_t)(alpha * 255.0f + 0.5f);
        flat_r = sh_premul(sh_lin_to_srgb_u8(col.x), flat_a);
        flat_g = sh_premul(sh_lin_to_srgb_u8(col.y), flat_a);
        flat_b = sh_premul(sh_lin_to_srgb_u8(col.z), flat_a);
    }

    for (int y = miny; y <= maxy; y++) {
        float py = (float)y + 0.5f;
        float px0 = (float)minx + 0.5f;
        float e0 = (px0 - sx1) * (-dx12) + (py - sy1) * (-dy12);
        float e1 = (px0 - sx2) * (-dx20) + (py - sy2) * (-dy20);
        float e2 = (px0 - sx0) * (-dx01) + (py - sy0) * (-dy01);
        float se0 = e0 * sign, se1 = e1 * sign, se2 = e2 * sign;
        float step0 = (-dx12) * sign, step1 = (-dx20) * sign, step2 = (-dx01) * sign;
        size_t row_off = (size_t)y * (size_t)W;
        for (int x = minx; x <= maxx; x++, se0 += step0, se1 += step1, se2 += step2) {
            if (se0 < 0.0f || se1 < 0.0f || se2 < 0.0f) continue;
            float b0 = se0 * inv_abs_a;
            float b1 = se1 * inv_abs_a;
            float b2 = 1.0f - b0 - b1;
            float z = b0 * sz0 + b1 * sz1 + b2 * sz2;
            if (z < 0.0f || z > 1.0f) continue;
            size_t pi = row_off + (size_t)x;
            if (z >= sc->depth[pi]) continue;
            uint8_t *dst = sc->bgra + pi * 4U;
            if (outline_pass) {
                sc->depth[pi] = z;
                dst[0] = out_b; dst[1] = out_g; dst[2] = out_r; dst[3] = 255;
                sc->last_nonempty = 1;
                continue;
            }
            if (simple_shade && flat_a == 255) {
                sc->depth[pi] = z;
                dst[0] = flat_b; dst[1] = flat_g; dst[2] = flat_r; dst[3] = 255;
                sc->last_nonempty = 1;
                continue;
            }
            float tr = 1.0f, tg = 1.0f, tb = 1.0f, ta = 1.0f;
            if (tex && tex->rgba && tex->w > 0 && tex->h > 0) {
                float u = b0 * u0 + b1 * u1 + b2 * u2;
                float v = b0 * v0 + b1 * v1 + b2 * v2;
                u = u - floorf(u); v = v - floorf(v);
                uint32_t tx = (uint32_t)(u * (float)(tex->w - 1U));
                uint32_t ty = (uint32_t)(v * (float)(tex->h - 1U));
                const uint8_t *tp = tex->rgba + ((size_t)ty * (size_t)tex->w + (size_t)tx) * 4U;
                tr = g_srgb_lut[tp[0]]; tg = g_srgb_lut[tp[1]]; tb = g_srgb_lut[tp[2]];
                ta = (float)tp[3] / 255.0f;
            }
            float alpha = sh_clampf(ta * mat->base_color.w, 0.0f, 1.0f);
            if (mat->alpha_mode == 1 && alpha < mat->alpha_cutoff) continue;
            Vec3 n = v3_norm((Vec3){
                b0 * n0.x + b1 * n1.x + b2 * n2.x,
                b0 * n0.y + b1 * n1.y + b2 * n2.y,
                b0 * n0.z + b1 * n1.z + b2 * n2.z
            }, fn);
            Vec3 wp = {
                b0 * w0.x + b1 * w1.x + b2 * w2.x,
                b0 * w0.y + b1 * w1.y + b2 * w2.y,
                b0 * w0.z + b1 * w1.z + b2 * w2.z
            };
            Vec3 vdir = v3_norm(v3_sub(eye, wp), (Vec3){0.0f, 0.0f, 1.0f});
            if (v3_dot(n, vdir) < 0.0f) n = v3_scale(n, -1.0f);
            float li = sh_smoothstep(min_val, max_val, v3_dot(n, light_dir));
            float lr = tr * mat->base_color.x, lg = tg * mat->base_color.y, lb = tb * mat->base_color.z;
            float sr = tr * mat->shade_color.x, sg = tg * mat->shade_color.y, sb = tb * mat->shade_color.z;
            float cr = sr + (lr - sr) * li + mat->emissive.x;
            float cg = sg + (lg - sg) * li + mat->emissive.y;
            float cb = sb + (lb - sb) * li + mat->emissive.z;
            float rim = sh_clampf(1.0f - fmaxf(v3_dot(n, vdir), 0.0f) + mat->rim_lift, 0.0f, 1.0f);
            float rim_f = powf(rim, mat->rim_power) * (1.0f - mat->rim_mix + li * mat->rim_mix);
            cr += mat->rim_color.x * rim_f;
            cg += mat->rim_color.y * rim_f;
            cb += mat->rim_color.z * rim_f;
            if (mat->alpha_mode != 2) alpha = 1.0f;
            uint8_t sa = (uint8_t)(alpha * 255.0f + 0.5f);
            uint8_t pb = sh_premul(sh_lin_to_srgb_u8(cb), sa);
            uint8_t pg = sh_premul(sh_lin_to_srgb_u8(cg), sa);
            uint8_t pr = sh_premul(sh_lin_to_srgb_u8(cr), sa);
            if (mat->alpha_mode == 2 && sa < 255) {
                float inv = 1.0f - (float)sa / 255.0f;
                dst[0] = (uint8_t)fminf(255.0f, pb + dst[0] * inv);
                dst[1] = (uint8_t)fminf(255.0f, pg + dst[1] * inv);
                dst[2] = (uint8_t)fminf(255.0f, pr + dst[2] * inv);
                dst[3] = (uint8_t)fminf(255.0f, sa + dst[3] * inv);
            } else {
                sc->depth[pi] = z;
                dst[0] = pb; dst[1] = pg; dst[2] = pr; dst[3] = sa;
            }
            sc->last_nonempty = 1;
        }
    }
}

/* framing: 0=full, 1=waist, 2=bust. out_bgra_h may be 0 (benchmark mode renders into C11 buffer). */
int32_t syl_vrm_render(int32_t sid, int32_t out_bgra_h, int32_t w, int32_t h, int32_t framing) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || w <= 0 || h <= 0 || w > 4096 || h > 4096) return -1;
    sh_srgb_lut_ensure();
    uint32_t uw = (uint32_t)w, uh = (uint32_t)h;
    size_t npx = (size_t)uw * (size_t)uh;
    if (sc->buf_w != uw || sc->buf_h != uh) {
        free(sc->bgra);
        free(sc->depth);
        sc->bgra = (uint8_t *)malloc(npx * 4U);
        sc->depth = (float *)malloc(npx * sizeof(float));
        if (!sc->bgra || !sc->depth) {
            free(sc->bgra); free(sc->depth);
            sc->bgra = NULL; sc->depth = NULL;
            sc->buf_w = sc->buf_h = 0;
            return -1;
        }
        sc->buf_w = uw; sc->buf_h = uh;
    }
    memset(sc->bgra, 0, npx * 4U);
    for (size_t i = 0; i < npx; i++) sc->depth[i] = 1.0f;
    sc->last_nonempty = 0;

    float min_y = sc->bounds_valid ? sc->bmin.y : 0.0f;
    float max_y = sc->bounds_valid ? sc->bmax.y : 1.6f;
    float height = fmaxf(max_y - min_y, 0.25f);
    float cx = sc->bounds_valid ? (sc->bmin.x + sc->bmax.x) * 0.5f : 0.0f;
    float cz = sc->bounds_valid ? (sc->bmin.z + sc->bmax.z) * 0.5f : 0.0f;

    float target_y = min_y + height * 0.50f;
    float span = height * 1.15f;
    if (framing == 1) { /* waist */
        target_y = min_y + height * 0.72f;
        span = height * 0.62f;
    } else if (framing == 2) { /* bust */
        target_y = min_y + height * 0.84f;
        span = height * 0.38f;
    }
    float fovy = 0.60f;
    float dist = (span * 0.5f) / tanf(fovy * 0.5f);
    if (dist < 0.6f) dist = 0.6f;
    Vec3 eye = {cx, target_y + span * 0.03f, cz + dist};
    Vec3 center = {cx, target_y, cz};
    Mat4 view = m4_look_at_rh(eye, center, (Vec3){0.0f, 1.0f, 0.0f});
    Mat4 proj = m4_perspective_rh_zo(fovy, (float)uw / (float)uh, 0.05f, 50.0f);
    Mat4 vp = m4_mul(proj, view);
    Vec3 light_dir = v3_norm((Vec3){0.32f, 0.55f, 0.77f}, (Vec3){0.0f, 0.0f, 1.0f});

    /* Pass 1: opaque/mask geometry */
    for (int ti = 0; ti < sc->ntris; ti++) {
        ShTri *t = &sc->tris[ti];
        const ShMat *m = &sc->mats[t->mat_idx >= 0 && t->mat_idx < sc->nmats ? t->mat_idx : 0];
        if (m->alpha_mode == 2) continue;
        const ShVert *v0 = &sc->verts[t->i0], *v1 = &sc->verts[t->i1], *v2 = &sc->verts[t->i2];
        Vec4 c0 = m4_xform_v4(vp, (Vec4){v0->cur_pos.x, v0->cur_pos.y, v0->cur_pos.z, 1.0f});
        Vec4 c1 = m4_xform_v4(vp, (Vec4){v1->cur_pos.x, v1->cur_pos.y, v1->cur_pos.z, 1.0f});
        Vec4 c2 = m4_xform_v4(vp, (Vec4){v2->cur_pos.x, v2->cur_pos.y, v2->cur_pos.z, 1.0f});
        sh_vrm_draw_tri(sc, m, c0, c1, c2, v0->cur_pos, v1->cur_pos, v2->cur_pos,
            v0->cur_norm, v1->cur_norm, v2->cur_norm,
            v0->u, v0->v, v1->u, v1->v, v2->u, v2->v, eye, light_dir, 0);
    }
    /* Pass 2: MToon outline inverted-hull pass */
    for (int ti = 0; ti < sc->ntris; ti++) {
        ShTri *t = &sc->tris[ti];
        const ShMat *m = &sc->mats[t->mat_idx >= 0 && t->mat_idx < sc->nmats ? t->mat_idx : 0];
        if (m->outline_mode == 0 || m->outline_width < 1e-5f || m->alpha_mode == 2) continue;
        const ShVert *v0 = &sc->verts[t->i0], *v1 = &sc->verts[t->i1], *v2 = &sc->verts[t->i2];
        Vec3 o0 = v3_add(v0->cur_pos, v3_scale(v0->cur_norm, m->outline_width));
        Vec3 o1 = v3_add(v1->cur_pos, v3_scale(v1->cur_norm, m->outline_width));
        Vec3 o2 = v3_add(v2->cur_pos, v3_scale(v2->cur_norm, m->outline_width));
        Vec4 c0 = m4_xform_v4(vp, (Vec4){o0.x, o0.y, o0.z, 1.0f});
        Vec4 c1 = m4_xform_v4(vp, (Vec4){o1.x, o1.y, o1.z, 1.0f});
        Vec4 c2 = m4_xform_v4(vp, (Vec4){o2.x, o2.y, o2.z, 1.0f});
        sh_vrm_draw_tri(sc, m, c0, c1, c2, o0, o1, o2,
            v0->cur_norm, v1->cur_norm, v2->cur_norm,
            v0->u, v0->v, v1->u, v1->v, v2->u, v2->v, eye, light_dir, 1);
    }
    /* Pass 3: blend geometry */
    for (int ti = 0; ti < sc->ntris; ti++) {
        ShTri *t = &sc->tris[ti];
        const ShMat *m = &sc->mats[t->mat_idx >= 0 && t->mat_idx < sc->nmats ? t->mat_idx : 0];
        if (m->alpha_mode != 2) continue;
        const ShVert *v0 = &sc->verts[t->i0], *v1 = &sc->verts[t->i1], *v2 = &sc->verts[t->i2];
        Vec4 c0 = m4_xform_v4(vp, (Vec4){v0->cur_pos.x, v0->cur_pos.y, v0->cur_pos.z, 1.0f});
        Vec4 c1 = m4_xform_v4(vp, (Vec4){v1->cur_pos.x, v1->cur_pos.y, v1->cur_pos.z, 1.0f});
        Vec4 c2 = m4_xform_v4(vp, (Vec4){v2->cur_pos.x, v2->cur_pos.y, v2->cur_pos.z, 1.0f});
        sh_vrm_draw_tri(sc, m, c0, c1, c2, v0->cur_pos, v1->cur_pos, v2->cur_pos,
            v0->cur_norm, v1->cur_norm, v2->cur_norm,
            v0->u, v0->v, v1->u, v1->v, v2->u, v2->v, eye, light_dir, 0);
    }

    if (out_bgra_h > 0 && (size_t)r4_len(out_bgra_h) >= npx * 4U) {
        sh_write_bytes(out_bgra_h, sc->bgra, npx * 4U);
    }
    return sc->last_nonempty ? 1 : 0;
}

int32_t syl_vrm_save_png(int32_t sid, int32_t path_h) {
    ShVrmScene *sc = sh_vrm_get(sid);
    if (!sc || !sc->bgra || sc->buf_w == 0 || sc->buf_h == 0) return -1;
    size_t plen = 0;
    uint8_t *png = sh_png_encode_rgba_mem(sc->bgra, sc->buf_w, sc->buf_h, &plen);
    if (!png) return -1;
    char *path = sh_dup_cstr(path_h, NULL);
    if (!path) { free(png); return -1; }
    FILE *fp = fopen(path, "wb");
    free(path);
    if (!fp) { free(png); return -1; }
    size_t wr = fwrite(png, 1U, plen, fp);
    int crc = fclose(fp);
    free(png);
    return (wr == plen && crc == 0) ? 0 : -1;
}

/* ============================================================================
 * Live2D 2D Layered Mesh Renderer (Premultiplied BGRA)
 * ============================================================================ */

typedef struct {
    uint8_t *bgra;
    uint32_t w, h;
    float cx, cy, sx, sy;
} ShL2dLayer;

typedef struct {
    int in_use;
    ShL2dLayer *layers;
    int nlayers;
    int use_procedural;
    ShCubismCore core;
} ShL2dScene;

typedef struct {
    int idx;
    int order;
} ShCsmDrawOrder;

static ShL2dScene g_l2d_scenes[SYL_MAX_L2D_SCENES];

static int sh_csm_order_cmp(const void *pa, const void *pb) {
    const ShCsmDrawOrder *a = (const ShCsmDrawOrder *)pa;
    const ShCsmDrawOrder *b = (const ShCsmDrawOrder *)pb;
    if (a->order < b->order) return -1;
    if (a->order > b->order) return 1;
    if (a->idx < b->idx) return -1;
    if (a->idx > b->idx) return 1;
    return 0;
}

static int sh_contains_ci(const char *hay, const char *needle) {
    if (!hay || !needle || !needle[0]) return 0;
    for (const char *h = hay; *h; h++) {
        const char *a = h;
        const char *b = needle;
        while (*a && *b && sh_ascii_lower((unsigned char)*a) == sh_ascii_lower((unsigned char)*b)) {
            a++;
            b++;
        }
        if (*b == '\0') return 1;
    }
    return 0;
}

static void sh_l2d_drawable_color(const char *id, int idx, uint8_t *r, uint8_t *g, uint8_t *b) {
    if (id) {
        if (sh_contains_ci(id, "mouth") || sh_contains_ci(id, "lip")) {
            *r = 206; *g = 82; *b = 108; return;
        }
        if (sh_contains_ci(id, "eye")) {
            *r = 42; *g = 48; *b = 108; return;
        }
        if (sh_contains_ci(id, "hair")) {
            *r = 82; *g = 98; *b = 212; return;
        }
        if (sh_contains_ci(id, "face") || sh_contains_ci(id, "head") || sh_contains_ci(id, "skin")) {
            *r = 252; *g = 224; *b = 212; return;
        }
        if (sh_contains_ci(id, "body") || sh_contains_ci(id, "torso")) {
            *r = 48; *g = 58; *b = 102; return;
        }
    }
    static const uint8_t pal[6][3] = {
        {116, 142, 232}, {238, 184, 168}, {94, 194, 178},
        {214, 132, 198}, {236, 200, 120}, {122, 170, 224}
    };
    int k = (idx >= 0 ? idx : 0) % 6;
    *r = pal[k][0]; *g = pal[k][1]; *b = pal[k][2];
}

int32_t syl_l2d_scene_new(void) {
    int slot = -1;
    for (int i = 0; i < SYL_MAX_L2D_SCENES; i++) {
        if (!g_l2d_scenes[i].in_use) { slot = i; break; }
    }
    if (slot < 0) return -1;
    memset(&g_l2d_scenes[slot], 0, sizeof(ShL2dScene));
    g_l2d_scenes[slot].in_use = 1;
    g_l2d_scenes[slot].use_procedural = 1;
    g_syl_live_scenes++;
    return slot + 1;
}

int32_t syl_l2d_free(int32_t lid) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES) return 0;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return 0;
    sh_cubism_unload(&sc->core);
    for (int i = 0; i < sc->nlayers; i++) free(sc->layers[i].bgra);
    free(sc->layers);
    memset(sc, 0, sizeof(*sc));
    g_syl_live_scenes--;
    return 0;
}

/* Returns: 1 if full 19-symbol Cubism Core loaded + MOC revived + model initialized,
 *          0 if clean fallback (unloadable, incomplete ABI, or missing/invalid MOC),
 *         -1 if invalid scene id or rejected SYLPHIRA_CUBISM_CORE_PATH / basename mismatch. */
int32_t syl_l2d_cubism_load(int32_t lid, int32_t moc_path_h, int32_t req_core_h) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES) return -1;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return -1;
    sh_cubism_unload(&sc->core);

    char *req = sh_dup_cstr(req_core_h, NULL);
    char *cfg = sh_cubism_validate_cfg(req);
    free(req);
    if (!cfg) return -1;

    ShCsmLibHandle lib = sh_csm_dlopen(cfg);
    free(cfg);
    if (!lib) return 0;

    if (!sh_cubism_resolve_all(lib, &sc->core)) {
        sh_csm_dlclose(lib);
        return 0;
    }

    char *moc_path = sh_dup_cstr(moc_path_h, NULL);
    int ok = (moc_path && sh_cubism_init_model(&sc->core, moc_path));
    free(moc_path);
    if (!ok) {
        sh_cubism_unload(&sc->core);
        return 0;
    }
    return 1;
}

/* out_info_h (20 bytes = 5 i32): version, latest_moc_ver, moc_ver, param_count, drawable_count */
int32_t syl_l2d_cubism_info(int32_t lid, int32_t out_info_h) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES) return -1;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return -1;
    if (!sc->core.model_ready || !sc->core.model) {
        if (out_info_h > 0 && r4_len(out_info_h) >= 20) {
            for (int i = 0; i < 5; i++) (void)r4_set32(out_info_h, i, 0);
        }
        return 0;
    }
    if (out_info_h > 0 && r4_len(out_info_h) >= 20) {
        int pcnt = sc->core.get_parameter_count(sc->core.model);
        int dcnt = sc->core.get_drawable_count(sc->core.model);
        (void)r4_set32(out_info_h, 0, (int32_t)sc->core.version);
        (void)r4_set32(out_info_h, 1, (int32_t)sc->core.latest_moc_version);
        (void)r4_set32(out_info_h, 2, (int32_t)sc->core.moc_version);
        (void)r4_set32(out_info_h, 3, (int32_t)pcnt);
        (void)r4_set32(out_info_h, 4, (int32_t)dcnt);
    }
    return 1;
}

int32_t syl_l2d_set_param(int32_t lid, int32_t id_h, int32_t val_bits) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES) return -1;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return -1;
    if (!sc->core.model_ready || !sc->core.model) return 0;
    char *id = sh_dup_cstr(id_h, NULL);
    if (!id) return 0;
    int updated = sh_cubism_set_param(&sc->core, id, sh_i2f(val_bits));
    free(id);
    if (updated) {
        sc->core.update_model(sc->core.model);
        return 1;
    }
    return 0;
}

/* out_xy_h (8 bytes = 2 f32 bit patterns): x, y */
int32_t syl_l2d_get_vertex(int32_t lid, int32_t draw_idx, int32_t vert_idx, int32_t out_xy_h) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES) return -1;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return -1;
    if (!sc->core.model_ready || !sc->core.model || draw_idx < 0 || vert_idx < 0) return 0;
    if (out_xy_h <= 0 || r4_len(out_xy_h) < 8) return -1;
    int dcnt = sc->core.get_drawable_count(sc->core.model);
    if (draw_idx >= dcnt || dcnt > SH_CSM_MAX_DRAWABLES) return 0;
    const int *vcounts = sc->core.get_drawable_vertex_counts(sc->core.model);
    const ShCsmVector2 **vpos = sc->core.get_drawable_vertex_positions(sc->core.model);
    if (!vcounts || !vpos || !vpos[draw_idx]) return 0;
    int vcnt = vcounts[draw_idx];
    if (vcnt <= 0 || vcnt > SH_CSM_MAX_VERTS_PER_DRAW || vert_idx >= vcnt) return 0;
    ShCsmVector2 p = vpos[draw_idx][vert_idx];
    if (!isfinite(p.X) || !isfinite(p.Y)) return 0;
    (void)r4_set32(out_xy_h, 0, sh_f2i(p.X));
    (void)r4_set32(out_xy_h, 1, sh_f2i(p.Y));
    return 1;
}

int32_t syl_l2d_add_layer_png(int32_t lid, int32_t path_h) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES) return -1;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return -1;
    int32_t fh = syl_file_read_max(path_h, (int32_t)SYL_MAX_TEX_BYTES);
    if (fh <= 0) return -1;
    size_t flen = 0;
    uint8_t *fb = sh_dup_bytes(fh, &flen);
    (void)r4_free(fh);
    if (!fb) return -1;
    uint32_t tw = 0, th = 0;
    uint8_t *bgra = sh_png_decode_mem(fb, flen, &tw, &th, 1);
    free(fb);
    if (!bgra) return -1;
    ShL2dLayer *nl = (ShL2dLayer *)realloc(sc->layers, (size_t)(sc->nlayers + 1) * sizeof(ShL2dLayer));
    if (!nl) { free(bgra); return -1; }
    sc->layers = nl;
    ShL2dLayer *lay = &sc->layers[sc->nlayers++];
    lay->bgra = bgra; lay->w = tw; lay->h = th;
    lay->cx = 0.5f; lay->cy = 0.5f; lay->sx = 1.0f; lay->sy = 1.0f;
    sc->use_procedural = 0;
    return sc->nlayers;
}

static void sh_blend_px(uint8_t *dst, uint8_t pb, uint8_t pg, uint8_t pr, uint8_t sa) {
    if (sa == 0) return;
    if (sa == 255) {
        dst[0] = pb; dst[1] = pg; dst[2] = pr; dst[3] = 255;
        return;
    }
    float inv = 1.0f - (float)sa / 255.0f;
    dst[0] = (uint8_t)fminf(255.0f, pb + dst[0] * inv);
    dst[1] = (uint8_t)fminf(255.0f, pg + dst[1] * inv);
    dst[2] = (uint8_t)fminf(255.0f, pr + dst[2] * inv);
    dst[3] = (uint8_t)fminf(255.0f, sa + dst[3] * inv);
}

static void sh_draw_ellipse(uint8_t *buf, int w, int h, float cx, float cy, float rx, float ry, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
    int x0 = (int)floorf(cx - rx - 1.0f), x1 = (int)ceilf(cx + rx + 1.0f);
    int y0 = (int)floorf(cy - ry - 1.0f), y1 = (int)ceilf(cy + ry + 1.0f);
    if (x0 < 0) x0 = 0;
    if (x1 >= w) x1 = w - 1;
    if (y0 < 0) y0 = 0;
    if (y1 >= h) y1 = h - 1;
    float irx = 1.0f / fmaxf(rx, 0.5f), iry = 1.0f / fmaxf(ry, 0.5f);
    uint8_t pb = sh_premul(b, a), pg = sh_premul(g, a), pr = sh_premul(r, a);
    for (int y = y0; y <= y1; y++) {
        float dy = ((float)y + 0.5f - cy) * iry;
        for (int x = x0; x <= x1; x++) {
            float dx = ((float)x + 0.5f - cx) * irx;
            if (dx * dx + dy * dy <= 1.0f) {
                sh_blend_px(buf + ((size_t)y * (size_t)w + (size_t)x) * 4U, pb, pg, pr, a);
            }
        }
    }
}

static void sh_l2d_draw_tri(
    uint8_t *buf, int w, int h,
    float x0, float y0, float x1, float y1, float x2, float y2,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
) {
    if (a == 0) return;
    float area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
    if (!isfinite(area) || fabsf(area) < 1e-4f) return;
    if (area < 0.0f) {
        float tx = x1, ty = y1;
        x1 = x2; y1 = y2;
        x2 = tx; y2 = ty;
    }
    int min_x = (int)floorf(fminf(x0, fminf(x1, x2)));
    int max_x = (int)ceilf(fmaxf(x0, fmaxf(x1, x2)));
    int min_y = (int)floorf(fminf(y0, fminf(y1, y2)));
    int max_y = (int)ceilf(fmaxf(y0, fmaxf(y1, y2)));
    if (min_x < 0) min_x = 0;
    if (max_x >= w) max_x = w - 1;
    if (min_y < 0) min_y = 0;
    if (max_y >= h) max_y = h - 1;
    if (min_x > max_x || min_y > max_y) return;
    uint8_t pb = sh_premul(b, a), pg = sh_premul(g, a), pr = sh_premul(r, a);
    for (int y = min_y; y <= max_y; y++) {
        float py = (float)y + 0.5f;
        for (int x = min_x; x <= max_x; x++) {
            float px = (float)x + 0.5f;
            float e0 = (x1 - x0) * (py - y0) - (y1 - y0) * (px - x0);
            float e1 = (x2 - x1) * (py - y1) - (y2 - y1) * (px - x1);
            float e2 = (x0 - x2) * (py - y2) - (y0 - y2) * (px - x2);
            if (e0 >= 0.0f && e1 >= 0.0f && e2 >= 0.0f) {
                sh_blend_px(buf + ((size_t)y * (size_t)w + (size_t)x) * 4U, pb, pg, pr, a);
            }
        }
    }
}

static void sh_l2d_raster_cubism(ShCubismCore *c, uint8_t *buf, int w, int h, int framing) {
    if (!c || !c->model_ready || !c->model) return;
    int dcnt = c->get_drawable_count(c->model);
    if (dcnt <= 0 || dcnt > SH_CSM_MAX_DRAWABLES) return;
    const char **dids = c->get_drawable_ids(c->model);
    const int *vcounts = c->get_drawable_vertex_counts(c->model);
    const ShCsmVector2 **vpos = c->get_drawable_vertex_positions(c->model);
    const int *icounts = c->get_drawable_index_counts(c->model);
    const unsigned short **indices = c->get_drawable_indices(c->model);
    const int *orders = c->get_drawable_render_orders(c->model);
    const float *opacities = c->get_drawable_opacities(c->model);
    if (!dids || !vcounts || !vpos || !icounts || !indices || !orders || !opacities) return;

    ShCsmDrawOrder *sorted = (ShCsmDrawOrder *)malloc((size_t)dcnt * sizeof(ShCsmDrawOrder));
    if (!sorted) return;
    for (int i = 0; i < dcnt; i++) {
        sorted[i].idx = i;
        sorted[i].order = orders[i];
    }
    qsort(sorted, (size_t)dcnt, sizeof(ShCsmDrawOrder), sh_csm_order_cmp);

    float scale = (framing == 2) ? 1.80f : (framing == 1) ? 1.35f : 1.00f;
    float cy_frac = (framing == 2) ? 0.64f : (framing == 1) ? 0.56f : 0.50f;
    float unit = (float)(w < h ? w : h) * 0.42f * scale;
    float ox = (float)w * 0.5f;
    float oy = (float)h * cy_frac;

    for (int si = 0; si < dcnt; si++) {
        int di = sorted[si].idx;
        float op = opacities[di];
        if (!isfinite(op) || op <= 0.0f) continue;
        uint8_t a = (uint8_t)sh_clampf(op * 255.0f, 0.0f, 255.0f);
        if (a == 0) continue;
        int vcnt = vcounts[di];
        int icnt = icounts[di];
        const ShCsmVector2 *vp = vpos[di];
        const unsigned short *ix = indices[di];
        if (!vp || !ix || vcnt <= 0 || vcnt > SH_CSM_MAX_VERTS_PER_DRAW ||
            icnt < 3 || icnt > SH_CSM_MAX_INDICES_PER_DRAW) {
            continue;
        }
        uint8_t r = 0, g = 0, b = 0;
        sh_l2d_drawable_color(dids[di], di, &r, &g, &b);
        for (int ti = 0; ti + 2 < icnt; ti += 3) {
            uint32_t i0 = (uint32_t)ix[ti];
            uint32_t i1 = (uint32_t)ix[ti + 1];
            uint32_t i2 = (uint32_t)ix[ti + 2];
            if (i0 >= (uint32_t)vcnt || i1 >= (uint32_t)vcnt || i2 >= (uint32_t)vcnt) continue;
            ShCsmVector2 p0 = vp[i0], p1 = vp[i1], p2 = vp[i2];
            if (!isfinite(p0.X) || !isfinite(p0.Y) || !isfinite(p1.X) || !isfinite(p1.Y) ||
                !isfinite(p2.X) || !isfinite(p2.Y)) {
                continue;
            }
            sh_l2d_draw_tri(
                buf, w, h,
                ox + p0.X * unit, oy - p0.Y * unit,
                ox + p1.X * unit, oy - p1.Y * unit,
                ox + p2.X * unit, oy - p2.Y * unit,
                r, g, b, a
            );
        }
    }
    free(sorted);
}

/* pose_h (6 floats): angle_x, angle_y, angle_z, mouth_open, eye_open, breath */
int32_t syl_l2d_render(int32_t lid, int32_t out_bgra_h, int32_t w, int32_t h, int32_t framing, int32_t pose_h) {
    if (lid <= 0 || lid > SYL_MAX_L2D_SCENES || out_bgra_h <= 0 || w <= 0 || h <= 0) return -1;
    ShL2dScene *sc = &g_l2d_scenes[lid - 1];
    if (!sc->in_use) return -1;
    size_t need = (size_t)w * (size_t)h * 4U;
    if ((size_t)r4_len(out_bgra_h) < need) return -1;
    uint8_t *buf = (uint8_t *)calloc(1, need);
    if (!buf) return -1;

    int has_pose = (pose_h > 0 && r4_len(pose_h) >= 24);
    float ax = 0.0f, ay = 0.0f, az = 0.0f, mopen = 0.0f, eopen = 1.0f, breath = 0.0f;
    if (has_pose) {
        ax = sh_clampf(sh_i2f(r4_get32(pose_h, 0)), -30.0f, 30.0f);
        ay = sh_clampf(sh_i2f(r4_get32(pose_h, 1)), -30.0f, 30.0f);
        az = sh_clampf(sh_i2f(r4_get32(pose_h, 2)), -30.0f, 30.0f);
        mopen = sh_clampf(sh_i2f(r4_get32(pose_h, 3)), 0.0f, 1.0f);
        eopen = sh_clampf(sh_i2f(r4_get32(pose_h, 4)), 0.0f, 1.0f);
        breath = sh_clampf(sh_i2f(r4_get32(pose_h, 5)), -1.0f, 1.0f);
    }

    if (sc->core.model_ready && sc->core.model) {
        if (has_pose) {
            sh_cubism_apply_pose(&sc->core, ax, ay, az, mopen, eopen, breath);
        } else {
            sc->core.update_model(sc->core.model);
        }
        sh_l2d_raster_cubism(&sc->core, buf, w, h, framing);
    } else if (sc->nlayers > 0 && !sc->use_procedural) {
        int offx = (int)(ax * 0.25f);
        int offy = (int)(-ay * 0.25f + breath * 1.5f);
        for (int li = 0; li < sc->nlayers; li++) {
            const ShL2dLayer *lay = &sc->layers[li];
            uint32_t cy = 0, ch = lay->h;
            if (framing == 1) ch = (uint32_t)fmaxf(1.0f, (float)lay->h * 0.58f);
            else if (framing == 2) ch = (uint32_t)fmaxf(1.0f, (float)lay->h * 0.36f);
            for (int y = 0; y < h; y++) {
                int sy = (int)(cy + ((uint32_t)y * ch) / (uint32_t)h) - offy;
                if (sy < 0 || sy >= (int)lay->h) continue;
                for (int x = 0; x < w; x++) {
                    int sx = (int)(((uint32_t)x * lay->w) / (uint32_t)w) - offx;
                    if (sx < 0 || sx >= (int)lay->w) continue;
                    const uint8_t *sp = lay->bgra + ((size_t)sy * (size_t)lay->w + (size_t)sx) * 4U;
                    sh_blend_px(buf + ((size_t)y * (size_t)w + (size_t)x) * 4U, sp[0], sp[1], sp[2], sp[3]);
                }
            }
        }
    } else {
        float scale = (framing == 2) ? 1.8f : (framing == 1) ? 1.35f : 1.0f;
        float cx = (float)w * 0.5f + ax * 0.3f;
        float cy = (float)h * ((framing == 2) ? 0.62f : (framing == 1) ? 0.55f : 0.48f) - ay * 0.25f + breath * 2.0f;
        float s = (float)(w < h ? w : h) * 0.26f * scale;
        sh_draw_ellipse(buf, w, h, cx, cy + s * 0.95f, s * 0.95f, s * 1.15f, 44, 52, 92, 255);
        sh_draw_ellipse(buf, w, h, cx, cy - s * 0.05f, s * 0.88f, s * 0.92f, 84, 98, 210, 255);
        sh_draw_ellipse(buf, w, h, cx, cy + s * 0.02f, s * 0.68f, s * 0.72f, 252, 224, 212, 255);
        float ey = cy - s * 0.04f;
        float eh = fmaxf(1.0f, s * 0.14f * eopen);
        sh_draw_ellipse(buf, w, h, cx - s * 0.26f, ey, s * 0.11f, eh, 38, 42, 96, 255);
        sh_draw_ellipse(buf, w, h, cx + s * 0.26f, ey, s * 0.11f, eh, 38, 42, 96, 255);
        float mh = fmaxf(1.0f, s * (0.04f + 0.14f * mopen));
        sh_draw_ellipse(buf, w, h, cx, cy + s * 0.32f, s * 0.14f, mh, 198, 86, 108, 255);
    }

    sh_write_bytes(out_bgra_h, buf, need);
    free(buf);
    return 1;
}

#endif /* !SYLPHIRA_FFI_STANDALONE */

#ifdef SYLPHIRA_FFI_STANDALONE

#include "../../crates/sylphira-ffi/include/sylphira.h"

#if defined(_MSC_VER)
static __declspec(thread) char g_syl_ffi_err[512];
#else
static _Thread_local char g_syl_ffi_err[512];
#endif

static int32_t sh_ffi_fail(int32_t code, const char *msg) {
    if (!msg) {
        g_syl_ffi_err[0] = '\0';
        return code;
    }
    size_t n = strlen(msg);
    if (n >= sizeof(g_syl_ffi_err)) n = sizeof(g_syl_ffi_err) - 1U;
    memcpy(g_syl_ffi_err, msg, n);
    g_syl_ffi_err[n] = '\0';
    return code;
}

static int32_t sh_ffi_failf2(int32_t code, const char *prefix, const char *detail) {
    char buf[512];
    int n = snprintf(buf, sizeof(buf), "%s%s", prefix ? prefix : "", detail ? detail : "");
    if (n < 0) buf[0] = '\0';
    return sh_ffi_fail(code, buf);
}

static float sh_ffi_clamp_lip(float v, float lo, float hi) {
    uint32_t bits = 0U;
    memcpy(&bits, &v, sizeof(bits));
    if ((bits & 0x7F800000U) == 0x7F800000U) {
        if ((bits & 0x007FFFFFU) != 0U) return 0.0f; /* NaN -> 0 */
        return (bits & 0x80000000U) ? lo : hi;       /* +/-Inf -> lo/hi */
    }
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static char *sh_ffi_join_path(const char *dir, const char *name) {
    size_t dl = strlen(dir);
    size_t nl = strlen(name);
    int need_sep = (dl > 0U && dir[dl - 1U] != '/' && dir[dl - 1U] != '\\');
    char *out = (char *)malloc(dl + (size_t)need_sep + nl + 1U);
    if (!out) return NULL;
    memcpy(out, dir, dl);
    size_t pos = dl;
    if (need_sep) out[pos++] = '/';
    memcpy(out + pos, name, nl + 1U);
    return out;
}

static const char *const g_syl_state_names[12] = {
    "idle", "talking", "excited", "sad", "angry", "disgusted",
    "thinking", "working", "waiting", "done", "dreaming", "listening"
};

struct SylphiraAvatar {
    int is_static;
    uint32_t caps;
    uint32_t state;
    int mouth_open;
    uint32_t src_w;
    uint32_t src_h;
    ShAnimImg slots[24];
    int has_slot[24];
    const uint8_t *cur_pixels;
};

static const uint8_t *sh_ffi_active_pixels(const struct SylphiraAvatar *av) {
    if (av->is_static) {
        return (av->has_slot[0] && av->slots[0].nframes > 0U) ? av->slots[0].frames[0].bgra : NULL;
    }
    if (av->mouth_open) {
        if (av->state != 0U && av->state != 1U && av->has_slot[12U + av->state]) {
            return av->slots[12U + av->state].frames[0].bgra;
        }
        if (av->has_slot[1]) {
            return av->slots[1].frames[0].bgra;
        }
    }
    if (av->state < 12U && av->has_slot[av->state]) {
        return av->slots[av->state].frames[0].bgra;
    }
    return av->has_slot[0] ? av->slots[0].frames[0].bgra : NULL;
}

static void sh_ffi_avatar_free_slots(struct SylphiraAvatar *av) {
    for (int i = 0; i < 24; i++) {
        if (av->has_slot[i]) {
            sh_anim_free_contents(&av->slots[i]);
            av->has_slot[i] = 0;
        }
    }
}

const char *sylphira_last_error(void) {
    return g_syl_ffi_err;
}

int32_t sylphira_static_open(const char *path, struct SylphiraAvatar **out) {
    if (!out) return sh_ffi_fail(SYLPHIRA_ERR_NULL, "out is null");
    *out = NULL;
    if (!path) return sh_ffi_fail(SYLPHIRA_ERR_NULL, "path is null");
    if (!sh_is_valid_utf8(path)) return sh_ffi_fail(SYLPHIRA_ERR_UTF8, "path is not valid UTF-8");
    if (!sh_path_is_file_cstr(path)) {
        return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "failed to open avatar file: ", path);
    }
    uint32_t pw = 0U, ph = 0U;
    int prc = sh_img_peek_file_cstr(path, &pw, &ph);
    if (prc == -2) return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "image dimensions exceed budget: ", path);
    if (prc != 0) return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "unsupported or invalid image: ", path);

    ShAnimImg img;
    memset(&img, 0, sizeof(img));
    if (sh_anim_decode_file_cstr(path, &img) != 0 || img.nframes == 0U || !img.frames[0].bgra) {
        sh_anim_free_contents(&img);
        return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "failed to decode image: ", path);
    }
    struct SylphiraAvatar *av = (struct SylphiraAvatar *)calloc(1U, sizeof(*av));
    if (!av) {
        sh_anim_free_contents(&img);
        return sh_ffi_fail(SYLPHIRA_ERR_LOAD, "out of memory");
    }
    av->is_static = 1;
    av->caps = 0U;
    av->state = 0U;
    av->mouth_open = 0;
    av->src_w = img.w;
    av->src_h = img.h;
    av->slots[0] = img;
    av->has_slot[0] = 1;
    av->cur_pixels = img.frames[0].bgra;
    *out = av;
    return SYLPHIRA_OK;
}

int32_t sylphira_sprite_open(const char *dir, struct SylphiraAvatar **out) {
    if (!out) return sh_ffi_fail(SYLPHIRA_ERR_NULL, "out is null");
    *out = NULL;
    if (!dir) return sh_ffi_fail(SYLPHIRA_ERR_NULL, "dir is null");
    if (!sh_is_valid_utf8(dir)) return sh_ffi_fail(SYLPHIRA_ERR_UTF8, "dir is not valid UTF-8");
    if (!sh_path_is_dir_cstr(dir)) {
        return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "sprite path is not a directory: ", dir);
    }

    char *idle_path = sh_ffi_join_path(dir, "idle.png");
    if (!idle_path) return sh_ffi_fail(SYLPHIRA_ERR_LOAD, "out of memory");
    if (!sh_path_is_file_cstr(idle_path)) {
        free(idle_path);
        return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "missing idle.png in ", dir);
    }

    struct SylphiraAvatar *av = (struct SylphiraAvatar *)calloc(1U, sizeof(*av));
    if (!av) {
        free(idle_path);
        return sh_ffi_fail(SYLPHIRA_ERR_LOAD, "out of memory");
    }

    uint64_t total_px = 0ULL;
    uint32_t pw = 0U, ph = 0U;
    if (sh_img_peek_file_cstr(idle_path, &pw, &ph) != 0 ||
        (uint64_t)pw * (uint64_t)ph > (uint64_t)SYLPHIRA_MAX_SPRITE_PIXELS) {
        free(idle_path);
        free(av);
        return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "invalid idle.png in ", dir);
    }
    if (sh_anim_decode_file_cstr(idle_path, &av->slots[0]) != 0 || av->slots[0].nframes == 0U) {
        free(idle_path);
        sh_ffi_avatar_free_slots(av);
        free(av);
        return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "failed to decode idle.png in ", dir);
    }
    free(idle_path);
    av->has_slot[0] = 1;
    av->src_w = av->slots[0].w;
    av->src_h = av->slots[0].h;
    total_px += (uint64_t)av->src_w * (uint64_t)av->src_h;

    int has_states = 0;
    int has_lip = 0;
    for (int st = 1; st < 12; st++) {
        char fname[64];
        snprintf(fname, sizeof(fname), "%s.png", g_syl_state_names[st]);
        char *fp = sh_ffi_join_path(dir, fname);
        if (!fp) { sh_ffi_avatar_free_slots(av); free(av); return sh_ffi_fail(SYLPHIRA_ERR_LOAD, "out of memory"); }
        if (sh_path_is_file_cstr(fp)) {
            uint32_t sw = 0U, sh = 0U;
            if (sh_img_peek_file_cstr(fp, &sw, &sh) != 0 || sw != av->src_w || sh != av->src_h ||
                total_px + (uint64_t)sw * (uint64_t)sh > (uint64_t)SYLPHIRA_MAX_SPRITE_PIXELS) {
                free(fp);
                sh_ffi_avatar_free_slots(av);
                free(av);
                return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "invalid or mismatched sprite: ", fname);
            }
            if (sh_anim_decode_file_cstr(fp, &av->slots[st]) != 0 || av->slots[st].nframes == 0U) {
                free(fp);
                sh_ffi_avatar_free_slots(av);
                free(av);
                return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "failed to decode sprite: ", fname);
            }
            av->has_slot[st] = 1;
            total_px += (uint64_t)sw * (uint64_t)sh;
            if (st == 1) has_lip = 1;
            else has_states = 1;
        }
        free(fp);

        if (st >= 2) {
            snprintf(fname, sizeof(fname), "%s-talking.png", g_syl_state_names[st]);
            fp = sh_ffi_join_path(dir, fname);
            if (!fp) { sh_ffi_avatar_free_slots(av); free(av); return sh_ffi_fail(SYLPHIRA_ERR_LOAD, "out of memory"); }
            if (sh_path_is_file_cstr(fp)) {
                uint32_t sw = 0U, sh = 0U;
                if (sh_img_peek_file_cstr(fp, &sw, &sh) != 0 || sw != av->src_w || sh != av->src_h ||
                    total_px + (uint64_t)sw * (uint64_t)sh > (uint64_t)SYLPHIRA_MAX_SPRITE_PIXELS) {
                    free(fp);
                    sh_ffi_avatar_free_slots(av);
                    free(av);
                    return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "invalid or mismatched sprite: ", fname);
                }
                if (sh_anim_decode_file_cstr(fp, &av->slots[12 + st]) != 0 || av->slots[12 + st].nframes == 0U) {
                    free(fp);
                    sh_ffi_avatar_free_slots(av);
                    free(av);
                    return sh_ffi_failf2(SYLPHIRA_ERR_LOAD, "failed to decode sprite: ", fname);
                }
                av->has_slot[12 + st] = 1;
                total_px += (uint64_t)sw * (uint64_t)sh;
                has_states = 1;
                has_lip = 1;
            }
            free(fp);
        }
    }

    av->caps = (has_states ? SYLPHIRA_CAP_STATES : 0U) | (has_lip ? SYLPHIRA_CAP_LIP_SYNC : 0U);
    av->cur_pixels = sh_ffi_active_pixels(av);
    *out = av;
    return SYLPHIRA_OK;
}

void sylphira_free(struct SylphiraAvatar *avatar) {
    if (!avatar) return;
    sh_ffi_avatar_free_slots(avatar);
    free(avatar);
}

uint32_t sylphira_capabilities(const struct SylphiraAvatar *avatar) {
    return avatar ? avatar->caps : 0U;
}

int32_t sylphira_set_state(struct SylphiraAvatar *avatar, uint32_t state) {
    if (!avatar) return sh_ffi_fail(SYLPHIRA_ERR_NULL, "avatar is null");
    if (state >= 12U) return sh_ffi_fail(SYLPHIRA_ERR_STATE, "unknown state");
    if (avatar->is_static) return SYLPHIRA_OK;
    const uint8_t *before = avatar->cur_pixels;
    avatar->state = state;
    avatar->cur_pixels = sh_ffi_active_pixels(avatar);
    return (avatar->cur_pixels != before) ? 1 : 0;
}

int32_t sylphira_set_lip_sync(struct SylphiraAvatar *avatar, float open, float form) {
    if (!avatar) return sh_ffi_fail(SYLPHIRA_ERR_NULL, "avatar is null");
    float co = sh_ffi_clamp_lip(open, 0.0f, 1.0f);
    float cf = sh_ffi_clamp_lip(form, -1.0f, 1.0f);
    (void)cf;
    if (avatar->is_static) return SYLPHIRA_OK;
    const uint8_t *before = avatar->cur_pixels;
    if (!avatar->mouth_open && co >= 0.30f) {
        avatar->mouth_open = 1;
    } else if (avatar->mouth_open && co <= 0.15f) {
        avatar->mouth_open = 0;
    }
    avatar->cur_pixels = sh_ffi_active_pixels(avatar);
    return (avatar->cur_pixels != before) ? 1 : 0;
}

const uint8_t *sylphira_frame(
    const struct SylphiraAvatar *avatar,
    uint32_t *width,
    uint32_t *height
) {
    if (!avatar) {
        (void)sh_ffi_fail(SYLPHIRA_ERR_NULL, "avatar is null");
        return NULL;
    }
    if (width) *width = avatar->src_w;
    if (height) *height = avatar->src_h;
    return avatar->cur_pixels;
}

#endif /* SYLPHIRA_FFI_STANDALONE */

