/* SPDX-License-Identifier: Apache-2.0 */
/* Decodes WINDOW_TILE encodings 8 to 10, written from
 * docs/WINDOW_PROTOCOL.md alone so that it checks the product's coder. */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct { int p, n; } Bit;
typedef struct { Bit back, length[16], low[16]; int last; } Steps;
typedef struct { uint32_t age; int32_t by; } Move; /* an odd age leads to `old` */
typedef struct { uint32_t value; int tag, trust; } Slot;
typedef struct { Slot *slots; int bits; } Table;
typedef struct { int known, trust; uint32_t value; } Guess;
typedef struct { uint32_t w, ww, n, nw, ne, hash[3]; int flat; } Near;

typedef struct {
    const uint8_t *in; size_t size, at; uint32_t code, range;
    int width, height, rows, cols, stride, color, alpha;
    uint32_t *old, *now;
    Table table[3], changes;
    uint32_t *starts; uint8_t *from; size_t count, room;
    uint32_t ranks[256];
    Move *above, turn, edge[32];
    int *foretold, state[32], last, picture;
    unsigned history;
    Steps steps;
    Bit more, is_picture[2], same[3][16], same_beside[3][64], kept[16], kept_beside[64],
        piece[6], piece_near[24], first[162][2], *first_near, later[4][6][8][4], start[2], far[16], far_low[16][5],
        near[5][4][2], ranked[8], rank[256], channel[5][3][64], shade[8][5][3][9][8], rest[8][5][3][9][32], like, opacity[256];
} Decoder;

static int decode(Decoder *d, uint32_t odds) {
    uint32_t bound = (d->range >> 16) * odds;
    int bit = d->code < bound;
    if (bit) d->range = bound;
    else { d->code -= bound; d->range -= bound; }
    while (d->range < 1u << 24) {
        d->code = d->code << 8 | (d->at < d->size ? d->in[d->at] : 0);
        d->at++;
        d->range <<= 8;
    }
    return bit;
}
static uint32_t odds(const Bit *a) {
    int v = a->p + 32768;
    return v < 32 ? 32 : v > 65503 ? 65503 : v;
}
static int floor_shift(int64_t v, int bits) { return v >= 0 ? (int)(v >> bits) : (int)-((-v + (1 << bits) - 1) >> bits); }
static void learn(Bit *a, int bit) {
    int goal = bit ? 32767 : -32768;
    a->p += floor_shift((int64_t)(goal - a->p) * (131072 / (2 * a->n + 3)), 16);
    if (a->n < 63) a->n++;
}
static int bit(Decoder *d, Bit *a) { int v = decode(d, odds(a)); learn(a, v); return v; }
static int both(Decoder *d, Bit *a, Bit *b) {
    uint32_t w = 14 * b->n / (b->n + 8);
    int v = decode(d, (odds(a) * (16 - w) + odds(b) * w) >> 4);
    learn(a, v); learn(b, v);
    return v;
}
static int tree(Decoder *d, Bit *t, int bits) {
    int node = 1;
    for (int i = 0; i < bits; i++) node = 2 * node + bit(d, &t[node]);
    return node - (1 << bits);
}
static int next(Decoder *d, Steps *s) {
    int back = bit(d, &s->back), n = 0, size = 1;
    while (n < 16 && bit(d, &s->length[n])) n++;
    for (int i = n - 1; i >= 0; i--) size = size << 1 | bit(d, &s->low[i]);
    return s->last += back ? -size : size;
}
static void start(Decoder *d, const uint8_t *in, size_t size) {
    d->in = in; d->size = size; d->range = 0xFFFFFFFF; d->steps.last = -1;
    for (; d->at < 4; d->at++) d->code = d->code << 8 | (d->at < size ? in[d->at] : 0);
}

