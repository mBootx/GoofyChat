//! Pure-Rust `<canvas>` live profile particle effects (`snow`, `embers`, `stars`,
//! `matrix`, `sakura`, `confetti`, `sparkles`, and the designable ones: `custom` plus
//! `hearts`, `bubbles`, `fireflies`, `rain`, which are ready-made designs) driven by
//! `requestAnimationFrame`.

use dioxus::prelude::*;
use proto::CustomParticles;
use std::{
    cell::{Cell, RefCell},
    f64::consts::TAU,
    rc::Rc,
};
use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

struct Particle {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    size: f64,
    phase: f64,
    spin: f64,
    glyph: char,
    hue: f64,
    /// Designed effects: index in the colors, and the orbit of "swirl".
    color: usize,
    radius: f64,
    angle: f64,
}

fn design(colors: &[&str], shape: &str, direction: &str, count: u8, size: f32, speed: f32) -> CustomParticles {
    CustomParticles {
        shape: shape.into(),
        emoji: String::new(),
        colors: colors.iter().map(|c| c.to_string()).collect(),
        count,
        size,
        speed,
        direction: direction.into(),
        spin: false,
        wobble: false,
        twinkle: false,
        glow: false,
    }
}

/// The design behind a particle kind, if it is drawn by the design engine.
pub fn designed(kind: &str, custom: Option<&CustomParticles>) -> Option<CustomParticles> {
    Some(match kind {
        "custom" => custom.cloned().unwrap_or_default(),
        "hearts" => CustomParticles { wobble: true, glow: true, ..design(&["#ff4d8d", "#ff8fb8"], "heart", "up", 22, 9.0, 0.8) },
        "bubbles" => CustomParticles { wobble: true, ..design(&["#9bd8ff", "#c9b6ff"], "ring", "up", 26, 9.0, 0.6) },
        "fireflies" => CustomParticles { twinkle: true, glow: true, ..design(&["#e8ff7a", "#ffd166"], "dot", "float", 30, 3.0, 0.6) },
        "rain" => design(&["#8ab4f8"], "line", "down", 60, 10.0, 3.2),
        _ => return None,
    })
}

/// A color of the design (with `accent` from the profile replacing the first one).
fn design_color(c: &CustomParticles, accent: &str, p: &Particle) -> String {
    if c.colors.is_empty() {
        return format!("hsl({}, 90%, 65%)", p.hue as u32);
    }
    if !accent.is_empty() && p.color == 0 {
        return accent.to_string();
    }
    c.colors[p.color % c.colors.len()].clone()
}

fn spawn_designed(c: &CustomParticles, w: f64, h: f64) -> Vec<Particle> {
    let mut seed = 0x2545F491u32;
    let count = c.count.clamp(5, 80) as usize;
    (0..count)
        .map(|i| {
            let (rx, ry, r1, r2) = (lcg(&mut seed), lcg(&mut seed), lcg(&mut seed), lcg(&mut seed));
            let s = c.speed.clamp(0.1, 4.0) as f64 * (0.55 + r2 * 0.9);
            let drift = (r1 - 0.5) * 0.4 * s;
            let (vx, vy) = match c.direction.as_str() {
                "up" => (drift, -s),
                "left" => (-s, drift),
                "right" => (s, drift),
                "float" => ((r1 - 0.5) * 0.6 * s, (r2 - 0.5) * 0.6 * s),
                "burst" => {
                    let a = r1 * TAU;
                    (a.cos() * s, a.sin() * s)
                }
                "swirl" => (0.0, 0.0),
                _ => (drift, s),
            };
            Particle {
                x: rx * w,
                y: ry * h,
                vx,
                vy,
                size: c.size.clamp(2.0, 28.0) as f64 * (0.6 + r1 * 0.8),
                phase: r1 * TAU,
                spin: (r2 - 0.5) * 0.08,
                glyph: ' ',
                hue: rx * 360.0,
                color: i,
                radius: (0.1 + 0.9 * ry) * w.min(h) * 0.5,
                angle: rx * TAU,
            }
        })
        .collect()
}

fn heart_path(ctx: &CanvasRenderingContext2d, s: f64) {
    ctx.begin_path();
    ctx.move_to(0.0, s * 0.35);
    ctx.bezier_curve_to(-s * 1.1, -s * 0.35, -s * 0.45, -s * 1.05, 0.0, -s * 0.45);
    ctx.bezier_curve_to(s * 0.45, -s * 1.05, s * 1.1, -s * 0.35, 0.0, s * 0.35);
    ctx.close_path();
}

