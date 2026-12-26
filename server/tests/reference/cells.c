/* SPDX-License-Identifier: Apache-2.0 */
/* Decodes WINDOW_TILE encodings 8 to 10, written from
 * docs/WINDOW_PROTOCOL.md alone so that it checks the product's coder. */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct { int p, n; } Bit;
typedef struct { Bit back, length[16], low[16]; int last; } Steps;
typedef struct { uint32_t number; int dx, dy, row; } Move; /* an odd number leads to `old` */
typedef struct { uint32_t value; int tag, trust; } Slot;
typedef struct { int known, trust; uint32_t value; } Guess;
typedef struct { uint32_t w, n, nw, ne, low, mid, wide; int flat, two; } Near;
typedef struct { int x, y, old; } Start;

/* What a packet leaves in its slot. */
typedef struct {
    int size, color, colors[64];
    uint32_t known[64][2];
    Slot *patterns;
    Steps steps;
    Bit more, is_picture[2], same[3][16], same_beside[3][64], kept[16], kept_beside[64],
        kind[24], ahead[512], row[64][24], age[42][24], first[648], second[2048], third[2048], fourth[2048],
        later[4][6][8][4], start[2], far[16], far_low[16][5], near[5][4][2], is_known[8], green[1024], before[64],
        channel[5][3][64], gradient[4][3][9][8], off[8][4][3][8][8], rest[3][32], like, opacity[256];
    int32_t WP[3][4], WF[6][2][4], WG[6][4], WS[3][8][2];
} State;

typedef struct { State *slots[7]; } Viewer;