static Guess look(const Table *t, uint32_t hash) {
    const Slot *s = &t->slots[hash >> (32 - t->bits)];
    Guess none = {0}, some = {1, s->trust, s->value};
    return s->trust && s->tag == (int)(hash >> 3 & 31) ? some : none;
}
static void store(Table *t, uint32_t hash, uint32_t value) {
    Slot *s = &t->slots[hash >> (32 - t->bits)];
    int tag = hash >> 3 & 31;
    if (s->trust && s->tag == tag && s->value == value) { if (s->trust < 7) s->trust++; }
    else if (s->trust >= 3 && s->tag == tag) s->trust /= 2;
    else { s->value = value; s->tag = tag; s->trust = 1; }
}
static uint32_t rotl(uint32_t v, int n) { return v << n | v >> (32 - n); }
static uint32_t part(uint32_t a, uint32_t b, uint32_t c, uint32_t k) { return (a ^ rotl(b, 11) ^ rotl(c, 22)) * k; }
static Near around(const Decoder *d, size_t i) {
    const uint32_t *p = d->now + i;
    int s = d->stride;
    Near a = {.w = p[-1], .ww = p[-2], .n = p[-s], .nw = p[-s - 1], .ne = p[-s + 1]};
    a.flat = a.w == a.ww && a.w == a.n && a.w == a.nw && a.w == a.ne;
    if (a.flat) return a;
    uint32_t low = part(a.w, a.ww, 0, 0x9E3779B1) + part(a.n, a.nw, a.ne, 0x85EBCA77);
    uint32_t mid = low + part(p[-3], p[-s + 2], p[-2 * s], 0xC2B2AE3D) + part(p[-2 * s + 1], p[-2 * s - 1], 0, 0x27D4EB2F);
    uint32_t high = mid + part(p[-4], p[-s + 3], p[-s - 2], 0x165667B1) + part(p[-2 * s + 2], p[-s - 3], p[-3 * s], 0xD6E8FEB9);
    uint32_t h[3] = {high, mid, low};
    for (int k = 0; k < 3; k++) a.hash[k] = (h[k] ^ h[k] >> 15) * 0x2C1B3C6D;
    return a;
}
static int remember(Decoder *d, const Near *a, uint32_t v, size_t i, int old) {
    if (a->flat) {
        if (v == a->w) return 0;
        if (d->count == d->room) {
            d->room = d->room ? 2 * d->room : 1024;
            d->starts = realloc(d->starts, d->room * sizeof *d->starts);
            d->from = realloc(d->from, d->room);
            if (!d->starts || !d->from) return -1;
        }
        d->starts[d->count] = i;
        d->from[d->count++] = old;
        return 0;
    }
    Guess g = look(&d->table[0], a->hash[0]);
    if (!(g.known && g.value == v && g.trust == 7)) for (int k = 0; k < 3; k++) store(&d->table[k], a->hash[k], v);
    return 0;
}
static void use(Decoder *d, uint32_t v) {
    int i = 0;
    while (i < 255 && d->ranks[i] != v) i++;
    memmove(d->ranks + 1, d->ranks, i * sizeof *d->ranks);
    d->ranks[0] = v;
}

static size_t place(const Decoder *d, int cell) {
    return (size_t)(3 + cell / d->cols * 32) * d->stride + 4 + cell % d->cols * 64;
}
static int least(int a, int b) { return a < b ? a : b; }

static int learn_cell(Decoder *d, int cell, const uint32_t *pixels) {
    int w = least(64, d->width - cell % d->cols * 64), h = least(32, d->height - cell / d->cols * 32);
    for (int y = 0; y < h; y++) {
        size_t at = place(d, cell) + (size_t)y * d->stride;
        const uint32_t *row = pixels + (size_t)y * w;
        memcpy(d->old + at, row, w * sizeof *row);
        memcpy(d->now + at, row, w * sizeof *row);
        if (y && !memcmp(row, row - w, w * sizeof *row)) continue;
        for (int x = 0; x < w; x += 16) {
            int n = least(16, w - x), blank = 1;
            const uint32_t *p = d->now + at + x;
            for (int i = -2; i < n; i++) blank &= p[i] == p[-1];
            for (int i = -1; i <= n; i++) blank &= p[i - d->stride] == p[-1];
            if (blank) continue;
            for (int i = 0; i < n; i++) {
                Near a = around(d, at + x + i);
                if (remember(d, &a, p[i], at + x + i, 1)) return -1;
                if (p[i] != a.w && p[i] != a.n && p[i] != a.nw && p[i] != a.ne) use(d, p[i]);
            }
        }
    }
    return 0;
}

