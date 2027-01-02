/* The desktop application, for its interfaces: requests and answers are
 * JSON (see `Request` in src/lib.rs); strings are UTF-8. */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct texel_app texel_app;

/* Something happened: {"event": ...}. Called from any thread; the string is
 * gone once it returns. */
typedef void (*texel_event)(void *context, const char *json);

/* The kinds of windows of `texel_show`. */
enum texel_system {
    TEXEL_WAYLAND = 0, /* wl_display *, wl_surface * */
    TEXEL_X11 = 1,     /* xcb_connection_t *, xcb_window_t */
};

/* NULL when it cannot start: `error` is then why (`texel_free` it). */
texel_app *texel_open(texel_event event, void *context, char **error);

/* Stops the game, if any, and everything else. */
void texel_close(texel_app *app);

/* Answers {"ok": ...} or {"error": "why"}; `texel_free` it. From any
 * thread; some requests take a while. */
char *texel_call(texel_app *app, const char *request);
void texel_free(char *string);

/* The window the game is shown in, in pixels. It must stay until
 * `texel_hide` returns. */
void texel_show(texel_app *app, int system, void *display, uintptr_t window, uint32_t width, uint32_t height);
void texel_resize(texel_app *app, uint32_t width, uint32_t height);
void texel_hide(texel_app *app);

/* A key pressed or released, by its place on the keyboard (Linux's evdev
 * codes, the mouse's buttons too): whether the game takes it. */
bool texel_key(texel_app *app, uint32_t code, bool pressed);
/* No key is held any more (the window is no longer the active one). */
void texel_keys_up(texel_app *app);
/* The mouse moved, in pixels, while the game has it: the right stick,
 * or the console's own mouse. */
void texel_mouse(texel_app *app, float dx, float dy);
/* The light gun points there in the window, from its corner (0 to 1), or
 * away from it (negative), its trigger and its second button held or not. */
void texel_aim(texel_app *app, float x, float y, bool trigger, bool second);

#ifdef __cplusplus
}
#endif