typedef struct {
    const uint8_t *in; size_t size, at; uint32_t code, range;
    int width, height, cols, color, alpha;
    uint32_t *old, *now;
    State *s;
    Slot changes[1024];
    Start *starts; size_t count, room;
    Move *above, turn, edge[32];
    int *foretold, *wrong, (*o)[3], state[32], last, picture;
    unsigned m;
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
static int hold(int v, int low, int high) { return v < low ? low : v > high ? high : v; }
static int least(int a, int b) { return a < b ? a : b; }
static int64_t down(int64_t v, int bits) { return v >= 0 ? v >> bits : -((-v + ((int64_t)1 << bits) - 1) >> bits); }
static uint32_t odds(const Bit *a) { return hold(a->p + 32768, 32, 65503); }
static void learn(Bit *a, int bit) {
    a->p += down((int64_t)((bit ? 32767 : -32768) - a->p) * (131072 / (2 * a->n + 3)), 16);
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
static int squash(int x) {
    static const int L[] = {32768, 40793, 47911, 53581, 57724, 60565, 62428, 63615, 64357, 64816, 65097, 65269, 65374, 65438, 65476, 65500, 65514};
    if (x < 0) return 65536 - squash(-x);
    return L[x >> 7] + ((L[(x >> 7) + 1] - L[x >> 7]) * (x & 127) >> 7);
}
static int evidence(const Bit *a) {
    static int table[4096], ready;
    if (!ready) for (int i = 0, x = -2047; i < 4096; i++) {
        while (x < 2047 && squash(x) >> 4 < i) x++;
        table[i] = x;
    }
    ready = 1;
    return table[(a->p + 32768) >> 4];
}
static int blend(Decoder *d, Bit *const *contexts, int32_t *W, int n, int s) {
    int64_t sum = 0;
    int e[4];
    for (int i = 0; i < n; i++) sum += (int64_t)(e[i] = evidence(contexts[i])) * W[i];
    sum = down(sum, 16);
    int o = squash(sum < -2047 ? -2047 : sum > 2047 ? 2047 : (int)sum), v = decode(d, hold(o, 32, 65503));
    for (int i = 0; i < n; i++) W[i] += down((int64_t)e[i] * (65536 * v - o) + (1 << (s - 1)), s);
    for (int i = 0; i < n; i++) learn(contexts[i], v);
    return v;
}
static int next(Decoder *d, Steps *s) {
    int back = bit(d, &s->back), n = 0, size = 1;
    while (n < 16 && bit(d, &s->length[n])) n++;
    for (int i = n - 1; i >= 0; i--) size = size << 1 | bit(d, &s->low[i]);
    return s->last += back ? -size : size;
}
static void start(Decoder *d, const uint8_t *in, size_t size) {
    d->in = in; d->size = size; d->range = 0xFFFFFFFF;
    for (; d->at < 4; d->at++) d->code = d->code << 8 | (d->at < size ? in[d->at] : 0);
}

static Guess look(const Slot *slots, int bits, uint32_t hash) {
    const Slot *s = &slots[hash >> (32 - bits)];
    Guess none = {0}, some = {1, s->trust, s->value};
    return s->trust && s->tag == (int)(hash >> 3 & 31) ? some : none;
}
static void store(Slot *slots, int bits, uint32_t hash, uint32_t value) {
    Slot *s = &slots[hash >> (32 - bits)];
    int tag = hash >> 3 & 31;
    if (s->trust && s->tag == tag && s->value == value) { if (s->trust < 7) s->trust++; }
    else if (s->trust >= 3 && s->tag == tag) s->trust /= 2;
    else if (s->trust >= 2 && s->tag != tag) s->trust--;
    else { s->value = value; s->tag = tag; s->trust = 1; }
}
static Guess pattern(const Decoder *d, uint32_t hash) { return look(d->s->patterns, d->s->size, hash); }

static uint32_t get(const Decoder *d, const uint32_t *picture, int x, int y) {
    return x < 0 || x >= d->width || y < 0 || y >= d->height ? 0 : picture[(size_t)y * d->width + x];
}
static uint32_t rotl(uint32_t v, int n) { return v << n | v >> (32 - n); }
static uint32_t part(uint32_t a, uint32_t b, uint32_t c, uint32_t k) { return (a ^ rotl(b, 11) ^ rotl(c, 22)) * k; }
static uint32_t finish(uint32_t h) { return (h ^ h >> 15) * 0x2C1B3C6D; }
static uint32_t mix(uint32_t a, uint32_t b) { return (rotl(a, 13) ^ b) * 0x9E3779B1; }

static Near around(const Decoder *d, int x, int y) {
#define P(dx, dy) get(d, d->now, x + (dx), y + (dy))
    uint32_t w = P(-1, 0), ww = P(-2, 0), other = w, A = 0, F = 0;
    Near a = {.w = w, .n = P(0, -1), .nw = P(-1, -1), .ne = P(1, -1), .two = 1};
    uint32_t first[4] = {ww, a.n, a.nw, a.ne};
    for (int i = 0; i < 4 && other == w; i++) other = first[i];
    a.flat = other == w;
    if (a.flat) return a;
    uint32_t l = part(w, ww, 0, 0x9E3779B1) + part(a.n, a.nw, a.ne, 0x85EBCA77);
    a.low = finish(l);
    uint32_t more[9] = {a.n, a.nw, a.ne, P(-3, 0), P(2, -1), P(-2, -1), P(0, -2), P(1, -2), P(-1, -2)};
    for (int i = 0; i < 9; i++) if (more[i] != w && more[i] != other) a.two = 0;
    if (!a.two) {
        a.wide = finish(l + part(more[3], more[4], more[5], 0xC2B2AE3D) + part(more[6], more[7], more[8], 0x27D4EB2F));
        return a;
    }
    static const int from[] = {-5, -4, -3, -2, -1, 0}, to[] = {-1, 5, 4, 3, 2, 1};
    int n = 0;
    for (int j = 0; j < 6; j++) {
        if (j == 4) n = 0;
        for (int dx = from[j]; dx <= to[j]; dx++) *(j < 4 ? &A : &F) |= (uint32_t)(P(dx, -j) != P(dx - 1, -j)) << n++;
    }
    for (int j = 1; j <= 5; j++) F |= (uint32_t)(P(0, -j) == w) << n++;
    a.wide = finish(part(w, other, F, 0xC2B2AE3D) + A * 0x27D4EB2F);
    a.mid = finish(part(w, other, F & 0x1C0, 0x165667B1) + (A & 0x61E1F9E) * 0xD6E8FEB9);
    return a;
#undef P
}

static int remember(Decoder *d, const Near *a, uint32_t v, int x, int y, int old) {
    if (a->flat) {
        if (v == a->w) return 0;
        if (d->count == d->room) {
            d->room = d->room ? 2 * d->room : 1024;
            d->starts = realloc(d->starts, d->room * sizeof *d->starts);
            if (!d->starts) return -1;
        }
        d->starts[d->count++] = (Start){x, y, old};
        return 0;
    }
    if (v >> 16) return 0;
    Guess wide = pattern(d, a->wide), low = pattern(d, a->low), narrow = low;
    if (wide.known && wide.value == v && wide.trust == 7) return 0;
#define SURE(g) ((g).known && (g).value == v && (g).trust >= 2)
    if (a->two) narrow = pattern(d, a->mid);
    store(d->s->patterns, d->s->size, a->low, v);
    if (a->two) {
        if (!wide.known && !narrow.known && SURE(low)) return 0;
        store(d->s->patterns, d->s->size, a->mid, v);
    }
    if (wide.known || !SURE(narrow)) store(d->s->patterns, d->s->size, a->wide, v);
    return 0;
}

static void split(const Decoder *d, uint32_t v, int c[3]) {
    c[0] = d->color == 2 ? v >> 5 & 63 : v >> 2 & 7;
    c[1] = d->color == 2 ? v >> 11 & 31 : v >> 5 & 7;
    c[2] = d->color == 2 ? v & 31 : v & 3;
}
static int width_of(const Decoder *d, int c) { return d->color == 2 ? c ? 5 : 6 : c == 2 ? 2 : 3; }
static int green_of(const Decoder *d, uint32_t v) { int c[3]; split(d, v, c); return c[0]; }
static void use(Decoder *d, uint32_t v) {
    int g = green_of(d, v);
    uint32_t *known = d->s->known[g];
    if (d->s->colors[g] && known[0] == v) return;
    known[1] = known[0]; known[0] = v;
    if (d->s->colors[g] < 2) d->s->colors[g]++;
}
static int study(Decoder *d, int x0, int y, int w, int old) {
    for (int from = 0; from < w; from += 16) {
        int n = least(16, w - from), x = x0 + from, blank = 1;
        uint32_t first = get(d, d->now, x, y);
        for (int i = -2; i < n; i++) blank &= get(d, d->now, x + i, y) == first;
        for (int i = -1; i <= n; i++) blank &= get(d, d->now, x + i, y - 1) == first;
        for (int i = 0; i < n && !blank; i++) {
            Near a = around(d, x + i, y);
            uint32_t v = get(d, d->now, x + i, y);
            if (remember(d, &a, v, x + i, y, old)) return -1;
            if (v != a.w && v != a.n && v != a.nw && v != a.ne) use(d, v);
        }
    }
    return 0;
}

static uint32_t follow(const Decoder *d, int x, int y, Move m) { return get(d, m.number & 1 ? d->old : d->now, x + m.dx, y + m.dy); }
static uint32_t join(Decoder *d, const int c[3], uint32_t w) {
    uint32_t v = d->color == 2 ? c[1] << 11 | c[0] << 5 | c[2] : c[1] << 5 | c[0] << 2 | c[2];
    if (!d->alpha) return v;
    return v | (bit(d, &d->s->like) ? w >> 16 : (uint32_t)tree(d, d->s->opacity, 8)) << 16;
}
static int smooth(int w, int n, int nw) { return hold(w + n - nw, least(w, n), w > n ? w : n); }
static int class_of(int v, const int *steps, int n) { int i = 0; while (i < n && v > steps[i]) i++; return i; }

static uint32_t known_color(Decoder *d, const Near *a) {
    int bits = width_of(d, 0), node = 1, s = smooth(green_of(d, a->w), green_of(d, a->n), green_of(d, a->nw));
    uint32_t q[4] = {1, mix(2, a->w), mix(mix(mix(mix(4, a->w), a->n), a->nw), a->ne), mix(11, s)};
    for (int i = 0; i < bits; i++) {
        Bit *c[4];
        for (int j = 0; j < 4; j++) c[j] = &d->s->green[mix(q[j], node) >> 22];
        node = 2 * node + blend(d, c, d->s->WG[i], 4, 15);
    }
    int level = node - (1 << bits), earlier = d->s->colors[level] == 2 && bit(d, &d->s->before[level]);
    return d->s->known[level][earlier];
}
static uint32_t surprise(Decoder *d, const Near *a) {
    static const int steps[] = {0, 2, 5, 11};
    int w[3], n[3], nw[3], out[3], half = 0;
    split(d, a->w, w); split(d, a->n, n); split(d, a->nw, nw);
    int D = class_of(abs(w[0] - nw[0]) + abs(n[0] - nw[0]), steps, 4);
    for (int c = 0; c < 3; c++) {
        int bits = width_of(d, c), top = (1 << bits) - 1;
        int likely = hold(smooth(w[c], n[c], nw[c]) + half, 0, top), v = tree(d, d->s->channel[D][c], bits);
        int off = v & 1 ? -(v + 1) / 2 : v / 2;
        out[c] = (likely + off) & top;
        if (!c) half = down(off, 1);
    }
    return join(d, out, a->w);
}
static uint32_t shade(Decoder *d, int x, int y, int corner[3]) {
    static const int sums[] = {1, 6, 20}, offs[] = {4, 8, 12, 17, 24, 34, 52};
    int w[3], n[3], nw[3], ne[3], ww[3], nn[3], out[3], half = 0, E = 0;
    uint32_t left = get(d, d->now, x - 1, y);
    split(d, left, w); split(d, get(d, d->now, x, y - 1), n); split(d, get(d, d->now, x - 1, y - 1), nw);
    split(d, get(d, d->now, x + 1, y - 1), ne); split(d, get(d, d->now, x - 2, y), ww); split(d, get(d, d->now, x, y - 2), nn);
    int D = class_of(abs(w[0] - nw[0]) + abs(n[0] - nw[0]) + abs(n[0] - ne[0]) + abs(w[0] - ww[0]) + abs(n[0] - nn[0]), sums, 3);
    for (int c = 0; c < 3; c++) {
        int bits = width_of(d, c), top = (1 << bits) - 1, most = 1 << (bits - 1), off = 0;
        int guess = hold(4 * smooth(w[c], n[c], nw[c]) + 2 * w[c] + 2 * n[c] + ne[c] - nw[c] + half, 0, 8 * top);
        int likely = (guess + 4) >> 3, z = guess - 8 * likely;
        int side = 3 * (w[c] > likely ? 2 : w[c] < likely) + (n[c] > likely ? 2 : n[c] < likely);
        int (*o)[3] = d->o + 1 + x; /* column -1 is there too */
        int V = class_of(o[-1][c] + o[0][c] + ((o[1][c] + corner[c]) >> 1), offs, 7);
        Bit *g = d->s->gradient[D][c][side], *h = d->s->off[V][E][c][z + 4];
#define BIT(i) blend(d, (Bit *[]){&g[i], &h[i]}, d->s->WS[c][i], 2, 16)
        if (!BIT(0)) {
            int less = BIT(1), size = 1;
            while (size < 7 && BIT(1 + size)) size++;
            if (size == 7) size += tree(d, d->s->rest[c], 5);
            off = less ? -least(size, most) : least(size, most - 1);
        }
        out[c] = (likely + off) & top;
        corner[c] = o[0][c];
        o[0][c] = least(abs(8 * out[c] - guess), 255);
        if (!c) half = down(8 * out[c] - guess, 1);
        E = off == 0 ? 0 : off == 1 ? 1 : off == -1 ? 2 : 3;
    }
    return join(d, out, left);
}

typedef struct { uint32_t values[12]; int n; } Tried;
static int has(const Tried *t, uint32_t v) { for (int i = 0; i < t->n; i++) if (t->values[i] == v) return 1; return 0; }
static int agree(Guess g, uint32_t v) { return !g.known ? 0 : g.value == v ? 2 : 1; }
static uint32_t H(uint32_t h, uint32_t i) { return (h + i) * 0x9E3779B1u >> 21; }

/* Decodes the pixel in column x and row y, and the move that it leaves. */
static uint32_t pixel(Decoder *d, int x, int y, int learned, const Near *a, Move *left, uint32_t *number) {
    static const Move none;
    State *s = d->s;
    uint32_t before = get(d, d->old, x, y);
    Move other = none, moved = d->turn.number > d->above[x].number ? d->turn : d->above[x];
    for (int k = 1; k <= 6 && x + k < d->width; k++) if (d->above[x + k].number > other.number) other = d->above[x + k];
    if (!moved.number) moved = other.number ? other : x ? d->above[x - 1] : none;
    *number = moved.number;
    *left = none;
    Guess g[6] = {{0}};
    if (moved.number) g[0] = (Guess){1, 0, follow(d, x, y, moved)};
    if (other.number > moved.number) g[1] = (Guess){1, 0, follow(d, x, y, other)};
    if (a->flat) g[2] = (Guess){1, 7, a->w};
    else {
        g[2] = pattern(d, a->wide);
        if (a->two) g[4] = pattern(d, a->mid);
        g[5] = pattern(d, a->low);
    }
    if (learned) {
        g[3] = look(d->changes, 10, before * 0x9E3779B1u);
        if (!g[3].known) g[3] = (Guess){1, 0, before};
    }
    Tried tried = {.n = 0};
    int k = 0;
    while (k < 6 && !g[k].known) k++;
    if (k < 6) {
        uint32_t v = g[k].value;
        Guess t = {0};
        for (int j = 2; j < 6; j++) if (j != 3 && j > k && g[j].known) { t = g[j]; break; }
        int A = k ? 0 : agree(g[1], v), B = agree(t, v), C = k == 3 ? 0 : agree(g[3], v), T = k < 2 ? t.trust : g[k].trust;
        int E = (v == a->w) + (a->flat ? 4 : 2 * (v == a->n)), R = T == 0 ? 0 : T <= 3 ? 1 : 2, m0 = d->m & 1;
        int n = ((((3 * k + A) * 3 + C) * 3 + B) * 8 + T) * 6 + E, u = d->wrong[x], next_wrong = x + 1 < d->width ? d->wrong[x + 1] : 0;
        Bit *contexts[4] = {
            &s->first[(((3 * k + A) * 3 + B) * 3 + R) * 4 + 2 * m0 + u],
            &s->second[H(0x5000, 8 * n + 4 * m0 + 2 * u + next_wrong)],
            &s->third[a->flat ? H(a->w, 0x1000 + n) : H(a->wide, k)],
            &s->fourth[a->flat ? H(a->w ^ v << 8, 0x2000 + 4 * (d->m & 15) + 2 * u + next_wrong) : H(a->low, (3 * k + A) * 3 + B)],
        };
        int hit = blend(d, contexts, s->WF[k][a->flat], 4, 16);
        d->m = d->m << 1 | !hit;
        d->wrong[x] = !hit;
        if (hit) { if (k == 0) *left = moved; return v; }
        tried.values[tried.n++] = v;
        for (k++; k < 6; k++) {
            if (!g[k].known || has(&tried, g[k].value)) continue;
            if (bit(d, &s->later[least(tried.n, 3)][k][g[k].trust][d->m >> 1 & 3])) { if (k == 1) *left = other; return g[k].value; }
            tried.values[tried.n++] = g[k].value;
        }
    }
    if (a->flat && has(&tried, a->w) && d->count && bit(d, &s->start[moved.number > 0])) {
        int n = tree(d, s->far, 4), v = 1;
        for (int j = 0; j < n; j++) v = v << 1 | bit(d, &s->far_low[n][j == 0 ? 0 : j == 1 ? 2 + (v & 1) : 4]);
        Start from = d->starts[(size_t)v - 1 < d->count ? d->count - v : 0];
        *left = (Move){2 * d->count + from.old, from.x - x, from.y - y, y};
        return follow(d, x, y, *left);
    }
    uint32_t close[5] = {before, a->w, a->n, a->ne, a->nw};
    for (int j = learned ? 0 : 1; j < 5; j++) {
        if (has(&tried, close[j])) continue;
        if (bit(d, &s->near[j][d->m >> 1 & 3][a->flat])) return close[j];
        tried.values[tried.n++] = close[j];
    }
    uint32_t v = bit(d, &s->is_known[d->m >> 1 & 7]) ? known_color(d, a) : surprise(d, a);
    use(d, v);
    return v;
}

static int write_cell(Decoder *d, int cell, int learned) {
    State *s = d->s;
    int left = cell % d->cols * 64, top = cell / d->cols * 32, w = least(64, d->width - left), h = least(32, d->height - top);
    int beside = left && d->last + 1 == cell, before = 0;
    uint32_t blank_row[64] = {0};
    d->last = cell;
    d->picture = bit(d, &s->is_picture[d->picture]);
    for (int j = 0; j < h; j++) {
        int y = top + j;
        size_t bytes = w * sizeof(uint32_t);
        uint32_t *row = d->now + (size_t)y * d->width + left, *above = y ? row - d->width : blank_row, *old = d->old + (size_t)y * d->width + left;
        int K = !learned ? 0 : memcmp(old, above, bytes) ? 1 : 2, S = 4 * before + (beside ? d->state[j] : 3), state = 0;
        d->turn = beside ? d->edge[j] : (Move){0};
        if (both(d, &s->same[K][before], &s->same_beside[K][S])) { memcpy(row, above, bytes); state = 2; }
        else if (K == 1 && both(d, &s->kept[before], &s->kept_beside[S])) { memcpy(row, old, bytes); state = 1; }
        else if (d->picture) {
            int corner[3] = {0};
            for (int x = 0; x < w; x++) row[x] = shade(d, left + x, y, corner);
            if (study(d, left, y, w, 0)) return -1;
        } else for (int from = 0; from < w; from += 16) {
            int n = least(16, w - from), moves = 0, x0 = left + from, group = x0 / 16, blank = 1;
            uint32_t guess[16] = {0}, q = 0, ground = get(d, d->now, x0 - 1, y);
            for (int i = 0; i < n; i++) {
                Move m = d->turn.number > d->above[x0 + i].number ? d->turn : d->above[x0 + i];
                guess[i] = m.number ? follow(d, x0 + i, y, m) : above[from + i];
                moves += m.number > 0;
                blank &= guess[i] == ground;
            }
            for (int i = 0; i < 16; i += 4) q = (rotl(q, 5) ^ guess[i] ^ rotl(guess[i + 1], 7) ^ rotl(guess[i + 2], 13) ^ rotl(guess[i + 3], 22)) * 0x9E3779B1;
            int M = (moves > 0) + (moves == n), L = d->foretold[group] + 2 * d->foretold[group ? group - 1 : 0], k = 4 * (2 * M + blank) + L;
            Move middle = d->turn.number > d->above[x0 + n / 2].number ? d->turn : d->above[x0 + n / 2];
            int Y = middle.number ? hold(y - middle.row, 0, 40) : 41;
            Bit *contexts[4] = {&s->kind[k], &s->ahead[q >> 23], &s->row[S][k], &s->age[Y][k]};
            d->foretold[group] = blend(d, contexts, s->WP[M], 4, 15);
            if (d->foretold[group]) {
                memcpy(row + from, guess, n * sizeof *row);
                for (int i = 0; i < n; i++) if (d->turn.number > d->above[x0 + i].number) d->above[x0 + i] = d->turn;
                memset(d->wrong + x0, 0, n * sizeof *d->wrong);
                continue;
            }
            for (int x = x0; x < x0 + n; x++) {
                Near a = around(d, x, y);
                Move used; uint32_t number;
                uint32_t v = pixel(d, x, y, learned, &a, &used, &number);
                row[x - left] = v;
                d->above[x] = used;
                if (d->turn.number || used.number > number) d->turn = used;
                if (remember(d, &a, v, x, y, 0)) return -1;
                if (learned) store(d->changes, 10, old[x - left] * 0x9E3779B1u, v);
            }
        }
        if (state) memset(d->wrong + left, 0, w * sizeof *d->wrong);
        d->state[j] = state;
        d->edge[j] = d->above[left + w - 1];
        before = (before << 2 & 15) | state;
    }
    return 0;
}

static void drop(State *s) { if (s) free(s->patterns); free(s); }
static State *fresh(int size, int color) {
    State *s = calloc(1, sizeof *s);
    if (!s) return 0;
    s->size = size; s->color = color; s->patterns = calloc((size_t)1 << size, sizeof(Slot));
    for (int i = 0; i < 12; i++) s->WP[i / 4][i % 4] = 20000;
    for (int i = 0; i < 48; i++) s->WF[i / 8][i / 4 % 2][i % 4] = 23000;
    for (int i = 0; i < 24; i++) s->WG[i / 4][i % 4] = 30000;
    for (int i = 0; i < 48; i++) s->WS[i / 16][i / 2 % 8][i % 2] = 36000;
    if (!s->patterns) { free(s); return 0; }
    return s;
}

Viewer *rd_viewer(void) { return calloc(1, sizeof(Viewer)); }
void rd_viewer_free(Viewer *viewer) {
    for (int i = 0; viewer && i < 7; i++) drop(viewer->slots[i]);
    free(viewer);
}

/* `raw` has the window's canonical bytes and `valid` a flag for each of its
 * cells. Only a whole valid packet changes them. Sets `changed` for the cells
 * it wrote and returns how many, or -1. */
int rd_cells(Viewer *viewer, const uint8_t *in, size_t size, int width, int height, int y, int h, int color, int alpha,
             uint8_t *raw, uint8_t *valid, uint8_t *changed) {
    int step = color + alpha, cols = (width + 63) / 64, first = y / 32 * cols, rows = (h + 31) / 32, total = cols * rows, done = -1;
    if (size < 2 || y + h > height) return -1;
    int head = in[0] << 8 | in[1], count = (head & 255) + 1, bits = 11 + (head >> 8 & 7), slot = head >> 13;
    State *s = slot < 7 ? viewer->slots[slot] : 0;
    if (slot < 7) viewer->slots[slot] = 0;
    if (!(head >> 11 & 1)) { drop(s); s = fresh(bits, color); }
    Decoder *d = calloc(1, sizeof *d);
    uint8_t *learned = calloc(total, 1), *written = calloc(total, 1);
    if (!s || s->size != bits || s->color != color || !d || !learned || !written) goto end;
    d->s = s;
    start(d, in + 2, size - 2);
    d->width = width; d->height = h; d->cols = cols; d->color = color; d->alpha = alpha; d->last = -2;
    d->old = calloc((size_t)width * h, sizeof *d->old);
    d->now = calloc((size_t)width * h, sizeof *d->now);
    d->above = calloc(width, sizeof *d->above);
    d->wrong = calloc(width, sizeof *d->wrong);
    d->o = calloc(width + 2, sizeof *d->o);
    d->foretold = calloc(width / 16 + 1, sizeof *d->foretold);
    if (!d->old || !d->now || !d->above || !d->wrong || !d->o || !d->foretold) goto end;

    s->steps.last = -1;
    for (int n = 0; n < 1024 && bit(d, &s->more); n++) {
        int cell = next(d, &s->steps), here = cell - first;
        if (here < 0 || here >= total || learned[here] || !valid[cell]) goto end;
        learned[here] = 1;
        int left = here % cols * 64, top = here / cols * 32, w = least(64, width - left), rows_here = least(32, h - top);
        for (int j = top; j < top + rows_here; j++) for (int x = left; x < left + w; x++) {
            const uint8_t *p = raw + ((size_t)(y + j) * width + x) * step;
            d->old[(size_t)j * width + x] = d->now[(size_t)j * width + x] =
                p[0] | (color == 2 ? p[1] << 8 : 0) | (alpha ? (uint32_t)(255 - p[color]) << 16 : 0);
        }
        for (int j = top; j < top + rows_here; j++) {
            if (head >> 12 & 1) { if (study(d, left, j, w, 1)) goto end; }
            else for (int x = left; x < left + w; x++) {
                Near a = around(d, x, j);
                if (a.flat && remember(d, &a, get(d, d->now, x, j), x, j, 1)) goto end;
            }
        }
    }
    s->steps.last = -1;
    for (int n = 0; n < count; n++) {
        int here = next(d, &s->steps) - first;
        if (here < 0 || here >= total || written[here]) goto end;
        written[here] = 1;
        if (write_cell(d, here, learned[here])) goto end;
    }
    if (d->at < d->size) goto end;
    done = count;
    if (slot < 7) { viewer->slots[slot] = s; s = 0; }
    for (int here = 0; here < total; here++) {
        if (!written[here]) continue;
        int left = here % cols * 64, top = here / cols * 32, w = least(64, width - left), rows_here = least(32, h - top);
        for (int j = top; j < top + rows_here; j++) for (int x = left; x < left + w; x++) {
            uint32_t v = d->now[(size_t)j * width + x];
            uint8_t *p = raw + ((size_t)(y + j) * width + x) * step;
            *p++ = v;
            if (color == 2) *p++ = v >> 8;
            if (alpha) *p = 255 - (v >> 16);
        }
        valid[first + here] = changed[first + here] = 1;
    }
end:
    if (d) { free(d->old); free(d->now); free(d->above); free(d->wrong); free(d->o); free(d->foretold); free(d->starts); }
    drop(s); free(d); free(learned); free(written);
    return done;
}

/* Lists the cells from `first` to before `end` that encodings 9 and 10 name,
 * each followed by its slot. Returns how many, or -1. */
int rd_slots(const uint8_t *in, size_t size, int first, int end, int pairs[2048]) {
    Decoder *d = calloc(1, sizeof *d);
    if (!d) return -1;
    start(d, in, size);
    Steps cells = {.last = -1}, slots = {.last = -1};
    Bit more = {0}, again = {0};
    int n = 0, slot = -1;
    while (n < 1024 && bit(d, &more)) {
        int cell = next(d, &cells);
        if (!bit(d, &again)) slot = next(d, &slots);
        if (cell < first || cell >= end || slot < 0 || slot >= 8192 || (n && cell <= pairs[2 * n - 2])) { n = 0; break; }
        pairs[2 * n] = cell; pairs[2 * n++ + 1] = slot;
    }
    if (d->at < size) n = 0;
    free(d);
    return n ? n : -1;
}
