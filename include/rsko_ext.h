/*
 * rsko extension C ABI (version 1)
 *
 * Extensions are dynamic libraries (Rust cdylib or C shared library) loaded
 * in-process by rsko. Export:
 *
 *   const RskoExtensionInfo *rsko_extension_entry(const RskoHostApi *host);
 *
 * The host validates abi_version (RSKO_EXT_ABI_VERSION), copies the hook
 * table and keeps the library loaded until shutdown. All callbacks run on
 * rsko's main thread. Native extensions are trusted: a crash or hang affects
 * rsko itself.
 *
 * For Rust extensions use the `rsko-ext` SDK crate (sdk/rsko-ext), which
 * mirrors this header and provides a safe trait + `export_extension!` macro.
 *
 * SPDX-License-Identifier: MPL-2.0
 */
#ifndef RSKO_EXT_H
#define RSKO_EXT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RSKO_EXT_ABI_VERSION 1u

/* Modifier bit flags for RskoKeyEvent.mods. */
#define RSKO_MOD_SHIFT (1u << 0)
#define RSKO_MOD_CTRL  (1u << 1)
#define RSKO_MOD_ALT   (1u << 2)
#define RSKO_MOD_SUPER (1u << 3)

/* Log levels for RskoHostApi.log. */
#define RSKO_LOG_TRACE 0
#define RSKO_LOG_DEBUG 1
#define RSKO_LOG_INFO  2
#define RSKO_LOG_WARN  3
#define RSKO_LOG_ERROR 4

/* RskoKeyEvent.kind values. */
#define RSKO_KEY_PRESS   0
#define RSKO_KEY_REPEAT  1
#define RSKO_KEY_RELEASE 2

typedef struct RskoHostApi RskoHostApi;              /* host -> extension */
typedef struct RskoExtensionHooks RskoExtensionHooks; /* extension -> host */
typedef struct RskoExtensionInfo RskoExtensionInfo;

typedef struct RskoKeyEvent {
    uint32_t struct_size; /* sizeof(RskoKeyEvent) */
    uint32_t mods;        /* RSKO_MOD_* bit flags */
    int32_t kind;         /* RSKO_KEY_* */
    int32_t keypad;       /* non-zero for numpad keys */
    const char *key;      /* logical key name ("F5", "ArrowLeft") or UTF-8 text */
    const char *text;     /* printable text, or NULL/empty */
} RskoKeyEvent;

typedef struct RskoRenderInfo {
    uint32_t struct_size; /* sizeof(RskoRenderInfo) */
    uint32_t width;       /* window physical width in pixels */
    uint32_t height;      /* window physical height in pixels */
    float cell_width;
    float cell_height;
    float scale_factor;
    int32_t overview_open; /* non-zero while the tab overview is open */
    uint64_t active_tab_id;
} RskoRenderInfo;

/*
 * Host services. All functions returning size_t follow snprintf-style
 * semantics for `out`/`cap`: the return value is the full UTF-8 byte length
 * (excluding NUL); if `out != NULL && cap > 0`, up to cap-1 bytes and a NUL
 * are written. A return value of SIZE_MAX means "not found / failed".
 *
 * `config_get`/`config_set` use dotted keys such as "window.title",
 * "font.size", "colors.background". `config_set` takes a TOML value (or plain
 * text, treated as a string if not valid TOML) and applies the validated
 * config immediately. Setting an unknown key or invalid value returns 0.
 *
 * `tab_info` accepts "title", "cwd", "cols", "rows", "alt", "active",
 * "cursor_row", "cursor_col" and "history".
 *
 * `write_active_input` / `write_tab_input` write raw bytes to the PTY stdin
 * and return the byte count, or SIZE_MAX on failure.
 *
 * `draw_rect` / `draw_text` are only valid inside on_render. Coordinates are
 * physical pixels from the window top-left; color is 0xRRGGBBAA; `radius` is
 * the rounded corner radius in pixels. Multiple calls compose in order.
 */
