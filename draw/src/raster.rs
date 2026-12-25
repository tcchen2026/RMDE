// SPDX-License-Identifier: Apache-2.0
// Turns the icons' paths into coverage. `build.rs` includes this file and
// embeds the result. Integers only: every build must give the same table,
// because the host and the client compare its hash.

/// Coordinates are 1/256 of a design unit; an icon is 16 units square.
const UNIT: i64 = 256;
const GRID: i64 = 16;
/// Samples per pixel and axis.
const SUB: i64 = 8;

type Point = (i64, i64);

/// A path: subpaths as points. Commands are SVG's M L H V C Z, with
/// lowercase for relative ones, plus `O x y r` for a circle and
/// `R x y w h r` for a rounded rectangle.
fn flatten(path: &str) -> Vec<Vec<Point>> {
    let mut subpaths: Vec<Vec<Point>> = Vec::new();
    let mut numbers = Vec::new();
    let mut command = None;
    let run = |c: char, n: &[i64], subpaths: &mut Vec<Vec<Point>>| {
        let last = |s: &Vec<Vec<Point>>| *s.last().and_then(|p| p.last()).unwrap_or(&(0, 0));
        match c {
            'M' => subpaths.push(vec![(n[0], n[1])]),
            'O' => subpaths.push(ellipse(n[0], n[1], n[2])),
            'R' => subpaths.push(rounded(n[0], n[1], n[2], n[3], n[4])),
            'Z' | 'z' => {
                let first = subpaths.last().unwrap()[0];
                subpaths.last_mut().unwrap().push(first);
            }
            _ => {
                let (x, y) = last(subpaths);
                let (ox, oy) = if c.is_lowercase() { (x, y) } else { (0, 0) };
                let line = subpaths.last_mut().expect("a path starts with M");
                match c.to_ascii_uppercase() {
                    'L' => line.push((n[0] + ox, n[1] + oy)),
                    'H' => line.push((n[0] + ox, y)),
                    'V' => line.push((x, n[0] + oy)),
                    'C' => curve(line, (n[0] + ox, n[1] + oy), (n[2] + ox, n[3] + oy), (n[4] + ox, n[5] + oy)),
                    _ => panic!("unknown path command {c}"),
                }
            }
        }
    };
    let count = |c: char| match c.to_ascii_uppercase() {
        'M' | 'L' => 2,
        'H' | 'V' => 1,
        'O' => 3,
        'R' => 5,
        'C' => 6,
        _ => 0,
    };
    for token in path.split_whitespace() {
        let mut token = token;
        if token.starts_with(|c: char| c.is_ascii_alphabetic()) {
            let c = token.chars().next().unwrap();
            assert!(numbers.is_empty(), "short path command before {c} in {path}");
            command = Some(c);
            token = &token[1..];
            if count(c) == 0 {
                run(c, &[], &mut subpaths);
            }
        }
        if token.is_empty() {
            continue;
        }
        numbers.push(decimal(token));
        let c = command.expect("a command");
        if numbers.len() == count(c) {
            run(c, &numbers, &mut subpaths);
            numbers.clear();
        }
    }
    assert!(numbers.is_empty(), "trailing numbers in {path}");
    subpaths
}

/// "-1.25" as 1/256 units, without floating point.
fn decimal(text: &str) -> i64 {
    let (sign, digits) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let mut value = whole.parse::<i64>().unwrap_or(0) * UNIT;
    if !fraction.is_empty() {
        let scale = 10i64.pow(fraction.len() as u32);
        value += (fraction.parse::<i64>().unwrap() * UNIT + scale / 2) / scale;
    }
    sign * value
}

fn curve(line: &mut Vec<Point>, b: Point, c: Point, d: Point) {
    const STEPS: i64 = 12;
    let a = *line.last().unwrap();
    for t in 1..=STEPS {
        let u = STEPS - t;
        let mix = |a: i64, b: i64, c: i64, d: i64| {
            let sum = a * u * u * u + 3 * b * u * u * t + 3 * c * u * t * t + d * t * t * t;
            let whole = STEPS * STEPS * STEPS;
            (2 * sum + whole).div_euclid(2 * whole)
        };
        line.push((mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1)));
    }
}

/// The control distance that makes a cubic a quarter of a circle: 0.5523.
fn kappa(r: i64) -> i64 {
    (r * 5523 + 5000) / 10000
}

fn ellipse(x: i64, y: i64, r: i64) -> Vec<Point> {
    rounded(x - r, y - r, 2 * r, 2 * r, r)
}

fn rounded(x: i64, y: i64, w: i64, h: i64, r: i64) -> Vec<Point> {
    let (right, bottom, k) = (x + w, y + h, r - kappa(r));
    let mut p = vec![(x + r, y), (right - r, y)];
    curve(&mut p, (right - k, y), (right, y + k), (right, y + r));
    p.push((right, bottom - r));
    curve(&mut p, (right, bottom - k), (right - k, bottom), (right - r, bottom));
    p.push((x + r, bottom));
    curve(&mut p, (x + k, bottom), (x, bottom - k), (x, bottom - r));
    p.push((x, y + r));
    curve(&mut p, (x, y + k), (x + k, y), (x + r, y));
    p
}

/// Coverage from 0 to 15 of one path in a square of `size` pixels, filled
/// (even-odd) when `width` is zero, else stroked with round ends. `width`
/// is in 1/16 of a unit.
pub fn coverage(path: &str, width: i64, size: usize) -> Vec<u8> {
    // Both the path and the samples scale to one integer grid.
    let scale = 2 * SUB * size as i64;
    let sample = |k: i64| (2 * k + 1) * GRID * UNIT;
    let lines: Vec<Vec<Point>> = flatten(path).into_iter()
        .map(|line| line.into_iter().map(|(x, y)| (x * scale, y * scale)).collect()).collect();
    let radius = width * UNIT * scale / 32;
    let inside = |x: i64, y: i64| {
        if width > 0 {
            return lines.iter().any(|line| line.windows(2).any(|s| near(s[0], s[1], (x, y), radius)));
        }
        let mut odd = false;
        for line in &lines {
            for i in 0..line.len() {
                let (a, b) = (line[i], line[(i + 1) % line.len()]);
                if (a.1 > y) != (b.1 > y) {
                    // x of the crossing, compared without a division.
                    let left = i128::from(b.0 - a.0) * i128::from(y - a.1);
                    let right = i128::from(x - a.0) * i128::from(b.1 - a.1);
                    odd ^= if b.1 > a.1 { right < left } else { right > left };
                }
            }
        }
        odd
    };
    let size = size as i64;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SUB {
                for sx in 0..SUB {
                    hits += i64::from(inside(sample(px * SUB + sx), sample(py * SUB + sy)));
                }
            }
            out.push(((hits * 15 + SUB * SUB / 2) / (SUB * SUB)) as u8);
        }
    }
    out
}

/// Whether `p` lies within `radius` of the segment from `a` to `b`.
fn near(a: Point, b: Point, p: Point, radius: i64) -> bool {
    let wide = |v: i64| i128::from(v);
    let (dx, dy, px, py) = (wide(b.0 - a.0), wide(b.1 - a.1), wide(p.0 - a.0), wide(p.1 - a.1));
    let (length, along, r2) = (dx * dx + dy * dy, px * dx + py * dy, wide(radius) * wide(radius));
    if along <= 0 {
        px * px + py * py <= r2
    } else if along >= length {
        (px - dx) * (px - dx) + (py - dy) * (py - dy) <= r2
    } else {
        let cross = px * dy - py * dx;
        cross * cross <= r2 * length
    }
}