static uint32_t follow(const Decoder *d, size_t at, Move m) {
    int64_t i = (int64_t)at + m.by;
    return i >= 0 && i < (int64_t)d->stride * (d->rows + 3) ? (m.age & 1 ? d->old : d->now)[i] : 0;
}
static void split(const Decoder *d, uint32_t v, int c[3]) {
    c[0] = d->color == 2 ? v >> 5 & 63 : v >> 2 & 7;
    c[1] = d->color == 2 ? v >> 11 & 31 : v >> 5 & 7;
    c[2] = d->color == 2 ? v & 31 : v & 3;
}
static uint32_t join(Decoder *d, const int c[3], uint32_t w) {
    uint32_t v = d->color == 2 ? c[1] << 11 | c[0] << 5 | c[2] : c[1] << 5 | c[0] << 2 | c[2];
    if (!d->alpha) return v;
    return v | (bit(d, &d->like) ? w >> 16 : (uint32_t)tree(d, d->opacity, 8)) << 16;
}
static int hold(int v, int low, int high) { return v < low ? low : v > high ? high : v; }
static int smooth(int w, int n, int nw) { return hold(w + n - nw, least(w, n), w > n ? w : n); }
static int class_of(int v, const int *steps, int n) { int i = 0; while (i < n && v > steps[i]) i++; return i; }

static uint32_t surprise(Decoder *d, const Near *a) {
    static const int steps[] = {0, 2, 5, 11};
    int w[3], n[3], nw[3], out[3], half = 0;
    split(d, a->w, w); split(d, a->n, n); split(d, a->nw, nw);
    int busy = class_of(abs(w[0] - nw[0]) + abs(n[0] - nw[0]), steps, 4);
    for (int c = 0; c < 3; c++) {
        int bits = d->color == 2 ? c ? 5 : 6 : c == 2 ? 2 : 3, top = (1 << bits) - 1;
        int likely = hold(smooth(w[c], n[c], nw[c]) + half, 0, top), v = tree(d, d->channel[busy][c], bits);
        int off = v & 1 ? -(v + 1) / 2 : v / 2;
        out[c] = (likely + off) & top;
        if (!c) half = floor_shift(off, 1);
    }
    return join(d, out, a->w);
}
static uint32_t shade(Decoder *d, size_t i) {
    static const int steps[] = {0, 1, 3, 6, 11, 20, 40};
    const uint32_t *p = d->now + i;
    int w[3], n[3], nw[3], ne[3], ww[3], nn[3], out[3], half = 0, e = 0, s = d->stride;
    split(d, p[-1], w); split(d, p[-s], n); split(d, p[-s - 1], nw); split(d, p[-s + 1], ne); split(d, p[-2], ww); split(d, p[-2 * s], nn);
    int busy = class_of(abs(w[0] - nw[0]) + abs(n[0] - nw[0]) + abs(n[0] - ne[0]) + abs(w[0] - ww[0]) + abs(n[0] - nn[0]), steps, 7);
    for (int c = 0; c < 3; c++) {
        int bits = d->color == 2 ? c ? 5 : 6 : c == 2 ? 2 : 3, top = (1 << bits) - 1, most = 1 << (bits - 1);
        int slope = floor_shift(2 * w[c] + 2 * n[c] + ne[c] - nw[c] + 2, 2);
        int likely = hold(floor_shift(slope + smooth(w[c], n[c], nw[c]) + 1, 1) + half, 0, top);
        int side = 3 * (w[c] > likely ? 2 : w[c] < likely) + (n[c] > likely ? 2 : n[c] < likely), off = 0;
        Bit *b = d->shade[busy][e][c][side];
        if (!bit(d, &b[0])) {
            int less = bit(d, &b[1]), size = 1;
            while (size < 7 && bit(d, &b[1 + size])) size++;
            if (size == 7) size += tree(d, d->rest[busy][e][c][side], 5);
            off = less ? -least(size, most) : least(size, most - 1);
        }
        out[c] = (likely + off) & top;
        if (!c) half = floor_shift(off, 1);
        e = off == 0 ? 0 : off == 1 ? 1 : off == -1 ? 2 : off > 1 ? 3 : 4;
    }
    return join(d, out, p[-1]);
}

