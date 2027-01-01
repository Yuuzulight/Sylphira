#if defined(_WIN32)
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#elif defined(__APPLE__)
#define _DARWIN_C_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#if !defined(_WIN32)
#include <unistd.h>
#else
#include <direct.h>
#endif

#include "../../crates/sylphira-ffi/include/sylphira.h"

static int g_fails = 0;

static void check(int cond, const char *msg) {
    if (!cond) {
        fprintf(stderr, "FAIL: %s\n", msg);
        g_fails++;
    }
}

static void put_be32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)((v >> 24) & 0xFFU);
    p[1] = (uint8_t)((v >> 16) & 0xFFU);
    p[2] = (uint8_t)((v >> 8) & 0xFFU);
    p[3] = (uint8_t)(v & 0xFFU);
}

static void put_le32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFU);
    p[1] = (uint8_t)((v >> 8) & 0xFFU);
    p[2] = (uint8_t)((v >> 16) & 0xFFU);
    p[3] = (uint8_t)((v >> 24) & 0xFFU);
}

static uint32_t test_crc32(const uint8_t *d, size_t n) {
    uint32_t c = 0xFFFFFFFFU;
    for (size_t i = 0; i < n; i++) {
        c ^= d[i];
        for (int k = 0; k < 8; k++) c = (c & 1U) ? (0xEDB88320U ^ (c >> 1)) : (c >> 1);
    }
    return c ^ 0xFFFFFFFFU;
}

static uint32_t test_adler32(const uint8_t *d, size_t n) {
    uint32_t a = 1U, b = 0U;
    for (size_t i = 0; i < n; i++) {
        a = (a + d[i]) % 65521U;
        b = (b + a) % 65521U;
    }
    return (b << 16) | a;
}

static size_t write_chunk(uint8_t *out, const char type[4], const uint8_t *data, size_t len) {
    put_be32(out, (uint32_t)len);
    memcpy(out + 4, type, 4);
    if (len > 0) memcpy(out + 8, data, len);
    uint32_t crc = test_crc32(out + 4, 4 + len);
    put_be32(out + 8 + len, crc);
    return 12 + len;
}

static int write_solid_rgba_png(const char *path, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
    static const uint8_t sig[8] = {137, 80, 78, 71, 13, 10, 26, 10};
    uint8_t ihdr[13] = {0};
    put_be32(ihdr, 2U); put_be32(ihdr + 4, 1U);
    ihdr[8] = 8; ihdr[9] = 6;
    uint8_t raw[9] = {0, r, g, b, a, r, g, b, a};
    uint8_t z[16];
    z[0] = 0x78; z[1] = 0x01;
    z[2] = 0x01; z[3] = 9; z[4] = 0; z[5] = (uint8_t)(~9U & 0xFFU); z[6] = 0xFF;
    memcpy(z + 7, raw, 9);
    /* Wait: zlib stored block len is 16-bit LE + one's complement */
    uint32_t adl = test_adler32(raw, 9);
    uint8_t zbuf[20];
    zbuf[0] = 0x78; zbuf[1] = 0x01;
    zbuf[2] = 0x01; zbuf[3] = 9; zbuf[4] = 0; zbuf[5] = 0xF6; zbuf[6] = 0xFF;
    memcpy(zbuf + 7, raw, 9);
    put_be32(zbuf + 16, adl);
    (void)z;
    uint8_t file[128];
    size_t p = 0;
    memcpy(file + p, sig, 8); p += 8;
    p += write_chunk(file + p, "IHDR", ihdr, 13);
    p += write_chunk(file + p, "IDAT", zbuf, 20);
    p += write_chunk(file + p, "IEND", NULL, 0);
    FILE *fp = fopen(path, "wb");
    if (!fp) return -1;
    fwrite(file, 1, p, fp);
    return fclose(fp);
}

/* Minimal valid 2x1 2-color GIF89a */
static int write_tiny_gif(const char *path) {
    /* GCT: index 0 = (255,0,0), index 1 = (0,0,255) */
    static const uint8_t gif[] = {
        'G','I','F','8','9','a',
        2,0, 1,0, 0x80, 0, 0,
        255,0,0, 0,0,255,
        0x21,0xF9, 4, 0, 5,0, 0, 0,
        0x2C, 0,0, 0,0, 2,0, 1,0, 0,
        2,          /* LZW min code size = 2 */
        2, 0x4C, 0x01, /* clear(4), 0, 1, eoi(5) packed LSB-first: 100 000 001 101 -> 01001100? wait let's pack exact */
        0,
        0x3B
    };
    /* Pack 3-bit codes LSB-first: clear=4(100), px0=0(000), px1=1(001), eoi=5(101)
     * Bits: 0..2=100, 3..5=000, 6..8=001, 9..11=101 -> 0b101_001_000_100 = 0xA44 -> bytes 0x44, 0x0A */
    uint8_t fixed[sizeof(gif)];
    memcpy(fixed, gif, sizeof(gif));
    fixed[sizeof(gif) - 4] = 0x44;
    fixed[sizeof(gif) - 3] = 0x0A;
    FILE *fp = fopen(path, "wb");
    if (!fp) return -1;
    fwrite(fixed, 1, sizeof(fixed), fp);
    return fclose(fp);
}