fn star_path(ctx: &CanvasRenderingContext2d, s: f64) {
    ctx.begin_path();
    for k in 0..10 {
        let r = if k % 2 == 0 { s } else { s * 0.45 };
        let a = -TAU / 4.0 + k as f64 * TAU / 10.0;
        if k == 0 {
            ctx.move_to(a.cos() * r, a.sin() * r);
        } else {
            ctx.line_to(a.cos() * r, a.sin() * r);
        }
    }
    ctx.close_path();
}

/// `k`: how many 60 Hz steps this frame covers (2 at the 30 fps the loop runs at).
#[allow(clippy::too_many_arguments)]
fn draw_designed(ctx: &CanvasRenderingContext2d, c: &CustomParticles, accent: &str, parts: &mut [Particle], w: f64, h: f64, t: f64, k: f64) {
    ctx.clear_rect(0.0, 0.0, w, h);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let speed = c.speed.clamp(0.1, 4.0) as f64;
    for p in parts.iter_mut() {
        match c.direction.as_str() {
            "swirl" => {
                p.angle += 0.004 * speed * (1.0 + 60.0 / (p.radius + 20.0)) * k;
                p.x = cx + p.angle.cos() * p.radius;
                p.y = cy + p.angle.sin() * p.radius * 0.8;
            }
            "burst" => {
                p.x += p.vx * k;
                p.y += p.vy * k;
                if p.x < -20.0 || p.x > w + 20.0 || p.y < -20.0 || p.y > h + 20.0 {
                    p.x = cx;
                    p.y = cy;
                }
            }
            _ => {
                p.x += p.vx * k;
                p.y += p.vy * k;
                if c.direction == "float" {
                    p.vx += (t * 0.0007 + p.phase).sin() * 0.004 * k;
                    p.vy += (t * 0.0009 + p.phase).cos() * 0.004 * k;
                }
                if p.y > h + 20.0 {
                    p.y = -16.0;
                } else if p.y < -20.0 {
                    p.y = h + 16.0;
                }
                if p.x > w + 20.0 {
                    p.x = -16.0;
                } else if p.x < -20.0 {
                    p.x = w + 16.0;
                }
            }
        }
        let wobble = if c.wobble { (t * 0.002 + p.phase).sin() * p.size * 0.8 } else { 0.0 };
        if c.spin {
            p.phase += p.spin * k;
        }
        let alpha = if c.twinkle { 0.2 + 0.8 * (t * 0.003 + p.phase).sin().abs() } else { 0.85 };
        let color = design_color(c, accent, p);
        ctx.save();
        let _ = ctx.translate(p.x + wobble, p.y);
        if c.spin {
            let _ = ctx.rotate(p.phase);
        }
        ctx.set_global_alpha(alpha);
        ctx.set_fill_style_str(&color);
        ctx.set_stroke_style_str(&color);
        if c.glow {
            ctx.set_shadow_color(&color);
            ctx.set_shadow_blur(p.size * 1.6);
        }
        let s = p.size;
        match c.shape.as_str() {
            "star" => {
                star_path(ctx, s);
                ctx.fill();
            }
            "heart" => {
                heart_path(ctx, s);
                ctx.fill();
            }
            "square" => ctx.fill_rect(-s / 2.0, -s / 2.0, s, s),
            "ring" => {
                ctx.set_line_width((s / 6.0).max(1.2));
                ctx.begin_path();
                let _ = ctx.arc(0.0, 0.0, s / 2.0, 0.0, TAU);
                ctx.stroke();
            }
            "line" => {
                // Along the motion, like streaks of rain.
                let len = (p.vx * p.vx + p.vy * p.vy).sqrt().max(0.01);
                ctx.set_line_width(1.4);
                ctx.begin_path();
                ctx.move_to(0.0, 0.0);
                ctx.line_to(-p.vx / len * s, -p.vy / len * s);
                ctx.stroke();
            }
            "emoji" => {
                ctx.set_font(&format!("{}px sans-serif", (s * 2.0) as u32));
                ctx.set_text_align("center");
                ctx.set_text_baseline("middle");
                let _ = ctx.fill_text(&c.emoji, 0.0, 0.0);
            }
            _ => {
                ctx.begin_path();
                let _ = ctx.arc(0.0, 0.0, s / 2.0, 0.0, TAU);
                ctx.fill();
            }
        }
        ctx.restore();
    }
    ctx.set_global_alpha(1.0);
}

