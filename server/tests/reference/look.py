# SPDX-License-Identifier: Apache-2.0
"""The viewer's own drawing around the windows' pixels, written apart from
the client: the wallpaper, shadows, hairlines, frosted glass and round corners.

Pictures are integer arrays [y, x, BGR] of the whole desktop, and areas are
(left, top, right, bottom). ARCHITECTURE.md describes the look."""
import numpy as np

RADIUS = 10
DITHER = np.array([[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]])
# Centre and radius in 1/1024 of the desktop, strength of 256, colour.
GLOWS = [(870, 60, 760, 190, (178, 74, 96)), (140, 980, 800, 200, (140, 122, 18)),
         (560, 560, 620, 120, (150, 84, 36)), (1010, 1010, 480, 120, (120, 52, 80))]
# How far each layer reaches and falls, and its strength of 256.
SHADOWS = {True: [(8, 2, 44), (32, 14, 100)], False: [(8, 2, 40), (18, 6, 56)]}
HAIRLINE, HAIRLINE_STRENGTH = (150, 136, 128), 112


def meet(a, b):
    left, top, right, bottom = max(a[0], b[0]), max(a[1], b[1]), min(a[2], b[2]), min(a[3], b[3])
    return (left, top, right, bottom) if left < right and top < bottom else None