/* Minimal valid lossy VP8 WebP header (must be rejected cleanly with SYLPHIRA_ERR_LOAD) */
static int write_lossy_webp(const char *path) {
    uint8_t buf[28];
    memset(buf, 0, sizeof(buf));
    memcpy(buf, "RIFF", 4);
    put_le32(buf + 4, 20U);
    memcpy(buf + 8, "WEBP", 4);
    memcpy(buf + 12, "VP8 ", 4);
    put_le32(buf + 16, 8U);
    FILE *fp = fopen(path, "wb");
    if (!fp) return -1;
    fwrite(buf, 1, sizeof(buf), fp);
    return fclose(fp);
}

int main(void) {
    char tmpdir[] = "/tmp/syl-ffi-smoke-XXXXXX";
#if defined(_WIN32)
    (void)_mkdir("syl-ffi-smoke");
    strcpy(tmpdir, "syl-ffi-smoke");
#else
    if (!mkdtemp(tmpdir)) {
        fprintf(stderr, "FAIL: mkdtemp\n");
        return 1;
    }
#endif
    char p_static[512], p_missing[512], p_gif[512], p_lossy[512];
    char p_dir[512], p_idle[544], p_talk[544], p_think[544];
    snprintf(p_static, sizeof(p_static), "%s/a.png", tmpdir);
    snprintf(p_missing, sizeof(p_missing), "%s/nope.png", tmpdir);
    snprintf(p_gif, sizeof(p_gif), "%s/g.gif", tmpdir);
    snprintf(p_lossy, sizeof(p_lossy), "%s/lossy.webp", tmpdir);
    snprintf(p_dir, sizeof(p_dir), "%s/sprites", tmpdir);
    snprintf(p_idle, sizeof(p_idle), "%s/idle.png", p_dir);
    snprintf(p_talk, sizeof(p_talk), "%s/talking.png", p_dir);
    snprintf(p_think, sizeof(p_think), "%s/thinking.png", p_dir);
#if defined(_WIN32)
    _mkdir(p_dir);
#else
    mkdir(p_dir, 0700);
#endif

    check(write_solid_rgba_png(p_static, 200, 100, 50, 128) == 0, "write static png");
    check(write_tiny_gif(p_gif) == 0, "write tiny gif");
    check(write_lossy_webp(p_lossy) == 0, "write lossy webp");
    check(write_solid_rgba_png(p_idle, 1, 0, 0, 255) == 0, "write idle.png");
    check(write_solid_rgba_png(p_talk, 2, 0, 0, 255) == 0, "write talking.png");

    SylphiraAvatar *h = NULL;

    /* 1. Null & UTF-8 & missing checks */
    check(sylphira_static_open(NULL, &h) == SYLPHIRA_ERR_NULL, "static_open NULL path");
    check(sylphira_static_open(p_static, NULL) == SYLPHIRA_ERR_NULL, "static_open NULL out");
    check(sylphira_static_open(p_missing, &h) == SYLPHIRA_ERR_LOAD && h == NULL, "static_open missing");
    check(strstr(sylphira_last_error(), "nope.png") != NULL, "last_error mentions nope.png");
    check(sylphira_sprite_open(tmpdir, &h) == SYLPHIRA_ERR_LOAD, "sprite_open missing idle.png");
    check(strstr(sylphira_last_error(), "idle.png") != NULL, "last_error mentions idle.png");
    const char bad_utf8[3] = {(char)0xFF, (char)0xFE, 0};
    check(sylphira_static_open(bad_utf8, &h) == SYLPHIRA_ERR_UTF8, "static_open rejects bad UTF-8");
    check(sylphira_set_state(NULL, 0) == SYLPHIRA_ERR_NULL, "set_state NULL");
    check(sylphira_set_lip_sync(NULL, 0.0f, 0.0f) == SYLPHIRA_ERR_NULL, "set_lip_sync NULL");
    check(sylphira_capabilities(NULL) == 0U, "capabilities NULL");
    check(sylphira_frame(NULL, NULL, NULL) == NULL, "frame NULL");
    sylphira_free(NULL);

    /* 2. Static PNG premultiplied BGRA + clamping */
    check(sylphira_static_open(p_static, &h) == SYLPHIRA_OK && h != NULL, "static_open PNG ok");
    check(sylphira_capabilities(h) == 0U, "static caps == 0");
    check(sylphira_set_state(h, 3) == 0, "static set_state no redraw");
    check(sylphira_set_state(h, 12) == SYLPHIRA_ERR_STATE, "set_state 12 rejected");
    check(sylphira_set_state(h, UINT32_MAX) == SYLPHIRA_ERR_STATE, "set_state UINT32_MAX rejected");
    check(sylphira_set_lip_sync(h, (float)NAN, (float)INFINITY) == 0, "lip_sync NaN/Inf safe");
    check(sylphira_set_lip_sync(h, -5.0f, 9.0f) == 0, "lip_sync out-of-range safe");
    uint32_t w = 0, hh = 0;
    const uint8_t *px = sylphira_frame(h, &w, &hh);
    check(px != NULL && w == 2 && hh == 1, "static frame dims 2x1");
    /* Premul of RGBA(200,100,50,128) -> BGRA(25,50,100,128) */
    check(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3] && px[3] == 128, "static premul BGRA invariant");
    check(px[2] == 100 && px[1] == 50 && px[0] == 25, "static premul BGRA exact values");
    sylphira_free(h);
    h = NULL;

    /* 3. GIF89a open & decode */
    check(sylphira_static_open(p_gif, &h) == SYLPHIRA_OK && h != NULL, "static_open GIF ok");
    px = sylphira_frame(h, &w, &hh);
    check(px != NULL && w == 2 && hh == 1, "GIF frame dims 2x1");
    check(px[0] == 0 && px[1] == 0 && px[2] == 255 && px[3] == 255, "GIF px0 red");
    check(px[4] == 255 && px[5] == 0 && px[6] == 0 && px[7] == 255, "GIF px1 blue");
    sylphira_free(h);
    h = NULL;

    /* 4. Lossy WebP VP8 rejected cleanly */
    check(sylphira_static_open(p_lossy, &h) == SYLPHIRA_ERR_LOAD && h == NULL, "lossy WebP rejected");

    /* 5. Sprite directory: lip_sync only first, then states + lip_sync */
    check(sylphira_sprite_open(p_dir, &h) == SYLPHIRA_OK && h != NULL, "sprite_open lip-only ok");
    check(sylphira_capabilities(h) == SYLPHIRA_CAP_LIP_SYNC, "caps == LIP_SYNC");
    check(sylphira_set_lip_sync(h, 1.0f, 0.0f) == 1, "lip_sync open triggers redraw");
    check(sylphira_set_lip_sync(h, 1.0f, 0.0f) == 0, "lip_sync repeat no redraw");
    px = sylphira_frame(h, NULL, NULL);
    check(px != NULL && px[2] == 2, "talking frame red == 2");
    check(sylphira_set_lip_sync(h, 0.05f, 0.0f) == 1, "lip_sync close triggers redraw");
    px = sylphira_frame(h, NULL, NULL);
    check(px != NULL && px[2] == 1, "idle frame red == 1");
    sylphira_free(h);
    h = NULL;

    check(write_solid_rgba_png(p_think, 3, 0, 0, 255) == 0, "write thinking.png");
    check(sylphira_sprite_open(p_dir, &h) == SYLPHIRA_OK && h != NULL, "sprite_open states+lip ok");
    check(sylphira_capabilities(h) == (SYLPHIRA_CAP_STATES | SYLPHIRA_CAP_LIP_SYNC), "caps == STATES|LIP_SYNC");
    check(sylphira_set_state(h, 6) == 1, "set_state thinking redraws");
    px = sylphira_frame(h, NULL, NULL);
    check(px != NULL && px[2] == 3, "thinking frame red == 3");
    sylphira_free(h);

#if !defined(_WIN32)
    unlink(p_static); unlink(p_gif); unlink(p_lossy);
    unlink(p_idle); unlink(p_talk); unlink(p_think);
    rmdir(p_dir); rmdir(tmpdir);
#endif
    if (g_fails != 0) {
        fprintf(stderr, "ffi_smoke: %d failure(s)\n", g_fails);
        return 1;
    }
    printf("PASS: sylphira C ABI smoke test passed (libsylphira.a).\n");
    return 0;
}
