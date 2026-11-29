//! Pure-Rust `<canvas>` live profile particle effects (`snow`, `embers`, `stars`,
//! `matrix`, `sakura`, `confetti`, `sparkles`) driven by `requestAnimationFrame`.

use dioxus::prelude::*;
use std::{cell::Cell, rc::Rc};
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
            }
        })
        .collect()
}

fn draw_frame(
    ctx: &CanvasRenderingContext2d,
    kind: &str,
    accent: &str,
    parts: &mut [Particle],
    w: f64,
    h: f64,
    t: f64,
) {
    ctx.clear_rect(0.0, 0.0, w, h);
    for p in parts.iter_mut() {
        p.x += p.vx;
        p.y += p.vy;
        p.phase += p.spin;
        if kind == "snow" || kind == "sakura" {
            p.x += (t * 0.0015 + p.phase).sin() * 0.35;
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

#[derive(Clone)]
struct Guard(Rc<Cell<bool>>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[component]
pub fn ProfileParticles(kind: String, #[props(default)] color: String) -> Element {
    let mut alive = use_signal(|| Rc::new(Cell::new(true)));
    let _guard = use_hook(|| Guard(alive.peek().clone()));
    if kind.is_empty() {
        return rsx! {};
    }

    let kind_eff = kind.clone();
    let color_eff = color.clone();
    let canvas_id = format!("particles-{kind_eff}");

    rsx! {
        canvas {
            key: "{kind}-{color}",
            id: "{canvas_id}",
            class: "profile-particles",
            aria_hidden: "true",
            onmounted: move |evt| {
                let Some(el) = evt.data().downcast::<web_sys::Element>().cloned() else { return };
                let Ok(canvas) = el.dyn_into::<HtmlCanvasElement>() else { return };
                // Stop any previous animation loop before starting the new one.
                alive.peek().set(false);
                let flag = Rc::new(Cell::new(true));
                alive.set(flag.clone());

                let rect = canvas.get_bounding_client_rect();
                let w = rect.width().max(320.0);
                let h = rect.height().max(260.0);
                canvas.set_width(w as u32);
                canvas.set_height(h as u32);
                let Ok(Some(ctx_val)) = canvas.get_context("2d") else { return };
                let Ok(ctx) = ctx_val.dyn_into::<CanvasRenderingContext2d>() else { return };
                let mut parts = spawn_particles(&kind_eff, w, h);

                if reduced_motion() {
                    draw_frame(&ctx, &kind_eff, &color_eff, &mut parts, w, h, 0.0);
                    return;
                }

                let kind_loop = kind_eff.clone();
                let color_loop = color_eff.clone();
                let f: Rc<std::cell::RefCell<Option<Closure<dyn FnMut(f64)>>>> =
                    Rc::new(std::cell::RefCell::new(None));
                let g = f.clone();

                *g.borrow_mut() = Some(Closure::new(move |t: f64| {
                    if !flag.get() {
                        let _ = f.borrow_mut().take();
                        return;
                    }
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
                    draw_frame(&ctx, &kind_loop, &color_loop, &mut parts, rw, rh, t);
                    if let Some(win) = web_sys::window() {
                        if let Some(cb) = f.borrow().as_ref() {
                            let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
                        }
                    }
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
