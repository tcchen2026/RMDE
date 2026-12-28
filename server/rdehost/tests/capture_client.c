// SPDX-License-Identifier: Apache-2.0
#define _GNU_SOURCE
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client.h"
#include "test_accounts.h"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_subcompositor *subcompositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static int configured, configured_width, configured_height, released;

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data;
    (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    if (!strcmp(interface, "wl_subcompositor"))
        subcompositor = wl_registry_bind(registry, name, &wl_subcompositor_interface, 1);
    if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    if (!strcmp(interface, "xdg_wm_base"))
        wm = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
}
static void removed(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data; (void)registry; (void)name;
}
static const struct wl_registry_listener globals = {global, removed};
static void ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(base, serial);
}
static const struct xdg_wm_base_listener pings = {ping};
static void configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    (void)data;
    configured++;
    xdg_surface_ack_configure(surface, serial);
}
static const struct xdg_surface_listener configures = {configure};
static void top_configure(void *data, struct xdg_toplevel *top, int32_t w, int32_t h,
                          struct wl_array *states) {
    (void)data; (void)top; (void)states;
    configured_width = w;
    configured_height = h;
}
static void close_top(void *data, struct xdg_toplevel *top) {
    (void)data; (void)top;
    abort();
}
static const struct xdg_toplevel_listener tops = {.configure = top_configure, .close = close_top};
static void release(void *data, struct wl_buffer *buffer) {
    (void)data; (void)buffer;
    released++;
}
static const struct wl_buffer_listener releases = {release};

static void sync_display(void) {
    assert(wl_display_roundtrip(display) >= 0);
}
static void stage(const char *name) {
    sync_display();
    puts(name);
    fflush(stdout);
    assert(getchar() == '\n');
}
static void wait_release(int old) {
    while (released == old)
        assert(wl_display_dispatch(display) >= 0);
}
static uint32_t color(int x, int y) {
    return 0xff000000u | (uint32_t)(x * 32) << 16 | (uint32_t)(y * 32) << 8 | 64;
}