def smooth(cells, side, first, area):
    """The colours in 1/16 at the centres of squares of `side` pixels, straight lines between them, dithered."""
    left, top, right, bottom = area

    def between(points, start, count):
        steps = 2*points + 1 - side
        index = steps//(2*side) - start
        return np.clip(index, 0, count-1), np.clip(index+1, 0, count-1), steps % (2*side)
    x, y = np.arange(left, right), np.arange(top, bottom)
    a, b, part = between(y, first[1], cells.shape[0])
    rows = cells[a]*(2*side-part)[:, None, None] + cells[b]*part[:, None, None]
    a, b, part = between(x, first[0], cells.shape[1])
    sums = rows[:, a]*(2*side-part)[None, :, None] + rows[:, b]*part[None, :, None]
    # The weights add up to (2*side)**2, and a level is 16.
    whole = 16*(2*side)**2
    dither = (2*DITHER[y[:, None] % 4, x[None, :] % 4] + 1)*(whole//32)
    return np.clip((sums + dither[..., None])//whole, 0, 255)


def wallpaper(width, height):
    side = 32
    u = (2*np.arange(-(-width//side)) + 1)*(side//2)*1024//width
    v = (2*np.arange(-(-height//side)) + 1)*(side//2)*1024//height
    u, v = np.meshgrid(u.astype(np.int64), v.astype(np.int64))
    cells = np.stack([44 + 34*v//1024, 24 + 16*v//1024, 14 + 4*v//1024], axis=-1)*16
    for x, y, radius, strength, colour in GLOWS:
        near = np.maximum(65536 - ((u-x)**2 + (v-y)**2)*65536//radius**2, 0)
        weight = (near*near//65536)*strength//256
        cells += (np.array(colour)*16 - cells)*weight[..., None]//65536
    return smooth(cells, side, (0, 0), (0, 0, width, height))


def frost(picture, area, dark):
    """What lies under a glass surface: averages on 8-pixel squares, blurred and tinted."""
    left, top, right, bottom = area
    columns, rows = np.arange(left, right)//8 - left//8, np.arange(top, bottom)//8 - top//8
    sums = np.zeros((rows[-1]+1, columns[-1]+1, 3), np.int64)
    np.add.at(sums, (rows[:, None], columns[None, :]), picture[top:bottom, left:right])
    count = (np.bincount(rows)[:, None]*np.bincount(columns)[None, :])[..., None]
    cells = (sums*16 + count//2)//count
    for axis in (1, 0, 1, 0):
        length = cells.shape[axis]
        low, high = np.maximum(np.arange(length)-3, 0), np.minimum(np.arange(length)+4, length)
        shape = [1, 1, 1]
        shape[axis] = -1
        count = (high-low).reshape(shape)
        total = np.insert(cells.cumsum(axis=axis), 0, 0, axis=axis)
        cells = (total.take(high, axis=axis) - total.take(low, axis=axis) + count//2)//count
    luma = (cells @ np.array([19, 183, 54])//256)[..., None]
    surface, weight = ((36, 28, 22), 100 - luma*52//4096) if dark else ((251, 247, 243), 40 + luma*32//4096)
    surface = np.array(surface)*16
    vivid = luma + (cells-luma)*7//4
    return smooth(surface + (vivid-surface)*weight//256, 8, (left//8, top//8), area)


def corner(radius, x, y):
    """How much of 255 of the pixel at (x, y) from its corner a quarter disc covers, from 8x8 samples."""
    if x >= radius or y >= radius:
        return 255
    odd = 2*np.arange(8) + 1
    across, down = np.meshgrid((radius-x)*16 - odd, (radius-y)*16 - odd)
    return (int((across**2 + down**2 <= (radius*16)**2).sum())*255 + 32)//64


CORNERS = {radius: np.array([[corner(radius, x, y) for x in range(radius)] for y in range(radius)])
           for radius in (RADIUS, RADIUS+1)}


def cover(outline, grow, area):
    """How much of each pixel in `area` the round outline, grown by some pixels, covers."""
    left, top, right, bottom = outline
    radius = RADIUS+grow
    x, y = np.arange(area[0], area[2]), np.arange(area[1], area[3])
    x = np.minimum(x-left, right-1-x) + grow
    y = np.minimum(y-top, bottom-1-y) + grow
    near = CORNERS[radius][np.clip(y, 0, radius-1)[:, None], np.clip(x, 0, radius-1)[None, :]]
    inside = (x[None, :] >= 0) & (y[:, None] >= 0)
    flat = (x[None, :] >= radius) | (y[:, None] >= radius)
    return np.where(inside, np.where(flat, 255, near), 0)


def mix(old, new, amount):
    return (old*(255-amount) + new*amount + 127)//255


def edge(distance, reach):
    """How far of 256 the pixels are across an edge, from their centres, softly over `reach` either side."""
    t = np.clip(2*(distance+reach) + 1, 0, 4*reach).astype(np.int64)
    return (12*reach - 2*t)*t*t*256//(4*reach)**3


def surround(picture, outline, active):
    """The window's shadow and hairline, on what is below it but not under its middle."""
    height, width = picture.shape[:2]
    left, top, right, bottom = outline
    area = meet((left-32, top-18, right+32, bottom+46), (0, 0, width, height))
    if not area:
        return
    x, y = np.arange(area[0], area[2]), np.arange(area[1], area[3])
    clear = np.full((len(y), len(x)), 256, np.int64)
    for reach, fall, strength in SHADOWS[active]:
        across = edge(x-left, reach) - edge(x-right, reach)
        down = edge(y-fall-top, reach) - edge(y-fall-bottom, reach)
        clear -= clear*(across[None, :]*down[:, None]*strength//65536)//256
    old = picture[area[1]:area[3], area[0]:area[2]]
    new = (old*clear[..., None] + 128)//256
    line = cover(outline, 1, area) - cover(outline, 0, area)
    new = mix(new, np.array(HAIRLINE), (line*HAIRLINE_STRENGTH//255)[..., None])
    in_x, in_y = (left <= x) & (x < right), (top <= y) & (y < bottom)
    mid_x, mid_y = (left+RADIUS <= x) & (x < right-RADIUS), (top+RADIUS <= y) & (y < bottom-RADIUS)
    under = in_x[None, :] & mid_y[:, None] | mid_x[None, :] & in_y[:, None]
    picture[area[1]:area[3], area[0]:area[2]] = np.where(under[..., None], old, new)


def paint(picture, window, chrome):
    """One window over the picture. `chrome` is (outline, active, lowest) if it floats."""
    height, width = picture.shape[:2]
    if chrome and chrome[2]:
        surround(picture, *chrome[:2])
    bounds = window['x'], window['y'], window['x']+window['w'], window['y']+window['h']
    area = meet(bounds, (0, 0, width, height))
    if not area:
        return
    left, top, right, bottom = area
    below = picture[top:bottom, left:right].copy()
    under = frost(picture, area, window['glass'] == 'dark') if window['glass'] else below
    pixels = np.frombuffer(window['bgra'], np.uint8).reshape(window['h'], window['w'], 4).astype(np.int64)
    pixels = pixels[top-bounds[1]:bottom-bounds[1], left-bounds[0]:right-bounds[0]]
    if window['alpha']:
        shown = np.minimum(pixels[..., :3] + (under*(255-pixels[..., 3:]) + 127)//255, 255)
    else:
        shown = pixels[..., :3]
    if chrome:
        shown = mix(below, shown, cover(chrome[0], 0, area)[..., None])
    picture[top:bottom, left:right] = shown


def compose(width, height, layers):
    """The desktop as BGRA bytes; `layers` are (window, chrome) from the bottom up."""
    picture = wallpaper(width, height)
    for window, chrome in layers:
        paint(picture, window, chrome)
    out = np.full((height, width, 4), 255, np.uint8)
    out[..., :3] = picture
    return bytearray(out.tobytes())