struct RskoHostApi {
    uint32_t abi_version; /* RSKO_EXT_ABI_VERSION */
    uint32_t struct_size; /* sizeof(RskoHostApi) */
    void *ctx;            /* opaque, pass back to host functions */

    void (*log)(void *ctx, int32_t level, const char *message);

    size_t (*config_get)(void *ctx, const char *key, char *out, size_t cap);
    int32_t (*config_set)(void *ctx, const char *key, const char *toml_value);

    uint32_t (*tab_count)(void *ctx);
    uint64_t (*active_tab_id)(void *ctx);
    uint64_t (*tab_id_at)(void *ctx, uint32_t index); /* 0 if out of range */
    size_t (*tab_info)(void *ctx, uint64_t tab_id, const char *field,
                       char *out, size_t cap);

    uint64_t (*new_tab)(void *ctx); /* creates and activates; 0 on failure */
    int32_t (*close_tab)(void *ctx, uint64_t tab_id);
    int32_t (*activate_tab)(void *ctx, uint64_t tab_id);

    size_t (*write_active_input)(void *ctx, const uint8_t *data, size_t len);
    size_t (*write_tab_input)(void *ctx, uint64_t tab_id,
                              const uint8_t *data, size_t len);

    int32_t (*set_window_title)(void *ctx, const char *title);
    void (*request_redraw)(void *ctx);
    int32_t (*copy_clipboard)(void *ctx, const char *text);

    void (*draw_rect)(void *ctx, float x, float y, float w, float h,
                      float radius, uint32_t rgba);
    void (*draw_text)(void *ctx, float x, float y, const char *text,
                      uint32_t rgba, int32_t bold, int32_t italic);
};

/*
 * Extension callbacks. All callbacks are optional (NULL is skipped).
 * `user_data` is copied from RskoExtensionHooks.user_data.
 *
 * on_key: return non-zero to consume the key and stop rsko from handling it.
 *         Use host->write_active_input() to inject text/macros.
 * on_pty_output: `data` is writable in place (up to `cap` bytes, with `*len`
 *         valid bytes). Return non-zero to keep output (`*len` may be reduced
 *         to drop trailing/replaced bytes) or 0 to drop the entire chunk.
 *         Output cannot be expanded past the current chunk length.
 * on_frame: called on event-loop wakeups; `now_seconds` is monotonic seconds
 *         since rsko started. Call host->request_redraw() for animations.
 * on_render: called once per rendered frame before presentation; draw via
 *         host->draw_rect()/host->draw_text(). UI is composite over the
 *         terminal/cube art and is not blurred by FXAA/TAA.
 */
struct RskoExtensionHooks {
    uint32_t struct_size; /* sizeof(RskoExtensionHooks) */
    void *user_data;

    void (*on_startup)(void *user_data);
    void (*on_shutdown)(void *user_data);
    void (*on_config_loaded)(void *user_data);
    void (*on_frame)(void *user_data, double now_seconds);
    void (*on_render)(void *user_data, const RskoRenderInfo *info);
    int32_t (*on_key)(void *user_data, const RskoKeyEvent *event);
    int32_t (*on_pty_output)(void *user_data, uint64_t tab_id,
                             uint8_t *data, size_t *len, size_t cap);
    void (*on_tab_created)(void *user_data, uint64_t tab_id);
    void (*on_tab_closed)(void *user_data, uint64_t tab_id);
    void (*on_tab_activated)(void *user_data, uint64_t tab_id);
    void (*on_title_changed)(void *user_data, uint64_t tab_id,
                             const char *title);
    void (*on_cwd_changed)(void *user_data, uint64_t tab_id, const char *cwd);
};

struct RskoExtensionInfo {
    uint32_t abi_version; /* must equal RSKO_EXT_ABI_VERSION */
    const char *name;     /* UTF-8 extension name */
    const RskoExtensionHooks *hooks; /* valid for the lifetime of the library */
};

/* Required exported symbol. Returns NULL on failure. */
const RskoExtensionInfo *rsko_extension_entry(const RskoHostApi *host);

#ifdef __cplusplus
}
#endif

#endif /* RSKO_EXT_H */
