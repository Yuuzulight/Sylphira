#ifndef SYLPHIRA_H
#define SYLPHIRA_H

#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

/**
 * Success. `sylphira_set_*` return 1 instead when the host should redraw.
 */
#define SYLPHIRA_OK 0

/**
 * A required pointer argument was null.
 */
#define SYLPHIRA_ERR_NULL -1

/**
 * A path was not valid UTF-8.
 */
#define SYLPHIRA_ERR_UTF8 -2

/**
 * The avatar could not be loaded.
 */
#define SYLPHIRA_ERR_LOAD -3

/**
 * The state number is not one of the twelve states.
 */
#define SYLPHIRA_ERR_STATE -4

/**
 * A bug in Sylphira panicked; the call did nothing.
 */
#define SYLPHIRA_ERR_PANIC -5

/**
 * Bit in `sylphira_capabilities`: shows something different per state.
 */
#define SYLPHIRA_CAP_STATES 1

/**
 * Bit in `sylphira_capabilities`: moves its mouth from lip-sync input.
 */
#define SYLPHIRA_CAP_LIP_SYNC 2

/**
 * An open avatar. Create with `sylphira_*_open`, release with
 * `sylphira_free`. Not thread-safe: use one handle from one thread at a time.
 */
typedef struct SylphiraAvatar SylphiraAvatar;

/**
 * The message for the last negative code returned on this thread, as UTF-8.
 * Never null. Valid until the next failing call on this thread; copy it
 * right away.
 */
const char *sylphira_last_error(void);

/**
 * Opens one PNG as an avatar. On success writes the handle to `*out`; on
 * failure `*out` is null.
 *
 * # Safety
 * `path` must be null or a NUL-terminated string; `out` null or writable.
 */
int32_t sylphira_static_open(const char *path, struct SylphiraAvatar **out);

/**
 * Opens a folder of PNGs (`idle.png`, `talking.png`, ...) as an avatar. On
 * success writes the handle to `*out`; on failure `*out` is null.
 *
 * # Safety
 * `dir` must be null or a NUL-terminated string; `out` null or writable.
 */
int32_t sylphira_sprite_open(const char *dir, struct SylphiraAvatar **out);

/**
 * Releases an avatar. Null is allowed and does nothing. Any frame pointer
 * from this avatar is invalid afterwards.
 *
 * # Safety
 * `avatar` must be null or a handle from `sylphira_*_open`, freed once.
 */
void sylphira_free(struct SylphiraAvatar *avatar);

/**
 * What the avatar reacts to, as `SYLPHIRA_CAP_*` bits. 0 for a null handle.
 *
 * # Safety
 * `avatar` must be null or a live handle.
 */
uint32_t sylphira_capabilities(const struct SylphiraAvatar *avatar);

/**
 * Sets the state by its number: 0 idle, 1 talking, 2 excited, 3 sad, 4 angry,
 * 5 disgusted, 6 thinking, 7 working, 8 waiting, 9 done, 10 dreaming,
 * 11 listening. Returns 1 if the host should redraw, 0 if not, or a negative
 * error code.
 *
 * # Safety
 * `avatar` must be null or a live handle.
 */
int32_t sylphira_set_state(struct SylphiraAvatar *avatar, uint32_t state);

/**
 * Sets the mouth: `open` 0..1, `form` -1..1 (out-of-range and NaN are
 * clamped). Returns 1 if the host should redraw, 0 if not, or a negative
 * error code.
 *
 * # Safety
 * `avatar` must be null or a live handle.
 */
int32_t sylphira_set_lip_sync(struct SylphiraAvatar *avatar, float open, float form);

/**
 * The current picture: premultiplied BGRA, `stride = width * 4`, rows top to
 * bottom. Writes the size to `*width` and `*height` (either may be null) and
 * returns the pixels, or null if `avatar` is null. The pointer is owned by
 * the avatar and stays valid only until the next `sylphira_set_*` or
 * `sylphira_free` call on it; don't write through it.
 *
 * # Safety
 * `avatar` must be null or a live handle; `width` and `height` null or writable.
 */
const uint8_t *sylphira_frame(const struct SylphiraAvatar *avatar,
                              uint32_t *width,
                              uint32_t *height);

#endif  /* SYLPHIRA_H */
