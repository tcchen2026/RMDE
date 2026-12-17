// SPDX-License-Identifier: Apache-2.0
#define _GNU_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client.h"
#include "test_accounts.h"
#include "pointer-constraints-client.h"
#include "relative-pointer-client.h"
#include "xdg-output-client.h"
#include "cursor-shape-client.h"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_subcompositor *subcompositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct wl_seat *seat;
static struct wl_data_device_manager *ddm;
static struct wl_data_device *device;
static struct wl_data_source *source;
static struct wl_data_offer *selection;
static struct zwp_pointer_constraints_v1 *constraints;
static struct zwp_relative_pointer_manager_v1 *relative_manager;
static struct wl_output *output;
static struct zxdg_output_manager_v1 *output_manager;
static struct wl_surface *pointer_surface;
static struct wp_cursor_shape_manager_v1 *cursor_manager;
static struct wp_cursor_shape_device_v1 *cursor_device;
static struct wl_pointer *test_pointer;
static struct wl_surface *test_cursor;
static uint32_t pointer_serial;
static uint32_t *cursor_pixels;
static const char *mode;
static int configured, released, frame, mapped, owned, stopped;
static uint32_t serial;
static struct wl_surface *root;
static struct xdg_surface *xdg;
static struct xdg_popup *test_menu;
static struct wl_buffer *buffer;
static uint32_t *pixels;
static int motion_count;
static int delayed_fds[8], delayed_count;