int main(void) {
 test_require_account();

    display = wl_display_connect(NULL);
    assert(display);
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &globals, NULL);
    sync_display();
    assert(compositor && subcompositor && shm && wm);
    xdg_wm_base_add_listener(wm, &pings, NULL);

    struct wl_surface *root = wl_compositor_create_surface(compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(wm, root);
    xdg_surface_add_listener(xdg, &configures, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top, &tops, NULL);
    xdg_toplevel_set_title(top, "capture-test");
    sync_display();
    assert(configured == 0);
    wl_surface_commit(root);
    while (!configured)
        assert(wl_display_dispatch(display) >= 0);
    assert(configured_width == 800 && configured_height == 600);

    const int width = 6, height = 4, stride = 32, offset = 16, size = 4096;
    int fd = memfd_create("capture-test", MFD_CLOEXEC);
    assert(fd >= 0 && !ftruncate(fd, size));
    uint8_t *memory = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    assert(memory != MAP_FAILED);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    close(fd);
    struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, offset, width, height,
                                                        stride, WL_SHM_FORMAT_XRGB8888);
    wl_buffer_add_listener(buffer, &releases, NULL);
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = color(x, y);
    xdg_surface_set_window_geometry(xdg, 1, 1, 4, 2);
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, width, height);
    wl_surface_commit(root);
    wait_release(0);
    if (getenv("CAPTURE_STATIC")) {
        while (wl_display_dispatch(display) >= 0) {}
        return 0;
    }
    // Poison released SHM: later scene changes must use the captured pixels.
    memset(memory, 0xff, size);
    stage("initial");

    int old = released;
    *(uint32_t *)(memory + offset + stride + 2 * 4) = 0xff6020e0;
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 2, 1, 1, 1);
    wl_surface_commit(root);
    wait_release(old);
    memset(memory, 0, size);
    stage("partial");

    // Redraw one pixel outside both crops, and change the crop by a pixel.
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = color(x, y);
    *(uint32_t *)(memory + offset + stride + 2 * 4) = 0xff6020e0;
    *(uint32_t *)(memory + offset) = 0xffabcd12;
    old = released;
    xdg_surface_set_window_geometry(xdg, 2, 1, 4, 2);
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, 1, 1);
    wl_surface_commit(root);
    wait_release(old);
    stage("same-size-crop");
    xdg_surface_set_window_geometry(xdg, 1, 1, 4, 2);
    wl_surface_commit(root);
    stage("restore-crop");

    struct wl_buffer *large = wl_shm_pool_create_buffer(pool, 0, 16, 16, 64,
                                                       WL_SHM_FORMAT_ARGB8888);
    wl_buffer_add_listener(large, &releases, NULL);
    old = released;
    wl_surface_attach(root, large, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, 16, 16);
    wl_surface_commit(root);
    wait_release(old);
    memset(memory, 0xaa, size);
    stage("budget-skipped");
    // A bufferless commit must not use the released, skipped buffer.
    wl_surface_commit(root);
    stage("budget-bufferless");
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = color(x, y);
    old = released;
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, 1, 1);
    wl_surface_commit(root);
    wait_release(old);
    stage("budget-recovered");
    wl_buffer_destroy(large);

    wl_buffer_destroy(buffer);
    buffer = wl_shm_pool_create_buffer(pool, offset, width, height, stride,
                                       WL_SHM_FORMAT_ARGB8888);
    wl_buffer_add_listener(buffer, &releases, NULL);
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = 0x80402040;
    struct wl_region *opaque = wl_compositor_create_region(compositor);
    wl_region_add(opaque, 0, 0, 1, 1);
    wl_surface_set_opaque_region(root, opaque);
    wl_region_destroy(opaque);
    xdg_surface_set_window_geometry(xdg, 0, 0, width, height);
    old = released;
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, width, height);
    wl_surface_commit(root);
    wait_release(old);
    memset(memory, 0xff, size);
    stage("alpha");

    struct wl_surface *child = wl_compositor_create_surface(compositor);
    struct wl_subsurface *sub = wl_subcompositor_get_subsurface(subcompositor, child, root);
    wl_subsurface_set_position(sub, 2, 1);
    struct wl_buffer *child_buffer = wl_shm_pool_create_buffer(pool, 2048, 2, 2, 8,
                                                              WL_SHM_FORMAT_XRGB8888);
    wl_buffer_add_listener(child_buffer, &releases, NULL);
    for (int i = 0; i < 4; i++)
        ((uint32_t *)(memory + 2048))[i] = 0xff00e000;
    old = released;
    wl_surface_attach(child, child_buffer, 0, 0);
    wl_surface_damage_buffer(child, 0, 0, 2, 2);
    wl_surface_commit(child);
    wl_surface_commit(root);
    wait_release(old);
    memset(memory, 0, size);
    stage("subsurface");

    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = 0x80400000;
    old = released;
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, width, height);
    wl_surface_commit(root);
    wait_release(old);
    memset(memory, 0xff, size);
    stage("tree-skipped");
    wl_surface_commit(root);
    stage("tree-bufferless");
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = 0x80402040;
    old = released;
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, 1, 1);
    wl_surface_commit(root);
    wait_release(old);
    stage("flatten-recovered");

    wl_subsurface_set_position(sub, 4, 0);
    wl_surface_commit(root);
    stage("move");
    wl_subsurface_destroy(sub);
    wl_surface_destroy(child);
    wl_surface_commit(root);
    stage("remove");

    // An app can say that a buffer with alpha has none to show.
    opaque = wl_compositor_create_region(compositor);
    wl_region_add(opaque, 0, 0, width, height);
    wl_surface_set_opaque_region(root, opaque);
    wl_region_destroy(opaque);
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            ((uint32_t *)(memory + offset + y * stride))[x] = color(x, y);
    old = released;
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage_buffer(root, 0, 0, 1, 1);
    wl_surface_commit(root);
    wait_release(old);
    memset(memory, 0, size);
    stage("solid");
    // It can also just not show any. Then a pixel does, and is gone again.
    wl_surface_set_opaque_region(root, NULL);
    for (int step = 0; step < 3; step++) {
        for (int y = 0; y < height; y++)
            for (int x = 0; x < width; x++)
                ((uint32_t *)(memory + offset + y * stride))[x] = color(x, y);
        if (step == 1)
            *(uint32_t *)(memory + offset + 3 * stride + 5 * 4) = 0x80402040;
        old = released;
        wl_surface_attach(root, buffer, 0, 0);
        wl_surface_damage_buffer(root, 5, 3, 1, 1);
        wl_surface_commit(root);
        wait_release(old);
        memset(memory, 0, size);
        stage(step == 0 ? "silent" : step == 1 ? "a clear pixel" : "opaque again");
    }

    wl_buffer_destroy(child_buffer);
    wl_buffer_destroy(buffer);
    wl_shm_pool_destroy(pool);
    munmap(memory, size);
    wl_surface_attach(root, NULL, 0, 0);
    wl_surface_commit(root);
    stage("unmap");
    xdg_toplevel_destroy(top);
    xdg_surface_destroy(xdg);
    wl_surface_destroy(root);
    sync_display();
    for (int fullscreen = 0; fullscreen < 2; fullscreen++) {
        configured = 0;
        root = wl_compositor_create_surface(compositor);
        xdg = xdg_wm_base_get_xdg_surface(wm, root);
        xdg_surface_add_listener(xdg, &configures, NULL);
        top = xdg_surface_get_toplevel(xdg);
        xdg_toplevel_add_listener(top, &tops, NULL);
        if (fullscreen)
            xdg_toplevel_set_fullscreen(top, NULL);
        else
            xdg_toplevel_set_maximized(top);
        sync_display();
        assert(configured == 0);
        wl_surface_commit(root);
        while (!configured)
            assert(wl_display_dispatch(display) >= 0);
        assert(configured_width == 1920 && configured_height == 1080);
        xdg_toplevel_destroy(top);
        xdg_surface_destroy(xdg);
        wl_surface_destroy(root);
        sync_display();
    }
    wl_display_disconnect(display);
    return 0;
}
