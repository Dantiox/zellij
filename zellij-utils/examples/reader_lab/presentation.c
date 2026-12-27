// Optional Wayland timing probe for reader_lab. Shows one translucent pixel
// with an empty input region. Never binds a keyboard, seat or clipboard.
#define _GNU_SOURCE
#include "presentation.h"
#include "layer.h"
#include <endian.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            fprintf(stderr, "probe stopped at %d: %s\n", __LINE__, #x);                            \
            exit(1);                                                                               \
        }                                                                                          \
    } while (0)
#define NS 1000000000ULL
enum { MAX = 380 };
struct sample {
    uint64_t start, send, at, seq;
    uint32_t refresh, flags;
    int state;
};
static struct sample data[MAX];
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wp_presentation *pres;
static struct zwlr_layer_shell_v1 *shell;
static int clockid = -1, configured = 0, pending = 0;
static uint64_t nanos(clockid_t id) {
    struct timespec t;
    CHECK(clock_gettime(id, &t) == 0);
    return (uint64_t)t.tv_sec * NS + (uint64_t)t.tv_nsec;
}
static void clock_event(void *d, struct wp_presentation *p, uint32_t id) {
    CHECK(id == CLOCK_MONOTONIC);
    clockid = (int)id;
}
static const struct wp_presentation_listener pres_events = {.clock_id = clock_event};
static void global(void *d, struct wl_registry *r, uint32_t name, const char *type,
                   uint32_t version) {
    if (!strcmp(type, "wl_shm"))
        shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    if (!strcmp(type, "wl_compositor"))
        compositor = wl_registry_bind(r, name, &wl_compositor_interface, 1);
    if (!strcmp(type, "zwlr_layer_shell_v1"))
        shell = wl_registry_bind(r, name, &zwlr_layer_shell_v1_interface, version >= 3 ? 3 : 1);
    if (!strcmp(type, "wp_presentation")) {
        pres = wl_registry_bind(r, name, &wp_presentation_interface, version >= 2 ? 2 : 1);
        CHECK(pres && wp_presentation_add_listener(pres, &pres_events, NULL) == 0);
    }
}
static void gone(void *d, struct wl_registry *r, uint32_t name) {}
static const struct wl_registry_listener reg_events = {.global = global, .global_remove = gone};
static void config(void *d, struct zwlr_layer_surface_v1 *s, uint32_t serial, uint32_t w,
                   uint32_t h) {
    zwlr_layer_surface_v1_ack_configure(s, serial);
    configured = 1;
}
static void closed(void *d, struct zwlr_layer_surface_v1 *s) { exit(2); }
static const struct zwlr_layer_surface_v1_listener layer_events = {.configure = config,
                                                                   .closed = closed};
static void sync_output(void *d, struct wp_presentation_feedback *f, struct wl_output *out) {}
static void presented(void *d, struct wp_presentation_feedback *f, uint32_t hi, uint32_t lo,
                      uint32_t ns, uint32_t refresh, uint32_t seq_hi, uint32_t seq_lo,
                      uint32_t flags) {
    struct sample *x = d;
    x->at = (((uint64_t)hi << 32) | lo) * NS + ns;
    x->seq = ((uint64_t)seq_hi << 32) | seq_lo;
    x->refresh = refresh;
    x->flags = flags;
    x->state = 1;
    pending--;
    wp_presentation_feedback_destroy(f);
}
static void discarded(void *d, struct wp_presentation_feedback *f) {
    struct sample *x = d;
    x->state = -1;
    pending--;
    wp_presentation_feedback_destroy(f);
}
static const struct wp_presentation_feedback_listener events = {
    .sync_output = sync_output, .presented = presented, .discarded = discarded};