static void announce(const char *s) { puts(s); fflush(stdout); }
static void cursor_released(void *d, struct wl_buffer *b) {
    (void)d; (void)b;
    for (int i=0; i<32*16; i++) cursor_pixels[i]=0xdeadbeef;
    announce("cursor-buffer-released");
}
static const struct wl_buffer_listener cursor_release = {cursor_released};
static void make_test_cursor(void) {
    int fd=memfd_create("shell-cursor",MFD_CLOEXEC);
    assert(fd>=0 && !ftruncate(fd,32*16*4));
    cursor_pixels=mmap(NULL,32*16*4,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    assert(cursor_pixels!=MAP_FAILED);
    for (int i=0; i<32*16; i++) cursor_pixels[i]=0x8014283c;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,32*16*4);
    struct wl_buffer *image=wl_shm_pool_create_buffer(pool,0,32,16,32*4,WL_SHM_FORMAT_ARGB8888);
    wl_buffer_add_listener(image,&cursor_release,NULL);
    test_cursor=wl_compositor_create_surface(compositor);
    wl_pointer_set_cursor(test_pointer,pointer_serial,test_cursor,2,3);
    wl_surface_attach(test_cursor,image,0,0);
    wl_surface_damage_buffer(test_cursor,0,0,32,16);
    wl_surface_commit(test_cursor);
    wl_shm_pool_destroy(pool); close(fd);
}
static void pong_done(void *d, struct wl_callback *callback, uint32_t n) {
    (void)d; (void)n; wl_callback_destroy(callback); announce("pong");
}
static const struct wl_callback_listener pong_sync = {pong_done};
static void ping(void *d, struct xdg_wm_base *base, uint32_t n) {
    (void)d;
    if (!strcmp(mode, "nopong")) { announce("ping"); return; }
    xdg_wm_base_pong(base, n);
    if (!strcmp(mode, "pong"))
        wl_callback_add_listener(wl_display_sync(display), &pong_sync, NULL);
}
static const struct xdg_wm_base_listener pings = {ping};
static void global(void *d, struct wl_registry *r, uint32_t n, const char *name, uint32_t v) {
    (void)d; (void)v;
    if (!strcmp(name, "wl_compositor")) compositor = wl_registry_bind(r, n, &wl_compositor_interface, 4);
    if (!strcmp(name, "wl_subcompositor")) subcompositor = wl_registry_bind(r, n, &wl_subcompositor_interface, 1);
    if (!strcmp(name, "wl_shm")) shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
    if (!strcmp(mode, "shell-cursor") && !strcmp(name, "wp_cursor_shape_manager_v1")) cursor_manager = wl_registry_bind(r, n, &wp_cursor_shape_manager_v1_interface, 1);
    if (!strcmp(name, "xdg_wm_base")) wm = wl_registry_bind(r, n, &xdg_wm_base_interface, 1);
    if (!strcmp(name, "wl_seat")) seat = wl_registry_bind(r, n, &wl_seat_interface, 5);
    if (!strcmp(name, "wl_data_device_manager")) ddm = wl_registry_bind(r, n, &wl_data_device_manager_interface, 3);
    if (!strcmp(name, "zwp_pointer_constraints_v1")) constraints = wl_registry_bind(r, n, &zwp_pointer_constraints_v1_interface, 1);
    if (!strcmp(name, "zwp_relative_pointer_manager_v1")) relative_manager = wl_registry_bind(r, n, &zwp_relative_pointer_manager_v1_interface, 1);
    if ((!strcmp(mode, "resize") || !strcmp(mode, "fullscreen")) && !strcmp(name, "wl_output")) output = wl_registry_bind(r, n, &wl_output_interface, 2);
    if ((!strcmp(mode, "resize") || !strcmp(mode, "fullscreen")) && !strcmp(name, "zxdg_output_manager_v1")) output_manager = wl_registry_bind(r, n, &zxdg_output_manager_v1_interface, 3);
}
static void global_remove(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener globals = {global, global_remove};
static void configure(void *d, struct xdg_surface *s, uint32_t n) {
    (void)d; xdg_surface_ack_configure(s, n); configured = 1;
    if (d && test_menu) {
        wl_surface_attach(d, buffer, 0, 0);
        wl_surface_damage_buffer(d, 0, 0, 128, 96);
        wl_surface_commit(d);
    }
}
static const struct xdg_surface_listener configures = {configure};
static void top_configure(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *s) {
    (void)d; (void)t; (void)w; (void)h; (void)s;
}
static void top_close(void *d, struct xdg_toplevel *t) {
    (void)d; (void)t;
    if (!strcmp(mode, "cancel")) exit(1);
    if (!strcmp(mode, "ungrabbed") || !strcmp(mode, "alt-menu")) announce("top_close");
}
static const struct xdg_toplevel_listener tops = {.configure = top_configure, .close = top_close};
static void release(void *d, struct wl_buffer *b) { (void)d; (void)b; released++; }
static const struct wl_buffer_listener releases = {release};
static void done(void *d, struct wl_callback *cb, uint32_t t) {
    (void)d; (void)t; wl_callback_destroy(cb); frame = 1;
    if (!strcmp(mode, "storm")) announce("frame");
}
static const struct wl_callback_listener frames = {done};
static void cursor_done(void *d, struct wl_callback *cb, uint32_t t);
static const struct wl_callback_listener cursor_frames = {cursor_done};
static void cursor_done(void *d, struct wl_callback *cb, uint32_t t) {
    static int count;
    wl_callback_destroy(cb);
    printf("cursor-frame %u\n", t); fflush(stdout);
    if (++count < 4) {
        wl_callback_add_listener(wl_surface_frame(d), &cursor_frames, d);
        wl_surface_commit(d);
    } else announce("cursor-finished");
}
static void source_target(void *d, struct wl_data_source *s, const char *mime) { (void)d; (void)s; (void)mime; }
static void source_send(void *d, struct wl_data_source *s, const char *mime, int fd) {
    (void)d; (void)mime;
    if (!strcmp(mode, "delayedsource")) {
        assert(delayed_count < 8);
        delayed_fds[delayed_count++] = fd;
        announce("selection-held");
        return;
    }
    if (!strcmp(mode, "terminated")) {
        assert(write(fd, "retained clipboard", 19) == 19);
    } else if (!strcmp(mode, "embedded-null")) {
        assert(write(fd, "a\0b", 3) == 3);
    } else {
        assert(write(fd, "retained clipboard", 18) == 18);
    }
    close(fd);
    announce("copied");
    if (!strcmp(mode, "deadsource")) { wl_data_source_destroy(s); source = NULL; }
}
static void source_cancel(void *d, struct wl_data_source *s) { (void)d; (void)s; }
static const struct wl_data_source_listener sources = {
    .target = source_target, .send = source_send, .cancelled = source_cancel,
};
static void offer_mime(void *d, struct wl_data_offer *o, const char *mime) { (void)d; (void)o; (void)mime; }
static void offer_actions(void *d, struct wl_data_offer *o, uint32_t n) { (void)d; (void)o; (void)n; }
static const struct wl_data_offer_listener offers = {offer_mime, offer_actions, offer_actions};
static void device_offer(void *d, struct wl_data_device *dev, struct wl_data_offer *o) {
    (void)d; (void)dev; wl_data_offer_add_listener(o, &offers, NULL);
}
static void device_selection(void *d, struct wl_data_device *dev, struct wl_data_offer *o) {
    (void)d; (void)dev;
    if (selection && selection != o) wl_data_offer_destroy(selection);
    selection = o;
    if (o) announce("selection");
}
static const struct wl_data_device_listener devices = {.data_offer = device_offer, .selection = device_selection};
static void keymap(void *d, struct wl_keyboard *k, uint32_t format, int fd, uint32_t size) {
    (void)d; (void)k; (void)format; (void)size; close(fd);
}
static void enter(void *d, struct wl_keyboard *k, uint32_t n, struct wl_surface *s, struct wl_array *keys) {
    (void)d; (void)k; (void)s; (void)keys; serial = n;
    if ((!strcmp(mode, "owner") || !strcmp(mode, "deadsource") || !strcmp(mode, "delayedsource") ||
         !strcmp(mode, "terminated") || !strcmp(mode, "embedded-null")) && !owned) {
        owned = 1;
        source = wl_data_device_manager_create_data_source(ddm);
        wl_data_source_add_listener(source, &sources, NULL);
        wl_data_source_offer(source, "text/plain;charset=utf-8");
        wl_data_device_set_selection(device, source, serial);
    }
}
static void leave(void *d, struct wl_keyboard *k, uint32_t n, struct wl_surface *s) { (void)d; (void)k; (void)n; (void)s; }
static void key(void *d, struct wl_keyboard *k, uint32_t n, uint32_t t, uint32_t code, uint32_t state) {
    (void)d; (void)k; (void)t; (void)code; serial = n;
    if (state) announce("key");
    if (!strcmp(mode, "alt-menu") && code == 56) {
        if (state && test_menu) {
            xdg_popup_destroy(test_menu);
            test_menu = NULL;
            announce("menu_closed_by_alt");
        }
        if (!state) announce("alt_released");
    }
    if (!strcmp(mode, "keyboard")) { printf("key-state %u %u\n", code, state); fflush(stdout); }
    if (!strcmp(mode,"shell-cursor") && state) {
        if (code==35) wl_pointer_set_cursor(test_pointer,pointer_serial,NULL,0,0);
        if (code==23) wp_cursor_shape_device_v1_set_shape(cursor_device,pointer_serial,WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER);
        if (code==46) make_test_cursor();
        if (code==32) wp_cursor_shape_device_v1_set_shape(cursor_device,pointer_serial,WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT);
        if (code==47) wl_pointer_set_cursor(test_pointer,pointer_serial,test_cursor,2,3);
    }
}
static void modifiers(void *d, struct wl_keyboard *k, uint32_t n, uint32_t a, uint32_t b, uint32_t c, uint32_t group) {
    (void)d; (void)k; (void)n; (void)a; (void)b; (void)c; (void)group;
}
static void repeat(void *d, struct wl_keyboard *k, int32_t rate, int32_t delay) {
    (void)d; (void)k;
    if (!strcmp(mode, "keyboard")) { printf("repeat %d %d\n", rate, delay); fflush(stdout); }
}
static const struct wl_keyboard_listener keyboards = {keymap, enter, leave, key, modifiers, repeat};
static void popup_configure(void *d, struct xdg_popup *p, int32_t x, int32_t y, int32_t w, int32_t h) {
    (void)d; (void)p; (void)x; (void)y; (void)w; (void)h;
}
static void popup_done(void *d, struct xdg_popup *p) { (void)d; (void)p; announce("popup_done"); }
static const struct xdg_popup_listener popups = {.configure = popup_configure, .popup_done = popup_done};
static void pointer_enter(void *d, struct wl_pointer *p, uint32_t n, struct wl_surface *s, wl_fixed_t x, wl_fixed_t y) {
    (void)d; (void)p; (void)n; (void)x; (void)y;
    pointer_surface = s;
    if (!strcmp(mode,"shell-cursor")) {
        pointer_serial=n;
        wp_cursor_shape_device_v1_set_shape(cursor_device,n,WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT);
    }
    if (!strcmp(mode, "cursor")) {
        struct wl_surface *cursor = wl_compositor_create_surface(compositor);
        wl_pointer_set_cursor(p, n, cursor, 0, 0);
        wl_callback_add_listener(wl_surface_frame(cursor), &cursor_frames, cursor);
        wl_surface_attach(cursor, buffer, 0, 0);
        wl_surface_damage_buffer(cursor, 0, 0, 128, 96);
        wl_surface_commit(cursor);
    }
}
static void pointer_leave(void *d, struct wl_pointer *p, uint32_t n, struct wl_surface *s) { (void)d; (void)p; (void)n; (void)s; }
static void motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t x, wl_fixed_t y) {
    (void)d; (void)p; (void)t; motion_count++;
    if (!strcmp(mode, "lock") || !strcmp(mode, "confine")) {
        printf("motion %d %d\n", wl_fixed_to_int(x), wl_fixed_to_int(y)); fflush(stdout);
    }
}
static void locked(void *d, struct zwp_locked_pointer_v1 *p) { (void)d; (void)p; announce("locked"); }
static void unlocked(void *d, struct zwp_locked_pointer_v1 *p) { (void)d; (void)p; announce("unlocked"); }
static const struct zwp_locked_pointer_v1_listener locks = {locked, unlocked};
static void confined(void *d, struct zwp_confined_pointer_v1 *p) { (void)d; (void)p; announce("confined"); }
static void unconfined(void *d, struct zwp_confined_pointer_v1 *p) { (void)d; (void)p; announce("unconfined"); }
static const struct zwp_confined_pointer_v1_listener confines = {confined, unconfined};
static void relative(void *d, struct zwp_relative_pointer_v1 *p, uint32_t hi, uint32_t lo,
                     wl_fixed_t dx, wl_fixed_t dy, wl_fixed_t ux, wl_fixed_t uy) {
    (void)d; (void)p; (void)hi; (void)lo; (void)ux; (void)uy;
    printf("relative %d %d\n", wl_fixed_to_int(dx), wl_fixed_to_int(dy)); fflush(stdout);
}
static const struct zwp_relative_pointer_v1_listener relatives = {relative};
/* resize: one maximized window that repaints at each configured size, and
 * one fixed 128x96 window that a button press starts to move. */