fn lcg(seed: &mut u32) -> f64 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    ((*seed >> 8) as f64) / ((1u32 << 24) as f64)
}

fn reduced_motion() -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    if let Some(doc) = win.document() {
        if let Some(root) = doc.document_element() {
            if root.get_attribute("data-motion").as_deref() == Some("reduced") {
                return true;
            }
        }
    }
    win.match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
        .map(|m| m.matches())
        .unwrap_or(false)
}

fn spawn_particles(kind: &str, w: f64, h: f64) -> Vec<Particle> {
    let count = match kind {
        "matrix" => 26,
        "stars" | "sparkles" => 34,
        "confetti" => 36,
        _ => 30,
    };
    let mut seed = 0x9E3779B9u32;
    let glyphs = ['ｱ', 'ｶ', 'ｻ', 'ﾀ', 'ﾅ', 'ﾊ', 'ﾏ', 'ﾔ', 'ﾗ', 'ﾜ', '0', '1', '7', '9', 'Z'];
    (0..count)
        .map(|i| {
            let rx = lcg(&mut seed);
            let ry = lcg(&mut seed);
            let r1 = lcg(&mut seed);
            let r2 = lcg(&mut seed);
            let (vx, vy, size) = match kind {
                "snow" => ((r1 - 0.5) * 0.45, 0.45 + r2 * 0.9, 1.8 + r1 * 3.0),
                "embers" => ((r1 - 0.5) * 0.55, -(0.6 + r2 * 1.1), 1.6 + r1 * 2.6),
                "stars" | "sparkles" => ((r1 - 0.5) * 0.1, (r2 - 0.5) * 0.1, 1.5 + r1 * 2.5),
                "matrix" => (0.0, 1.4 + r2 * 2.1, 11.0 + r1 * 4.0),
                "sakura" => (-0.4 - r1 * 0.5, 0.55 + r2 * 0.8, 4.0 + r1 * 4.5),
                "confetti" => ((r1 - 0.5) * 0.8, 0.8 + r2 * 1.3, 4.0 + r1 * 4.5),
                _ => (0.0, 0.5, 2.0),
            };
            Particle {
                x: rx * w,
                y: ry * h,
                vx,
                vy,
                size,
                phase: r1 * std::f64::consts::TAU,
                spin: (r2 - 0.5) * 0.08,
                glyph: glyphs[i % glyphs.len()],
                hue: r1 * 360.0,
                color: 0,
                radius: 0.0,
                angle: 0.0,
            }
        })
        .collect()
}