typedef struct { uint32_t values[12]; int n; } Tried;
static int has(const Tried *t, uint32_t v) { for (int i = 0; i < t->n; i++) if (t->values[i] == v) return 1; return 0; }
static int agree(Guess g, uint32_t v) { return !g.known ? 0 : g.value == v ? 2 : 1; }

/* Decodes the pixel at index i in column x, and the move that it leaves. */
static uint32_t pixel(Decoder *d, size_t i, int x, int learned, const Near *a, Move *left, uint32_t *age) {
    static const Move none;
    Move other = none, moved = d->turn.age > d->above[x].age ? d->turn : d->above[x];
    for (int k = 1; k <= 6 && x + k < d->width; k++) if (d->above[x + k].age > other.age) other = d->above[x + k];
    if (!moved.age) moved = other.age ? other : x ? d->above[x - 1] : none;
    *age = moved.age;
    *left = none;
    Guess g[6] = {{0}};
    if (moved.age) g[0] = (Guess){1, 0, follow(d, i, moved)};
    if (other.age > moved.age) g[1] = (Guess){1, 0, follow(d, i, other)};
    if (a->flat) g[2] = (Guess){1, 7, a->w};
    else { g[2] = look(&d->table[0], a->hash[0]); g[4] = look(&d->table[1], a->hash[1]); g[5] = look(&d->table[2], a->hash[2]); }
    if (learned) {
        g[3] = look(&d->changes, d->old[i] * 0x9E3779B1u);
        if (!g[3].known) g[3] = (Guess){1, 0, d->old[i]};
    }
    Tried tried = {.n = 0};
    int k = 0;
    while (k < 6 && !g[k].known) k++;
    if (k < 6) {
        uint32_t v = g[k].value;
        Guess t = {0};
        for (int j = 2; j < 6; j++) if (j != 3 && j > k && g[j].known) { t = g[j]; break; }
        int A = k ? 0 : agree(g[1], v), B = agree(t, v), C = k == 3 ? 0 : agree(g[3], v), T = k < 2 ? t.trust : g[k].trust;
        int E = (v == a->w) + (a->flat ? 4 : 2 * (v == a->n)), R = T == 0 ? 0 : T <= 3 ? 1 : 2;
        int wide = ((3 * k + A) * 3 + B) * 3 + R, narrow = ((((3 * k + A) * 3 + C) * 3 + B) * 8 + T) * 6 + E;
        int hit = both(d, &d->first[wide][d->history & 1], &d->first_near[narrow * 4 + (d->history & 3)]);
        d->history = d->history << 1 | !hit;
        if (hit) { if (k == 0) *left = moved; return v; }
        tried.values[tried.n++] = v;
        for (k++; k < 6; k++) {
            if (!g[k].known || has(&tried, g[k].value)) continue;
            if (bit(d, &d->later[least(tried.n, 3)][k][g[k].trust][d->history >> 1 & 3])) { if (k == 1) *left = other; return g[k].value; }
            tried.values[tried.n++] = g[k].value;
        }
    }
    if (a->flat && has(&tried, a->w) && d->count && bit(d, &d->start[moved.age > 0])) {
        int n = tree(d, d->far, 4), v = 1;
        for (int j = 0; j < n; j++) v = v << 1 | bit(d, &d->far_low[n][j == 0 ? 0 : j == 1 ? 2 + (v & 1) : 4]);
        size_t start = (size_t)v - 1 < d->count ? d->count - v : 0;
        *left = (Move){2 * d->count + d->from[start], (int32_t)((int64_t)d->starts[start] - (int64_t)i)};
        return follow(d, i, *left);
    }
    uint32_t close[5] = {learned ? d->old[i] : 0, a->w, a->n, a->ne, a->nw};
    for (int j = learned ? 0 : 1; j < 5; j++) {
        if (has(&tried, close[j])) continue;
        if (bit(d, &d->near[j][d->history >> 1 & 3][a->flat])) return close[j];
        tried.values[tried.n++] = close[j];
    }
    uint32_t v = bit(d, &d->ranked[d->history >> 1 & 7]) ? d->ranks[tree(d, d->rank, 8)] : surprise(d, a);
    use(d, v);
    return v;
}