int main(void) {
    const int count = MAX;
    struct wl_display *d = wl_display_connect(NULL);
    CHECK(d);
    struct wl_registry *reg = wl_display_get_registry(d);
    CHECK(reg);
    CHECK(wl_registry_add_listener(reg, &reg_events, NULL) == 0);
    CHECK(wl_display_roundtrip(d) >= 0 && wl_display_roundtrip(d) >= 0);
    CHECK(shm && compositor && pres && shell && clockid >= 0);

    struct wl_surface *s = wl_compositor_create_surface(compositor);
    CHECK(s);
    struct wl_region *empty = wl_compositor_create_region(compositor);
    CHECK(empty);
    wl_surface_set_input_region(s, empty);
    wl_region_destroy(empty);
    struct zwlr_layer_surface_v1 *layer = zwlr_layer_shell_v1_get_layer_surface(
        shell, s, NULL, ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, "presentation-probe");
    CHECK(layer && zwlr_layer_surface_v1_add_listener(layer, &layer_events, NULL) == 0);
    zwlr_layer_surface_v1_set_size(layer, 1, 1);
    zwlr_layer_surface_v1_set_anchor(layer, ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP |
                                                ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
    zwlr_layer_surface_v1_set_keyboard_interactivity(
        layer, ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_NONE);
    zwlr_layer_surface_v1_set_exclusive_zone(layer, -1);
    wl_surface_commit(s);
    while (!configured)
        CHECK(wl_display_dispatch(d) >= 0);
    int fd = memfd_create("probe", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    CHECK(fd >= 0);
    CHECK(ftruncate(fd, count * 4) == 0);
    struct wl_buffer *buffers[MAX];
    for (int i = 0; i < count; i++) {
        uint32_t argb = i % 2 ? 0x08010101u : 0x08020202u;
        CHECK(write(fd, &argb, 4) == 4);
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int)count * 4);
    CHECK(pool);
    close(fd);
    for (int i = 0; i < count; i++) {
        buffers[i] = wl_shm_pool_create_buffer(pool, i * 4, 1, 1, 4, WL_SHM_FORMAT_ARGB8888);
        CHECK(buffers[i]);
    }
    wl_shm_pool_destroy(pool);
    CHECK(wl_display_roundtrip(d) >= 0);
    for (int i = 0; i < count; i++) {
        // A marker is emitted only after the parent validates the synthetic frame.
        uint64_t stamp;
        CHECK(fread(&stamp, sizeof stamp, 1, stdin) == 1);
        data[i].start = le64toh(stamp);
        CHECK(data[i].start > 0 && (!i || data[i].start > data[i - 1].start));
        wl_surface_attach(s, buffers[i], 0, 0);
        wl_surface_damage(s, 0, 0, 1, 1);
        struct wp_presentation_feedback *f = wp_presentation_feedback(pres, s);
        CHECK(f && wp_presentation_feedback_add_listener(f, &events, &data[i]) == 0);
        pending++;
        data[i].send = nanos(clockid);
        CHECK(data[i].send >= data[i].start);
        wl_surface_commit(s);
        CHECK(wl_display_roundtrip(d) >= 0);
    }
    while (pending)
        CHECK(wl_display_dispatch(d) >= 0);
    zwlr_layer_surface_v1_destroy(layer);
    wl_surface_destroy(s);
    for (int i = 0; i < count; i++)
        wl_buffer_destroy(buffers[i]);
    if (zwlr_layer_shell_v1_get_version(shell) >= 3)
        zwlr_layer_shell_v1_destroy(shell);
    else
        wl_proxy_destroy((struct wl_proxy *)shell);
    wp_presentation_destroy(pres);
    wl_shm_destroy(shm);
    wl_compositor_destroy(compositor);
    wl_registry_destroy(reg);
    CHECK(wl_display_roundtrip(d) >= 0);
    wl_display_disconnect(d);
    puts("id,start_ns,send_ns,presented_ns,seq,refresh_ns,flags,state");
    for (int i = 0; i < count; i++)
        printf("%d,%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%u,%u,%d\n", i, data[i].start,
               data[i].send, data[i].at, data[i].seq, data[i].refresh, data[i].flags,
               data[i].state);
    return 0;
}