/// `k`: how many 60 Hz steps this frame covers, as in `draw_designed`.
#[allow(clippy::too_many_arguments)]
fn draw_frame(
    ctx: &CanvasRenderingContext2d,
    kind: &str,
    accent: &str,
    parts: &mut [Particle],
    w: f64,
    h: f64,
    t: f64,
    k: f64,
) {
    ctx.clear_rect(0.0, 0.0, w, h);
    for p in parts.iter_mut() {
        p.x += p.vx * k;
        p.y += p.vy * k;
        p.phase += p.spin * k;
        if kind == "snow" || kind == "sakura" {
            p.x += (t * 0.0015 + p.phase).sin() * 0.35 * k;
        }
        if p.y > h + 16.0 {
            p.y = -12.0;
        } else if p.y < -16.0 {
            p.y = h + 12.0;
        }
        if p.x > w + 16.0 {
            p.x = -12.0;
        } else if p.x < -16.0 {
            p.x = w + 12.0;
        }

        match kind {
            "snow" => {
                ctx.set_fill_style_str(if accent.is_empty() { "rgba(255,255,255,0.75)" } else { accent });
                ctx.set_global_alpha(0.65);
                ctx.begin_path();
                let _ = ctx.arc(p.x, p.y, p.size, 0.0, std::f64::consts::TAU);
                ctx.fill();
            }
            "embers" => {
                let color = if accent.is_empty() { "#ff6b2b" } else { accent };
                ctx.set_fill_style_str(color);
                ctx.set_global_alpha(0.45 + 0.45 * (t * 0.005 + p.phase).sin().abs());
                ctx.begin_path();
                let _ = ctx.arc(p.x, p.y, p.size, 0.0, std::f64::consts::TAU);
                ctx.fill();
            }
            "stars" => {
                let color = if accent.is_empty() { "#ffffff" } else { accent };
                ctx.set_fill_style_str(color);
                ctx.set_global_alpha(0.25 + 0.7 * (t * 0.003 + p.phase).sin().abs());
                ctx.begin_path();
                let _ = ctx.arc(p.x, p.y, p.size * 0.7, 0.0, std::f64::consts::TAU);
                ctx.fill();
            }
            "sparkles" => {
                let color = if accent.is_empty() { "#fde047" } else { accent };
                let s = p.size * (0.7 + 0.6 * (t * 0.004 + p.phase).sin().abs());
                ctx.set_fill_style_str(color);
                ctx.set_global_alpha(0.8);
                ctx.fill_rect(p.x - s, p.y - 0.8, s * 2.0, 1.6);
                ctx.fill_rect(p.x - 0.8, p.y - s, 1.6, s * 2.0);
            }
            "matrix" => {
                let color = if accent.is_empty() { "#22c55e" } else { accent };
                ctx.set_fill_style_str(color);
                ctx.set_global_alpha(0.65);
                ctx.set_font(&format!("bold {}px monospace", p.size as u32));
                let mut buf = [0u8; 4];
                let s = p.glyph.encode_utf8(&mut buf);
                let _ = ctx.fill_text(s, p.x, p.y);
            }
            "sakura" => {
                let color = if accent.is_empty() { "#f9a8d4" } else { accent };
                ctx.save();
                ctx.translate(p.x, p.y).ok();
                ctx.rotate(p.phase).ok();
                ctx.set_fill_style_str(color);
                ctx.set_global_alpha(0.75);
                ctx.begin_path();
                let _ = ctx.ellipse(0.0, 0.0, p.size, p.size * 0.55, 0.0, 0.0, std::f64::consts::TAU);
                ctx.fill();
                ctx.restore();
            }
            "confetti" => {
                let color = format!("hsl({}, 90%, 62%)", p.hue as u32);
                ctx.save();
                ctx.translate(p.x, p.y).ok();
                ctx.rotate(p.phase).ok();
                ctx.set_fill_style_str(&color);
                ctx.set_global_alpha(0.85);
                ctx.fill_rect(-p.size * 0.6, -p.size * 0.35, p.size * 1.2, p.size * 0.7);
                ctx.restore();
            }
            _ => {}
        }
    }
    ctx.set_global_alpha(1.0);
}

/// One frame of either engine.
#[allow(clippy::too_many_arguments)]
fn draw(ctx: &CanvasRenderingContext2d, kind: &str, accent: &str, design: Option<&CustomParticles>, parts: &mut [Particle], w: f64, h: f64, t: f64, k: f64) {
    match design {
        Some(c) => draw_designed(ctx, c, accent, parts, w, h, t, k),
        None => draw_frame(ctx, kind, accent, parts, w, h, t, k),
    }
}

/// 0.8.4: particles are drawn at 30 fps, not at the screen's rate (60 to 144 Hz). On Linux
/// WebKitGTK draws the canvas on the CPU, so this halves the cost or better; `k` keeps the
/// speed the same at any frame rate.
const FRAME_MS: f64 = 1000.0 / 30.0;

/// `<html data-idle>` (bridge.js): the window is hidden or not focused.
fn idle() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
        .is_some_and(|root| root.has_attribute("data-idle"))
}

/// What a particle canvas shows.
#[derive(Clone, PartialEq)]
struct Look {
    kind: String,
    color: String,
    design: Option<CustomParticles>,
}