struct sized_window {
    const char *name;
    int maximized, width, height, pending_w, pending_h;
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *top;
    struct wl_buffer *buffer;
};
static struct sized_window sized[2] = {{.name = "maximized", .maximized = 1}, {.name = "normal"}};
static void button(void *d, struct wl_pointer *p, uint32_t n, uint32_t t, uint32_t b, uint32_t state) {
    (void)d; (void)p; (void)t; (void)b;
    if (!strcmp(mode, "drag")) {
        printf("button %u %u\n", b, state);
        fflush(stdout);
    }
    if (!strcmp(mode, "resize") && state && pointer_surface == sized[1].surface) {
        xdg_toplevel_move(sized[1].top, seat, n);
        announce("moving");
    }
    if ((!strcmp(mode, "lock") || !strcmp(mode, "confine")) && state && !owned) {
        owned = 1;
        struct wl_region *r = wl_compositor_create_region(compositor);
        wl_region_add(r, 0, 0, 40, 40);
        if (!strcmp(mode, "lock")) {
            struct zwp_locked_pointer_v1 *l = zwp_pointer_constraints_v1_lock_pointer(constraints, root, p, r, ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_ONESHOT);
            zwp_locked_pointer_v1_add_listener(l, &locks, NULL);
        } else {
            struct zwp_confined_pointer_v1 *c = zwp_pointer_constraints_v1_confine_pointer(constraints, root, p, r, ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_ONESHOT);
            zwp_confined_pointer_v1_add_listener(c, &confines, NULL);
        }
        wl_region_destroy(r);
    }
    int menu = !strcmp(mode, "ungrabbed") || !strcmp(mode, "alt-menu");
    if ((!strcmp(mode, "nopong") || menu) && state && !owned) {
        owned = 1;
        struct wl_surface *s = wl_compositor_create_surface(compositor);
        struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(wm, s);
        xdg_surface_add_listener(xs, &configures, s);
        struct xdg_positioner *pos = xdg_wm_base_create_positioner(wm);
        xdg_positioner_set_size(pos, menu ? 128 : 20, menu ? 96 : 20);
        if (menu) xdg_positioner_set_offset(pos, 100, 1050);
        xdg_positioner_set_anchor_rect(pos, 0, 0, 1, 1);
        struct xdg_popup *pop = xdg_surface_get_popup(xs, xdg, pos);
        xdg_popup_add_listener(pop, &popups, NULL);
        if (menu) test_menu = pop;
        else xdg_popup_grab(pop, seat, n);
        wl_surface_commit(s);
        announce(menu ? "popup" : "grab");
    }
}
static void axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a, wl_fixed_t v) { (void)d; (void)p; (void)t; (void)a; (void)v; }
static void pointer_frame(void *d, struct wl_pointer *p) { (void)d; (void)p; }
static const struct wl_pointer_listener pointers = {
    .enter = pointer_enter, .leave = pointer_leave, .motion = motion, .button = button,
    .axis = axis, .frame = pointer_frame,
};
static void output_geometry(void *d, struct wl_output *o, int32_t x, int32_t y, int32_t pw, int32_t ph,
                            int32_t sub, const char *make, const char *model, int32_t transform) {
    (void)d; (void)o; (void)x; (void)y; (void)pw; (void)ph; (void)sub; (void)make; (void)model; (void)transform;
}
static void output_mode(void *d, struct wl_output *o, uint32_t flags, int32_t w, int32_t h, int32_t refresh) {
    (void)d; (void)o; (void)refresh;
    if (flags & WL_OUTPUT_MODE_CURRENT) { printf("mode %d %d\n", w, h); fflush(stdout); }
}
static void output_done(void *d, struct wl_output *o) { (void)d; (void)o; }
static void output_scale(void *d, struct wl_output *o, int32_t f) { (void)d; (void)o; (void)f; }
static const struct wl_output_listener outputs = {
    .geometry = output_geometry, .mode = output_mode, .done = output_done, .scale = output_scale,
};
static void logical_position(void *d, struct zxdg_output_v1 *o, int32_t x, int32_t y) { (void)d; (void)o; (void)x; (void)y; }
static void logical_size(void *d, struct zxdg_output_v1 *o, int32_t w, int32_t h) {
    (void)d; (void)o; printf("logical %d %d\n", w, h); fflush(stdout);
}
static void xdg_output_done(void *d, struct zxdg_output_v1 *o) { (void)d; (void)o; }
static void xdg_output_text(void *d, struct zxdg_output_v1 *o, const char *s) { (void)d; (void)o; (void)s; }
static const struct zxdg_output_v1_listener xdg_outputs = {
    logical_position, logical_size, xdg_output_done, xdg_output_text, xdg_output_text,
};
static void sized_top_configure(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *s) {
    struct sized_window *win = d; (void)t; (void)s;
    win->pending_w = w; win->pending_h = h;
}
static const struct xdg_toplevel_listener sized_tops = {.configure = sized_top_configure, .close = top_close};
static void sized_configure(void *d, struct xdg_surface *s, uint32_t n) {
    struct sized_window *win = d;
    xdg_surface_ack_configure(s, n);
    configured = 1;
    int w = win->maximized && win->pending_w > 0 ? win->pending_w : win->width;
    int h = win->maximized && win->pending_h > 0 ? win->pending_h : win->height;
    printf("configure %s %d %d\n", win->name, w, h); fflush(stdout);
    if (win->buffer && w == win->width && h == win->height) { wl_surface_commit(win->surface); return; }
    // The host copies on commit and releases at once, so the old buffer is free.
    if (win->buffer) wl_buffer_destroy(win->buffer);
    int fd = memfd_create("sized-window", MFD_CLOEXEC);
    assert(fd >= 0 && !ftruncate(fd, (off_t)w * h * 4));
    uint32_t *p = mmap(NULL, (size_t)w * h * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    assert(p != MAP_FAILED);
    for (int i = 0; i < w * h; i++) p[i] = 0xff000000u | (uint32_t)(i * 2654435761u >> 8);
    munmap(p, (size_t)w * h * 4);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, w * h * 4); close(fd);
    win->buffer = wl_shm_pool_create_buffer(pool, 0, w, h, w * 4, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    win->width = w; win->height = h;
    wl_surface_attach(win->surface, win->buffer, 0, 0);
    wl_surface_damage_buffer(win->surface, 0, 0, w, h);
    wl_surface_commit(win->surface);
}
static const struct xdg_surface_listener sized_configures = {sized_configure};
static void resize_windows(int fullscreen) {
    assert(output && output_manager);
    wl_output_add_listener(output, &outputs, NULL);
    zxdg_output_v1_add_listener(zxdg_output_manager_v1_get_xdg_output(output_manager, output), &xdg_outputs, NULL);
    for (int i = 0; i < (fullscreen ? 1 : 2); i++) {
        struct sized_window *win = &sized[i];
        if (fullscreen) { win->name = "fullscreen"; win->maximized = 1; }
        win->width = 128; win->height = 96;
        configured = 0;
        win->surface = wl_compositor_create_surface(compositor);
        win->xdg = xdg_wm_base_get_xdg_surface(wm, win->surface);
        xdg_surface_add_listener(win->xdg, &sized_configures, win);
        win->top = xdg_surface_get_toplevel(win->xdg);
        xdg_toplevel_add_listener(win->top, &sized_tops, win);
        xdg_toplevel_set_title(win->top, win->name);
        if (fullscreen) xdg_toplevel_set_fullscreen(win->top, NULL);
        else if (win->maximized) xdg_toplevel_set_maximized(win->top);
        wl_surface_commit(win->surface);
        while (!configured) assert(wl_display_dispatch(display) >= 0);
        assert(wl_display_roundtrip(display) >= 0);
    }
    announce("ready");
    for (;;) {
        wl_display_dispatch_pending(display); wl_display_flush(display);
        struct pollfd fds[2] = {{wl_display_get_fd(display), POLLIN, 0}, {STDIN_FILENO, POLLIN, 0}};
        assert(poll(fds, 2, 30000) >= 0);
        if (fds[0].revents) assert(wl_display_dispatch(display) >= 0);
        char c;
        if (fds[1].revents && (read(STDIN_FILENO, &c, 1) != 1 || c == 'q')) break;
    }
    wl_display_disconnect(display);
}
static void connect_display(void) {
    display = wl_display_connect(NULL); assert(display);
    struct wl_registry *r = wl_display_get_registry(display);
    wl_registry_add_listener(r, &globals, NULL);
    assert(wl_display_roundtrip(display) >= 0);
    xdg_wm_base_add_listener(wm, &pings, NULL);
    struct wl_keyboard *k = wl_seat_get_keyboard(seat);
    wl_keyboard_add_listener(k, &keyboards, NULL);
    struct wl_pointer *p = wl_seat_get_pointer(seat);
    wl_pointer_add_listener(p, &pointers, NULL);
    if (!strcmp(mode,"shell-cursor")) {
        assert(cursor_manager);
        test_pointer=p;
        cursor_device=wp_cursor_shape_manager_v1_get_pointer(cursor_manager,p);
    }
    if (!strcmp(mode, "lock") || !strcmp(mode, "confine")) {
        assert(constraints && relative_manager);
        struct zwp_relative_pointer_v1 *r = zwp_relative_pointer_manager_v1_get_relative_pointer(relative_manager, p);
        zwp_relative_pointer_v1_add_listener(r, &relatives, NULL);
    }
    device = wl_data_device_manager_get_data_device(ddm, seat);
    wl_data_device_add_listener(device, &devices, NULL);
}
static void paint(int n) {
    uint32_t value = (uint32_t)n + 1;
    for (int i = 0; i < 128 * 96; i++) {
        value = value * 1664525 + 1013904223;
        pixels[i] = 0xff000000u | (value & 0xffffff);
    }
    frame = 0;
    wl_callback_add_listener(wl_surface_frame(root), &frames, NULL);
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, 128, 96);
    wl_surface_commit(root);
}
static void mapped_window(int cycle, int truncate_pool) {
    configured = 0;
    root = wl_compositor_create_surface(compositor);
    xdg = xdg_wm_base_get_xdg_surface(wm, root);
    xdg_surface_add_listener(xdg, &configures, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top, &tops, NULL);
    if (!strcmp(mode, "titles") || !strcmp(mode, "metadata")) {
        char title[4000];
        for (int i = 0; i < 3999; i += 3) memcpy(title + i, "\xe2\x82\xac", 3);
        if (!strcmp(mode, "metadata")) memset(title, 1, 3999);
        title[3999] = 0;
        xdg_toplevel_set_title(top, title);
        xdg_toplevel_set_app_id(top, title);
    } else xdg_toplevel_set_title(top, mode);
    wl_surface_commit(root);
    while (!configured) assert(wl_display_dispatch(display) >= 0);
    int fd = memfd_create("failure-test", MFD_CLOEXEC);
    assert(fd >= 0 && !ftruncate(fd, 128 * 96 * 4));
    pixels = mmap(NULL, 128 * 96 * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    assert(pixels != MAP_FAILED);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, 128 * 96 * 4);
    buffer = wl_shm_pool_create_buffer(pool, 0, 128, 96, 128 * 4, WL_SHM_FORMAT_XRGB8888);
    wl_buffer_add_listener(buffer, &releases, NULL);
    paint(cycle);
    if (truncate_pool) assert(!ftruncate(fd, 0));
    wl_display_flush(display);
    close(fd);
    if (truncate_pool) {
        while (wl_display_dispatch(display) >= 0) {}
        announce("disconnected"); return;
    }
    if (!strcmp(mode, "crash")) {
        announce("ready");
        for (int n = 0;; n++) { paint(n); if (wl_display_flush(display) < 0) usleep(1000); }
    }
    int before = released;
    while (released == before) {
        if (wl_display_dispatch(display) < 0) {
            assert(!strcmp(mode, "budget"));
            announce("disconnected"); stopped = 1; return;
        }
    }
    mapped = 1;
    if (!strcmp(mode, "pools") || !strcmp(mode, "connect")) {
        wl_buffer_destroy(buffer); wl_shm_pool_destroy(pool);
        xdg_toplevel_destroy(top); xdg_surface_destroy(xdg); wl_surface_destroy(root);
        munmap(pixels, 128 * 96 * 4);
        assert(wl_display_roundtrip(display) >= 0);
    }
}
static void paste(void) {
    assert(selection);
    int fds[2]; assert(!pipe(fds));
    wl_data_offer_receive(selection, "text/plain;charset=utf-8", fds[1]); close(fds[1]);
    wl_display_flush(display);
    char text[80] = {0};
    struct pollfd fd = {fds[0], POLLIN, 0}; assert(poll(&fd, 1, 3000) > 0);
    assert(read(fds[0], text, sizeof(text) - 1) == 18); close(fds[0]);
    assert(!strcmp(text, "retained clipboard")); announce("pasted");
}
struct stack_window { struct wl_surface *surface; struct wl_buffer *buffer; int repaint, index; };
static void stack_configure(void *d, struct xdg_surface *s, uint32_t n) {
    struct stack_window *w = d;
    configure(NULL, s, n);
    if (w->repaint) {
        wl_surface_attach(w->surface, w->buffer, 0, 0);
        wl_surface_damage_buffer(w->surface, 0, 0, 1, 1);
        wl_surface_commit(w->surface);
        printf("repaint %d\n", w->index); fflush(stdout);
    }
}
static const struct xdg_surface_listener stack_configures = {stack_configure};
static void window_stack(int count, int memory) {
    assert(count > 0 && count <= 130);
    int dialogs = !strcmp(mode, "dialogs");
    if (dialogs) assert(count == 3);
    int w = memory ? 640 : 128, h = memory ? 480 : 96;
    int fd = memfd_create("window-stack", MFD_CLOEXEC);
    assert(fd >= 0 && !ftruncate(fd, w * h * 4));
    uint32_t *p = mmap(NULL, w * h * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    assert(p != MAP_FAILED);
    for (int i = 0; i < w * h; i++) p[i] = 0x80402010;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, w * h * 4); close(fd);
    struct wl_buffer *b = wl_shm_pool_create_buffer(pool, 0, w, h, w * 4,
        memory ? WL_SHM_FORMAT_ARGB8888 : WL_SHM_FORMAT_XRGB8888);
    struct wl_surface *surfaces[130];
    struct xdg_surface *xdgs[130];
    struct xdg_toplevel *tops_list[130];
    struct stack_window windows[130] = {{0}};
    for (int i = 0; i < count; i++) {
        configured = 0;
        surfaces[i] = wl_compositor_create_surface(compositor);
        xdgs[i] = xdg_wm_base_get_xdg_surface(wm, surfaces[i]);
        windows[i] = (struct stack_window){surfaces[i], b, 0, i};
        xdg_surface_add_listener(xdgs[i], &stack_configures, &windows[i]);
        tops_list[i] = xdg_surface_get_toplevel(xdgs[i]);
        xdg_toplevel_add_listener(tops_list[i], &tops, NULL);
        char title[32]; snprintf(title, sizeof(title), "window-%03d", i);
        xdg_toplevel_set_title(tops_list[i], title);
        if (dialogs && i) xdg_toplevel_set_parent(tops_list[i], tops_list[i - 1]);
        if (memory) xdg_toplevel_set_maximized(tops_list[i]);
        wl_surface_commit(surfaces[i]);
        while (!configured) assert(wl_display_dispatch(display) >= 0);
        wl_surface_attach(surfaces[i], b, 0, 0);
        wl_surface_damage_buffer(surfaces[i], 0, 0, w, h);
        wl_surface_commit(surfaces[i]);
        assert(wl_display_roundtrip(display) >= 0);
    }
    for (int i = 0; i < count; i++) windows[i].repaint = memory == 2;
    announce("ready");
    int closed = 0;
    for (;;) {
        wl_display_dispatch_pending(display); wl_display_flush(display);
        struct pollfd fds[2] = {{wl_display_get_fd(display), POLLIN, 0}, {STDIN_FILENO, POLLIN, 0}};
        assert(poll(fds, 2, 30000) >= 0);
        if (fds[0].revents) assert(wl_display_dispatch(display) >= 0);
        if (!fds[1].revents) continue;
        char cmd;
        if (read(STDIN_FILENO, &cmd, 1) != 1 || cmd == 'q') break;
        if (dialogs && cmd == 'm') {
            xdg_toplevel_set_minimized(tops_list[2]);
        } else if (dialogs && cmd == 'd') {
            // A client may keep the wl_surface after the role has gone.
            xdg_toplevel_destroy(tops_list[2]);
        } else if (dialogs && cmd == 'u') {
            // Unmap the middle dialog, then commit the leaf again.
            wl_surface_attach(surfaces[1], NULL, 0, 0);
            wl_surface_commit(surfaces[1]);
            wl_surface_attach(surfaces[2], b, 0, 0);
            wl_surface_damage_buffer(surfaces[2], 0, 0, 1, 1);
            wl_surface_commit(surfaces[2]);
        } else if (cmd == 'c') {
            int i = (memory || dialogs) ? closed : count - 1 - closed;
            assert(closed++ < count);
            xdg_toplevel_destroy(tops_list[i]); xdg_surface_destroy(xdgs[i]);
            wl_surface_destroy(surfaces[i]); surfaces[i] = NULL;
        } else if (cmd == 'r') {
            for (int i = 0; i < count; i++) if (surfaces[i]) {
                wl_surface_attach(surfaces[i], b, 0, 0);
                // Recovery must copy even if the app damages only a small region.
                wl_surface_damage_buffer(surfaces[i], 0, 0, 1, 1);
                wl_surface_commit(surfaces[i]);
            }
        }
        assert(wl_display_roundtrip(display) >= 0);
        if (cmd == '\n') announce("updated");
    }
    munmap(p, w * h * 4);
    wl_display_disconnect(display);
}
static void buffer_limit(void) {
    int fd = memfd_create("buffer-limit", MFD_CLOEXEC);
    assert(fd >= 0 && !ftruncate(fd, 4096));
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, 4096); close(fd);
    struct wl_buffer *buffers[4097];
    for (int i = 0; i < 4096; i++) {
        buffers[i] = wl_shm_pool_create_buffer(pool, 0, 1, 1, 4, WL_SHM_FORMAT_XRGB8888);
        if (i % 128 == 127) assert(wl_display_roundtrip(display) >= 0);
    }
    announce("held");
    assert(getchar() == 'd');
    wl_buffer_destroy(buffers[0]);
    assert(wl_display_roundtrip(display) >= 0);
    buffers[0] = wl_shm_pool_create_buffer(pool, 0, 1, 1, 4, WL_SHM_FORMAT_XRGB8888);
    assert(wl_display_roundtrip(display) >= 0);
    announce("reused");
    assert(getchar() == 'a');
    buffers[4096] = wl_shm_pool_create_buffer(pool, 0, 1, 1, 4, WL_SHM_FORMAT_XRGB8888);
    assert(wl_display_roundtrip(display) < 0);
    announce("disconnected");
    wl_display_disconnect(display);
}
static void pool_limit(int count, int retained) {
    struct wl_shm_pool *pools[257] = {0};
    struct wl_buffer *buffers[257][2] = {{0}};
    struct wl_surface *surfaces[257] = {0};
    struct wl_subsurface *subs[257] = {0};
    struct wl_surface *parent = retained == 2 ? wl_compositor_create_surface(compositor) : NULL;
    assert(count <= 257);
    int made = 0;
    for (;;) {
        while (made < count) {
            int fd = memfd_create("limited-pool", MFD_CLOEXEC);
            assert(fd >= 0 && !ftruncate(fd, 4096));
            pools[made] = wl_shm_create_pool(shm, fd, 4096); close(fd);
            if (wl_display_roundtrip(display) < 0) { announce("disconnected"); return; }
            if (retained) {
                for (int j = 0; j < 2; j++) buffers[made][j] = wl_shm_pool_create_buffer(pools[made], 0, 1, 1, 4, WL_SHM_FORMAT_XRGB8888);
                wl_shm_pool_destroy(pools[made]); pools[made] = NULL;
                if (retained == 2) {
                    surfaces[made] = wl_compositor_create_surface(compositor);
                    subs[made] = wl_subcompositor_get_subsurface(subcompositor, surfaces[made], parent);
                    wl_surface_attach(surfaces[made], buffers[made][0], 0, 0);
                    wl_surface_commit(surfaces[made]);
                    for (int j = 0; j < 2; j++) { wl_buffer_destroy(buffers[made][j]); buffers[made][j] = NULL; }
                }
            }
            made++;
        }
        assert(wl_display_roundtrip(display) >= 0);
        announce("held");
        int cmd = getchar();
        if (cmd == EOF || cmd == 'q') break;
        if (cmd == 'a') { assert(count < 257); count++; }
        if (cmd == 'h' || cmd == 'd') {
            for (int i = 0; i < made; i++) {
                for (int j = 0; j < (cmd == 'h' ? 1 : 2); j++) if (buffers[i][j]) {
                    wl_buffer_destroy(buffers[i][j]); buffers[i][j] = NULL;
                }
                if (cmd == 'd' && pools[i]) { wl_shm_pool_destroy(pools[i]); pools[i] = NULL; }
                if (cmd == 'd' && surfaces[i]) {
                    wl_subsurface_destroy(subs[i]); wl_surface_destroy(surfaces[i]); surfaces[i] = NULL;
                }
            }
            if (cmd == 'd') count = made = 0;
            assert(wl_display_roundtrip(display) >= 0);
            announce(cmd == 'd' ? "cleared" : "half-cleared");
        }
    }
    wl_display_disconnect(display);
}
int main(int argc, char **argv) {
 test_require_account();

    assert(argc >= 2); mode = argv[1];
    if (!strcmp(mode, "delayedsource")) signal(SIGPIPE, SIG_IGN);
    if (!strcmp(mode, "orphan")) {
        if (fork()) return 0;
        assert(setsid() >= 0);
        if (fork()) return 0;
        signal(SIGTERM, SIG_IGN);
        FILE *f = fopen(argv[2], "w"); assert(f); fprintf(f, "%d\n", getpid()); fclose(f);
        for (;;) pause();
    }
    int cycles = argc > 2 ? atoi(argv[2]) : 1;
    connect_display();
    if (!strcmp(mode, "xwayland-pools")) {
        for (int i = 0; i < 2049; i++) {
            int fd = memfd_create("xwayland-pool", MFD_CLOEXEC);
            assert(fd >= 0 && !ftruncate(fd, 4096));
            wl_shm_create_pool(shm, fd, 4096); close(fd);
            if (wl_display_roundtrip(display) < 0) {
                assert(i == 2048); announce("xwayland-pools-limited"); return 0;
            }
            if (i == 2047) announce("xwayland-pools-held");
        }
        assert(!"Xwayland exceeded its pool limit");
    }
    if (!strcmp(mode, "buffer-limit")) { buffer_limit(); return 0; }
    if (!strcmp(mode, "resize") || !strcmp(mode, "fullscreen")) {
        resize_windows(!strcmp(mode, "fullscreen")); return 0;
    }
    if (!strcmp(mode, "pool-limit") || !strcmp(mode, "buffer-pools") || !strcmp(mode, "committed-pools")) {
        pool_limit(cycles, !strcmp(mode, "committed-pools") ? 2 : !strcmp(mode, "buffer-pools")); return 0;
    }
    if (!strcmp(mode, "memory-windows") || !strcmp(mode, "memory-recovery") || !strcmp(mode, "many-windows") || !strcmp(mode, "dialogs")) {
        window_stack(cycles, !strcmp(mode, "memory-recovery") ? 2 : !strcmp(mode, "memory-windows")); return 0;
    }
    if (!strcmp(mode, "hold-pools")) {
        announce("pool-ready");
        int count = 0; assert(scanf("%d", &count) == 1 && count > 0 && count <= 128);
        assert(getchar() == '\n');
        struct wl_shm_pool *pools[128];
        for (int i = 0; i < count; i++) {
            int fd = memfd_create("held-pool", MFD_CLOEXEC);
            assert(fd >= 0 && !ftruncate(fd, 4096));
            pools[i] = wl_shm_create_pool(shm, fd, 4096); close(fd);
            assert(wl_display_roundtrip(display) >= 0);
        }
        announce("held");
        assert(getchar() == '\n');
        for (int i = 0; i < count; i++) wl_shm_pool_destroy(pools[i]);
        assert(wl_display_roundtrip(display) >= 0);
        announce("closed");
        wl_display_disconnect(display);
        return 0;
    }
    if (!strcmp(mode, "roleless") || !strcmp(mode, "huge-roleless") || !strcmp(mode, "roleless-tree")) {
        int tree = !strcmp(mode, "roleless-tree");
        int width = tree ? 2048 : !strcmp(mode, "huge-roleless") ? 8192 : 64;
        int size = width * width * 4;
        int fd = memfd_create("roleless", MFD_CLOEXEC);
        assert(fd >= 0 && !ftruncate(fd, size));
        struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size); close(fd);
        struct wl_buffer *b = wl_shm_pool_create_buffer(pool, 0, width, width, width * 4, WL_SHM_FORMAT_ARGB8888);
        wl_buffer_add_listener(b, &releases, NULL);
        struct wl_surface *parent = tree ? wl_compositor_create_surface(compositor) : NULL;
        struct wl_surface *children[4];
        struct wl_subsurface *subs[4];
        for (int i = 0; i < 4; i++) {
            struct wl_surface *s = wl_compositor_create_surface(compositor);
            children[i] = s;
            if (tree) subs[i] = wl_subcompositor_get_subsurface(subcompositor, s, parent);
            wl_surface_attach(s, b, 0, 0);
            wl_surface_damage_buffer(s, 0, 0, width, width);
            wl_surface_commit(s);
        }
        if (tree) wl_surface_commit(parent);
        assert(wl_display_roundtrip(display) >= 0);
        assert(released == 4);
        if (tree) {
            for (int i = 0; i < 4; i++) {
                wl_subsurface_set_desync(subs[i]);
                wl_surface_attach(children[i], b, 0, 0);
                wl_surface_commit(children[i]);
            }
            assert(wl_display_roundtrip(display) >= 0);
            assert(released == 8);
        }
        announce("uncaptured");
        assert(getchar() == '\n');
        wl_display_disconnect(display);
        return 0;
    }
    for (int i = 0; i < cycles; i++) {
        mapped_window(i, !strcmp(mode, "truncate"));
        if (stopped) return 0;
        if (!strcmp(mode, "pools") || !strcmp(mode, "connect")) {
            if (i % 50 == 49) { printf("cycle %d\n", i + 1); fflush(stdout); }
            if (!strcmp(mode, "connect") && i + 1 < cycles) { wl_display_disconnect(display); connect_display(); }
        } else if (strcmp(mode, "titles") && strcmp(mode, "metadata") && strcmp(mode, "budget")) break;
    }
    if (!strcmp(mode, "pools") || !strcmp(mode, "connect") || !strcmp(mode, "truncate")) return 0;
    announce("ready");
    if (!strcmp(mode, "bad-id")) {
        uint32_t bad[2] = {0xfffffff0u, 8u << 16};
        assert(write(wl_display_get_fd(display), bad, sizeof(bad)) == sizeof(bad));
    } else if (!strcmp(mode, "bad-args")) {
        wl_surface_set_buffer_scale(root, 0); wl_display_flush(display);
    } else if (!strcmp(mode, "hang")) {
        stopped = 1;
    }
    int n = 0, input_closed = 0, paused = 0;
    while (!stopped) {
        if (!strcmp(mode, "storm") && frame && !paused) paint(++n);
        wl_display_dispatch_pending(display);
        wl_display_flush(display);
        struct pollfd fds[2] = {{wl_display_get_fd(display), POLLIN, 0}, {input_closed ? -1 : STDIN_FILENO, POLLIN, 0}};
        assert(poll(fds, 2, 30000) >= 0);
        if (fds[0].revents && wl_display_dispatch(display) < 0) { announce("disconnected"); return 0; }
        if (fds[1].revents) {
            char c;
            if (read(STDIN_FILENO, &c, 1) == 1) {
                if (c == 'p') paste();
                if (c == 's' && !strcmp(mode, "storm")) {
                    paused = 1;
                    announce("paused");
                }
                if (c == 'w' && !strcmp(mode, "delayedsource")) {
                    for (int i = 0; i < delayed_count; i++) {
                        ssize_t written = write(delayed_fds[i], "retained clipboard", 18);
                        printf("selection-write %zd\n", written);
                        close(delayed_fds[i]);
                    }
                    delayed_count = 0;
                    announce("selection-written");
                }
            }
            else input_closed = 1;
        }
    }
    for (;;) pause();
}