static int write_cell(Decoder *d, int cell, int learned) {
    int left = cell % d->cols * 64, w = least(64, d->width - left), h = least(32, d->height - cell / d->cols * 32);
    int beside = left && d->last + 1 == cell, before = 0;
    d->last = cell;
    d->picture = bit(d, &d->is_picture[d->picture]);
    for (int y = 0; y < h; y++) {
        size_t at = place(d, cell) + (size_t)y * d->stride, bytes = w * sizeof(uint32_t);
        uint32_t *row = d->now + at, *above = row - d->stride, *old = d->old + at;
        int K = !learned ? 0 : memcmp(old, above, bytes) ? 1 : 2, S = 4 * before + (beside ? d->state[y] : 3), state = 0;
        d->turn = beside ? d->edge[y] : (Move){0};
        if (both(d, &d->same[K][before], &d->same_beside[K][S])) { memcpy(row, above, bytes); state = 2; }
        else if (K == 1 && both(d, &d->kept[before], &d->kept_beside[S])) { memcpy(row, old, bytes); state = 1; }
        else if (d->picture) for (int x = 0; x < w; x++) row[x] = shade(d, at + x);
        else for (int from = 0; from < w; from += 16) {
            int n = least(16, w - from), moves = 0, blank = 1, x0 = left + from, group = x0 / 16;
            uint32_t guess[16];
            for (int i = 0; i < n; i++) {
                Move m = d->turn.age > d->above[x0 + i].age ? d->turn : d->above[x0 + i];
                guess[i] = m.age ? follow(d, at + from + i, m) : above[from + i];
                moves += m.age > 0;
                blank &= guess[i] == row[from - 1];
            }
            int G = 2 * ((moves > 0) + (moves == n)) + blank, L = d->foretold[group] + 2 * d->foretold[group ? group - 1 : 0];
            d->foretold[group] = both(d, &d->piece[G], &d->piece_near[4 * G + L]);
            if (d->foretold[group]) {
                memcpy(row + from, guess, n * sizeof *row);
                for (int i = 0; i < n; i++) if (d->turn.age > d->above[x0 + i].age) d->above[x0 + i] = d->turn;
                continue;
            }
            for (int i = 0; i < n; i++) {
                Near a = around(d, at + from + i);
                Move used; uint32_t age;
                uint32_t v = pixel(d, at + from + i, x0 + i, learned, &a, &used, &age);
                row[from + i] = v;
                d->above[x0 + i] = used;
                if (d->turn.age || used.age > age) d->turn = used;
                if (remember(d, &a, v, at + from + i, 0)) return -1;
                if (learned) store(&d->changes, old[from + i] * 0x9E3779B1u, v);
            }
        }
        d->state[y] = state;
        d->edge[y] = d->above[left + w - 1];
        before = (before << 2 & 15) | state;
    }
    return 0;
}

/* `raw` has the window's canonical bytes and `valid` a flag for each of its
 * cells. Only a whole valid packet changes them. Sets `changed` for the cells
 * it wrote and returns how many, or -1. */