#[component]
pub fn ProfileParticles(
    kind: String,
    #[props(default)] color: String,
    /// The user's design, for `kind == "custom"`.
    #[props(default)]
    custom: Option<CustomParticles>,
) -> Element {
    // The running loop's flag. Cleared when a new canvas starts and when the card goes
    // away (a Drop guard kept by `use_hook` would be cloned and dropped every render).
    let alive = use_hook(|| Rc::new(RefCell::new(Rc::new(Cell::new(false)))));
    {
        let alive = alive.clone();
        use_drop(move || alive.borrow().set(false));
    }
    // 0.8.4: what to draw, replaced on every render and read by the running loop, so the
    // canvas stays and only its particles change. The editor's sliders used to rebuild the
    // canvas (and start a new loop) on every step: the preview flickered and stuttered.
    let look = use_hook(|| Rc::new(RefCell::new(None::<Look>)));
    if kind.is_empty() {
        // The canvas goes away: so does its loop (it used to keep drawing, unseen).
        alive.borrow().set(false);
        *look.borrow_mut() = None;
        return rsx! {};
    }
    let design = designed(&kind, custom.as_ref());
    *look.borrow_mut() = Some(Look { kind: kind.clone(), color: color.clone(), design });

    rsx! {
        canvas {
            class: "profile-particles",
            aria_hidden: "true",
            onmounted: move |evt| {
                let Some(el) = evt.data().downcast::<web_sys::Element>().cloned() else { return };
                let Ok(canvas) = el.dyn_into::<HtmlCanvasElement>() else { return };
                // Stop any previous animation loop before starting the new one.
                alive.borrow().set(false);
                let flag = Rc::new(Cell::new(true));
                *alive.borrow_mut() = flag.clone();

                let rect = canvas.get_bounding_client_rect();
                let w = rect.width().max(320.0);
                let h = rect.height().max(260.0);
                canvas.set_width(w as u32);
                canvas.set_height(h as u32);
                let Ok(Some(ctx_val)) = canvas.get_context("2d") else { return };
                let Ok(ctx) = ctx_val.dyn_into::<CanvasRenderingContext2d>() else { return };
                // Reduced motion: one still frame per change of look.
                let reduced = reduced_motion();
                let look = look.clone();
                // The look being drawn and its particles.
                let mut shown: Option<Look> = None;
                let mut parts: Vec<Particle> = vec![];
                // Time of the last drawn frame; None until the first one.
                let mut last: Option<f64> = None;

                let f: Rc<std::cell::RefCell<Option<Closure<dyn FnMut(f64)>>>> =
                    Rc::new(std::cell::RefCell::new(None));
                let g = f.clone();

                *g.borrow_mut() = Some(Closure::new(move |t: f64| {
                    if !flag.get() {
                        let _ = f.borrow_mut().take();
                        return;
                    }
                    let next = || {
                        if let Some(win) = web_sys::window() {
                            if let Some(cb) = f.borrow().as_ref() {
                                let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
                            }
                        }
                    };
                    // Idle: draw nothing and restart the clock, so particles do not jump
                    // when the window comes back.
                    if idle() {
                        last = None;
                        next();
                        return;
                    }
                    let changed = *look.borrow() != shown;
                    if !changed {
                        if reduced {
                            next();
                            return;
                        }
                        if last.is_some_and(|prev| t - prev < FRAME_MS - 2.0) {
                            next();
                            return;
                        }
                    }
                    let k = match last {
                        Some(prev) if !reduced => ((t - prev) / (1000.0 / 60.0)).min(4.0),
                        _ if reduced => 0.0,
                        _ => 1.0,
                    };
                    last = Some(t);
                    let cw = canvas.client_width() as f64;
                    let ch = canvas.client_height() as f64;
                    let (rw, rh) = if cw > 20.0 && ch > 20.0 {
                        if (canvas.width() as f64 - cw).abs() > 2.0 || (canvas.height() as f64 - ch).abs() > 2.0 {
                            canvas.set_width(cw as u32);
                            canvas.set_height(ch as u32);
                        }
                        (cw, ch)
                    } else {
                        (w, h)
                    };
                    if changed {
                        shown = look.borrow().clone();
                        parts = match &shown {
                            Some(Look { design: Some(c), .. }) => spawn_designed(c, rw, rh),
                            Some(l) => spawn_particles(&l.kind, rw, rh),
                            None => vec![],
                        };
                    }
                    let Some(l) = &shown else {
                        next();
                        return;
                    };
                    let t = if reduced { 0.0 } else { t };
                    draw(&ctx, &l.kind, &l.color, l.design.as_ref(), &mut parts, rw, rh, t, k);
                    next();
                }));

                if let Some(win) = web_sys::window() {
                    if let Some(cb) = g.borrow().as_ref() {
                        let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
                    }
                }
            }
        }
    }
}
