//! Vector icons and M3 Expressive shapes (cookie / scallop), drawn with GPUI paths.
use std::f32::consts::TAU;

use gpui::{
    Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Styled, Window, canvas, fill, point,
    px, size,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Folder,
    Note,
    Album,
    Person,
    Volume,
    Search,
    Download,
    Check,
    Settings,
    Lyrics,
    Back,
}

pub fn icon(kind: Icon, color: Hsla, size_px: f32) -> impl IntoElement {
    canvas(|_, _, _| (), move |b, _, window, _| paint_icon(window, b, kind, color))
        .size(px(size_px))
        .flex_none()
}

/// A cookie/scallop shape filling its bounds. `lobes` = number of bumps.
pub fn cookie(color: Hsla, lobes: u32, depth: f32, rotation: f32) -> impl IntoElement + Styled {
    canvas(|_, _, _| (), move |b, _, window, _| {
        let w = f32::from(b.size.width).min(f32::from(b.size.height));
        paint_cookie(window, b.center(), w / 2.0, lobes, depth, rotation, color);
    })
}

pub fn paint_cookie(
    window: &mut Window,
    center: Point<Pixels>,
    radius: f32,
    lobes: u32,
    depth: f32,
    rotation: f32,
    color: Hsla,
) {
    let mut b = PathBuilder::fill();
    let steps = 160;
    for i in 0..=steps {
        let t = i as f32 / steps as f32 * TAU;
        let wobble = 0.5 + 0.5 * (lobes as f32 * t).cos();
        let r = radius * (1.0 - depth + depth * wobble);
        let a = t + rotation;
        let p = point(center.x + px(r * a.cos()), center.y + px(r * a.sin()));
        if i == 0 { b.move_to(p) } else { b.line_to(p) }
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

pub fn paint_circle(window: &mut Window, c: Point<Pixels>, r: f32, color: Hsla) {
    let mut b = PathBuilder::fill();
    let r = px(r);
    b.move_to(point(c.x + r, c.y));
    b.arc_to(point(r, r), px(0.), false, false, point(c.x - r, c.y));
    b.arc_to(point(r, r), px(0.), false, false, point(c.x + r, c.y));
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

/// Arc stroke from `start` sweeping `sweep` radians (clockwise), for progress rings.
pub fn paint_arc(window: &mut Window, c: Point<Pixels>, r: f32, width: f32, start: f32, sweep: f32, color: Hsla) {
    if sweep.abs() < 0.001 {
        return;
    }
    let steps = ((sweep.abs() / TAU) * 96.0).ceil().max(2.0) as usize;
    let mut b = PathBuilder::stroke(px(width));
    for i in 0..=steps {
        let a = start + sweep * i as f32 / steps as f32;
        let pt = point(c.x + px(r * a.cos()), c.y + px(r * a.sin()));
        if i == 0 { b.move_to(pt) } else { b.line_to(pt) }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

/// M3 Expressive loading indicator: a blob that morphs between scalloped shapes
/// while rotating. `t` is seconds.
pub fn paint_loader(window: &mut Window, center: Point<Pixels>, radius: f32, t: f32, color: Hsla) {
    const SHAPES: [(f32, f32); 4] = [(4.0, 0.16), (7.0, 0.10), (5.0, 0.14), (9.0, 0.08)];
    let phase = t * 1.4;
    let i = phase.floor() as usize;
    let f = phase.fract();
    let f = f * f * (3.0 - 2.0 * f); // smoothstep between shapes
    let (la, da) = SHAPES[i % SHAPES.len()];
    let (lb, db) = SHAPES[(i + 1) % SHAPES.len()];
    let rot = t * 2.2;
    let mut b = PathBuilder::fill();
    let steps = 120;
    for k in 0..=steps {
        let a = k as f32 / steps as f32 * TAU;
        let ra = 1.0 - da + da * (0.5 + 0.5 * (la * a).cos());
        let rb = 1.0 - db + db * (0.5 + 0.5 * (lb * a).cos());
        let rr = radius * (ra + (rb - ra) * f);
        let pt = point(center.x + px(rr * (a + rot).cos()), center.y + px(rr * (a + rot).sin()));
        if k == 0 { b.move_to(pt) } else { b.line_to(pt) }
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

pub fn paint_ring(window: &mut Window, c: Point<Pixels>, r: f32, width: f32, color: Hsla) {
    let mut b = PathBuilder::stroke(px(width));
    let r = px(r);
    b.move_to(point(c.x + r, c.y));
    b.arc_to(point(r, r), px(0.), false, false, point(c.x - r, c.y));
    b.arc_to(point(r, r), px(0.), false, false, point(c.x + r, c.y));
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn paint_icon(window: &mut Window, bounds: Bounds<Pixels>, kind: Icon, color: Hsla) {
    // Icons are authored on a 24x24 grid.
    let s = f32::from(bounds.size.width) / 24.0;
    let o = bounds.origin;
    let p = |x: f32, y: f32| point(o.x + px(x * s), o.y + px(y * s));

    let poly = |window: &mut Window, pts: &[(f32, f32)]| {
        let mut b = PathBuilder::fill();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 { b.move_to(p(*x, *y)) } else { b.line_to(p(*x, *y)) }
        }
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    };
    let stroke = |window: &mut Window, pts: &[(f32, f32)], w: f32| {
        let mut b = PathBuilder::stroke(px(w * s));
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 { b.move_to(p(*x, *y)) } else { b.line_to(p(*x, *y)) }
        }
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    };
    let rect = |window: &mut Window, x: f32, y: f32, w: f32, h: f32, r: f32| {
        window.paint_quad(
            fill(Bounds { origin: p(x, y), size: size(px(w * s), px(h * s)) }, color)
                .corner_radii(px(r * s)),
        );
    };

    match kind {
        Icon::Play => poly(window, &[(7.5, 4.5), (19.5, 12.0), (7.5, 19.5)]),
        Icon::Pause => {
            rect(window, 6.0, 5.0, 4.0, 14.0, 1.5);
            rect(window, 14.0, 5.0, 4.0, 14.0, 1.5);
        }
        Icon::Prev => {
            rect(window, 5.0, 6.0, 2.5, 12.0, 1.0);
            poly(window, &[(19.0, 6.0), (9.0, 12.0), (19.0, 18.0)]);
        }
        Icon::Next => {
            rect(window, 16.5, 6.0, 2.5, 12.0, 1.0);
            poly(window, &[(5.0, 6.0), (15.0, 12.0), (5.0, 18.0)]);
        }
        Icon::Shuffle => {
            stroke(window, &[(3.0, 7.0), (7.5, 7.0), (15.5, 17.0), (20.0, 17.0)], 2.0);
            stroke(window, &[(3.0, 17.0), (7.5, 17.0), (15.5, 7.0), (20.0, 7.0)], 2.0);
            stroke(window, &[(17.0, 4.0), (20.5, 7.0), (17.0, 10.0)], 2.0);
            stroke(window, &[(17.0, 14.0), (20.5, 17.0), (17.0, 20.0)], 2.0);
        }
        Icon::Repeat | Icon::RepeatOne => {
            stroke(window, &[(4.0, 12.0), (4.0, 8.0), (19.0, 8.0)], 2.0);
            stroke(window, &[(16.0, 5.0), (19.5, 8.0), (16.0, 11.0)], 2.0);
            stroke(window, &[(20.0, 12.0), (20.0, 16.0), (5.0, 16.0)], 2.0);
            stroke(window, &[(8.0, 13.0), (4.5, 16.0), (8.0, 19.0)], 2.0);
            if kind == Icon::RepeatOne {
                rect(window, 11.0, 10.0, 2.0, 4.0, 0.5);
            }
        }
        Icon::Folder => poly(
            window,
            &[(3.0, 5.5), (9.5, 5.5), (11.5, 7.5), (21.0, 7.5), (21.0, 18.5), (3.0, 18.5)],
        ),
        Icon::Note => {
            paint_circle(window, p(8.0, 17.0), 3.5 * s, color);
            rect(window, 10.0, 4.0, 2.2, 13.0, 0.5);
            poly(window, &[(10.0, 4.0), (18.0, 5.5), (18.0, 9.0), (12.0, 7.8)]);
        }
        Icon::Album => {
            let mut b = PathBuilder::stroke(px(2.0 * s));
            let (c, r) = (p(12.0, 12.0), px(8.5 * s));
            b.move_to(point(c.x + r, c.y));
            b.arc_to(point(r, r), px(0.), false, false, point(c.x - r, c.y));
            b.arc_to(point(r, r), px(0.), false, false, point(c.x + r, c.y));
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
            paint_circle(window, c, 2.5 * s, color);
        }
        Icon::Person => {
            paint_circle(window, p(12.0, 8.0), 4.0 * s, color);
            rect(window, 4.5, 14.0, 15.0, 6.5, 3.2);
        }
        Icon::Search => {
            let mut b = PathBuilder::stroke(px(2.2 * s));
            let (c, r) = (p(10.0, 10.0), px(6.0 * s));
            b.move_to(point(c.x + r, c.y));
            b.arc_to(point(r, r), px(0.), false, false, point(c.x - r, c.y));
            b.arc_to(point(r, r), px(0.), false, false, point(c.x + r, c.y));
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
            stroke(window, &[(14.5, 14.5), (20.0, 20.0)], 2.6);
        }
        Icon::Download => {
            rect(window, 10.8, 3.5, 2.4, 10.0, 1.0);
            poly(window, &[(6.5, 10.5), (17.5, 10.5), (12.0, 16.5)]);
            rect(window, 4.5, 18.5, 15.0, 2.4, 1.2);
        }
        Icon::Back => {
            rect(window, 8.0, 10.8, 12.5, 2.4, 1.2);
            poly(window, &[(3.5, 12.0), (11.5, 4.5), (11.5, 19.5)]);
        }
        Icon::Lyrics => {
            rect(window, 3.5, 5.0, 12.0, 2.4, 1.2);
            rect(window, 3.5, 10.5, 9.0, 2.4, 1.2);
            rect(window, 3.5, 16.0, 7.0, 2.4, 1.2);
            paint_circle(window, p(16.5, 17.5), 2.6 * s, color);
            rect(window, 17.9, 8.0, 1.8, 9.5, 0.6);
            poly(window, &[(17.9, 8.0), (21.5, 9.2), (21.5, 11.6), (19.7, 11.0)]);
        }
        Icon::Check => stroke(window, &[(4.5, 12.5), (9.5, 17.5), (19.5, 6.5)], 2.6),
        Icon::Settings => {
            let c = p(12.0, 12.0);
            let mut b = PathBuilder::stroke(px(2.4 * s));
            let r = px(5.6 * s);
            b.move_to(point(c.x + r, c.y));
            b.arc_to(point(r, r), px(0.), false, false, point(c.x - r, c.y));
            b.arc_to(point(r, r), px(0.), false, false, point(c.x + r, c.y));
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let (ca, sa) = (a.cos(), a.sin());
                stroke(window, &[(12.0 + 7.0 * ca, 12.0 + 7.0 * sa), (12.0 + 10.2 * ca, 12.0 + 10.2 * sa)], 3.0);
            }
            paint_circle(window, c, 1.8 * s, color);
        }
        Icon::Volume => {
            poly(window, &[(3.5, 9.0), (7.5, 9.0), (12.5, 4.5), (12.5, 19.5), (7.5, 15.0), (3.5, 15.0)]);
            stroke(window, &[(15.5, 9.0), (16.5, 10.5), (16.8, 12.0), (16.5, 13.5), (15.5, 15.0)], 2.0);
            stroke(window, &[(18.0, 6.0), (19.8, 9.0), (20.4, 12.0), (19.8, 15.0), (18.0, 18.0)], 2.0);
        }
    }
}