int rd_cells(const uint8_t *in, size_t size, int width, int height, int y, int h, int color, int alpha,
             uint8_t *raw, uint8_t *valid, uint8_t *changed) {
    int step = color + alpha, cols = (width + 63) / 64, first = y / 32 * cols, rows = (h + 31) / 32, total = cols * rows, done = -1;
    if (size < 2 || in[0] >> 5 || (in[0] >> 2 & 7) + 11 > 16) return -1;
    int count = (in[0] & 3) << 8 | in[1], bits = 11 + (in[0] >> 2 & 7);
    count++;
    Decoder *d = calloc(1, sizeof *d);
    uint8_t *learned = calloc(total, 1), *written = calloc(total, 1);
    uint32_t *pixels = malloc(64 * 32 * sizeof *pixels);
    if (!d || !learned || !written || !pixels) goto end;
    start(d, in + 2, size - 2);
    d->width = width; d->height = h; d->rows = h; d->cols = cols; d->stride = width + 7; d->color = color; d->alpha = alpha; d->last = -2;
    d->old = calloc((size_t)d->stride * (h + 3), sizeof *d->old);
    d->now = calloc((size_t)d->stride * (h + 3), sizeof *d->now);
    d->above = calloc(width, sizeof *d->above);
    d->foretold = calloc(width / 16 + 1, sizeof *d->foretold);
    d->first_near = calloc(6 * 3 * 3 * 3 * 8 * 6 * 4, sizeof *d->first_near);
    int sizes[] = {bits, bits - 1, bits - 3};
    for (int k = 0; k < 3; k++) { d->table[k].bits = sizes[k]; d->table[k].slots = calloc((size_t)1 << sizes[k], sizeof(Slot)); }
    d->changes.bits = 10; d->changes.slots = calloc(1024, sizeof(Slot));
    if (!d->old || !d->now || !d->above || !d->foretold || !d->first_near || !d->changes.slots) goto end;
    for (int k = 0; k < 3; k++) if (!d->table[k].slots) goto end;

    for (int n = 0; n < 1024 && bit(d, &d->more); n++) {
        int cell = next(d, &d->steps), here = cell - first;
        if (here < 0 || here >= total || learned[here] || !valid[cell]) goto end;
        learned[here] = 1;
        int x = cell % cols * 64, top = cell / cols * 32, w = least(64, width - x), rows_here = least(32, height - top);
        for (int j = 0; j < rows_here; j++) for (int i = 0; i < w; i++) {
            const uint8_t *p = raw + ((size_t)(top + j) * width + x + i) * step;
            pixels[j * w + i] = p[0] | (color == 2 ? p[1] << 8 : 0) | (alpha ? (uint32_t)p[color] << 16 : 0);
        }
        if (learn_cell(d, here, pixels)) goto end;
    }
    d->steps.last = -1;
    for (int n = 0; n < count; n++) {
        int here = next(d, &d->steps) - first;
        if (here < 0 || here >= total || written[here]) goto end;
        written[here] = 1;
        if (write_cell(d, here, learned[here])) goto end;
    }
    if (d->at < d->size) goto end;
    done = count;
    for (int here = 0; here < total; here++) {
        if (!written[here]) continue;
        int x = here % cols * 64, top = here / cols * 32, w = least(64, width - x), rows_here = least(32, h - top);
        for (int j = 0; j < rows_here; j++) for (int i = 0; i < w; i++) {
            uint32_t v = d->now[place(d, here) + (size_t)j * d->stride + i];
            uint8_t *p = raw + ((size_t)(y + top + j) * width + x + i) * step;
            *p++ = v;
            if (color == 2) *p++ = v >> 8;
            if (alpha) *p = v >> 16;
        }
        valid[first + here] = changed[first + here] = 1;
    }
end:
    if (d) {
        for (int k = 0; k < 3; k++) free(d->table[k].slots);
        free(d->changes.slots); free(d->old); free(d->now); free(d->above); free(d->foretold); free(d->first_near); free(d->starts); free(d->from);
    }
    free(d); free(learned); free(written); free(pixels);
    return done;
}

/* Lists the cells from `first` to before `end` that encodings 9 and 10 name,
 * each followed by its slot. Returns how many, or -1. */
int rd_slots(const uint8_t *in, size_t size, int first, int end, int pairs[2048]) {
    Decoder *d = calloc(1, sizeof *d);
    if (!d) return -1;
    start(d, in, size);
    Steps slots = {.last = -1};
    Bit again = {0};
    int n = 0, slot = -1;
    while (n < 1024 && bit(d, &d->more)) {
        int cell = next(d, &d->steps);
        if (!bit(d, &again)) slot = next(d, &slots);
        if (cell < first || cell >= end || slot < 0 || slot >= 8192 || (n && cell <= pairs[2 * n - 2])) { n = 0; break; }
        pairs[2 * n] = cell; pairs[2 * n++ + 1] = slot;
    }
    if (d->at < size) n = 0;
    free(d);
    return n ? n : -1;
}
