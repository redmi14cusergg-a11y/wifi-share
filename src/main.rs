#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use liquid_rust::{Color, Frame, Glass, Material, Rect, Renderer, Scene, Shape, Vec2};
use local_ip_address::local_ip;
use qrcode::{Color as QrColor, QrCode};
use tiny_http::{Header, Response, Server};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

// Rich animated gradient + ambient orbs background for Liquid Glass to refract
const BG_WGSL: &str = r#"
struct Uniforms {
    resolution: vec2<f32>,
    time: f32,
    theme: f32,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

fn orb(p: vec2<f32>, center: vec2<f32>, radius: f32, color: vec3<f32>) -> vec3<f32> {
    let d = length(p - center) / radius;
    let glow = exp(-d * d * 2.2);
    return color * glow;
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4<f32> {
    let uv = pos.xy / max(u.resolution, vec2<f32>(1.0));
    let t = u.time * 0.25;

    var base1 = vec3<f32>(0.02, 0.03, 0.08);
    var base2 = vec3<f32>(0.05, 0.07, 0.16);
    var o1 = vec3<f32>(0.10, 0.58, 0.92);
    var o2 = vec3<f32>(0.42, 0.25, 0.88);
    var o3 = vec3<f32>(0.62, 0.18, 0.75);
    var o4 = vec3<f32>(0.08, 0.72, 0.68);

    if (u.theme > 0.5 && u.theme < 1.5) {
        // Фіолетовий (Sunset Violet)
        base1 = vec3<f32>(0.05, 0.02, 0.09);
        base2 = vec3<f32>(0.14, 0.04, 0.16);
        o1 = vec3<f32>(0.85, 0.22, 0.58);
        o2 = vec3<f32>(0.55, 0.18, 0.92);
        o3 = vec3<f32>(0.98, 0.42, 0.30);
        o4 = vec3<f32>(0.36, 0.16, 0.72);
    } else if (u.theme > 1.5 && u.theme < 2.5) {
        // Смарагдовий (Emerald)
        base1 = vec3<f32>(0.01, 0.05, 0.05);
        base2 = vec3<f32>(0.03, 0.11, 0.10);
        o1 = vec3<f32>(0.06, 0.78, 0.56);
        o2 = vec3<f32>(0.08, 0.52, 0.72);
        o3 = vec3<f32>(0.22, 0.86, 0.48);
        o4 = vec3<f32>(0.04, 0.38, 0.42);
    } else if (u.theme > 2.5) {
        // Темний графіт (Obsidian)
        base1 = vec3<f32>(0.02, 0.02, 0.03);
        base2 = vec3<f32>(0.06, 0.06, 0.08);
        o1 = vec3<f32>(0.16, 0.18, 0.24);
        o2 = vec3<f32>(0.12, 0.14, 0.20);
        o3 = vec3<f32>(0.18, 0.16, 0.22);
        o4 = vec3<f32>(0.10, 0.12, 0.16);
    }

    var col = mix(base1, base2, uv.y);

    let c1 = vec2<f32>(0.22 + 0.08 * sin(t), 0.25 + 0.06 * cos(t * 1.1));
    let c2 = vec2<f32>(0.78 + 0.07 * cos(t * 0.9), 0.30 + 0.08 * sin(t * 1.2));
    let c3 = vec2<f32>(0.50 + 0.10 * sin(t * 0.7), 0.75 + 0.07 * cos(t));
    let c4 = vec2<f32>(0.18 + 0.06 * cos(t * 1.3), 0.80 + 0.05 * sin(t * 0.8));

    col += orb(uv, c1, 0.42, o1);
    col += orb(uv, c2, 0.40, o2);
    col += orb(uv, c3, 0.45, o3);
    col += orb(uv, c4, 0.36, o4);

    return vec4<f32>(col, 1.0);
}
"#;

// Simple alpha-blended overlay pass for text & QR code drawn on top of glass
const OVERLAY_WGSL: &str = r#"
@group(0) @binding(0) var samp: sampler;
@group(0) @binding(1) var tex: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(tex));
    let uv = pos.xy / max(size, vec2<f32>(1.0));
    return textureSampleLevel(tex, samp, uv, 0.0);
}
"#;

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} ГБ", b / GB)
    } else if b >= MB {
        format!("{:.2} МБ", b / MB)
    } else if b >= KB {
        format!("{:.2} КБ", b / KB)
    } else {
        format!("{} Б", bytes)
    }
}

fn parse_device_name(request: &tiny_http::Request) -> String {
    let ip = request
        .remote_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "невідомо".to_string());

    let ua = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("User-Agent"))
        .map(|h| h.value.as_str().to_lowercase())
        .unwrap_or_default();

    let device = if ua.contains("iphone") {
        "iPhone"
    } else if ua.contains("ipad") {
        "iPad"
    } else if ua.contains("android") {
        if ua.contains("sm-") || ua.contains("samsung") {
            "Samsung"
        } else if ua.contains("redmi") || ua.contains("xiaomi") || ua.contains("poco") {
            "Xiaomi"
        } else if ua.contains("pixel") {
            "Pixel"
        } else {
            "Android"
        }
    } else if ua.contains("macintosh") || ua.contains("mac os") {
        "Mac"
    } else if ua.contains("windows") {
        "Windows"
    } else if ua.contains("linux") {
        "Linux"
    } else {
        "Пристрій"
    };

    format!("{} ({})", device, ip)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn generate_pin() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ (d.as_secs() as u32))
        .unwrap_or(1234);
    let pid = std::process::id();
    let code = 1000 + ((nanos.wrapping_mul(2654435761) ^ pid) % 9000);
    format!("{:04}", code)
}

fn render_page(file_name: &str, file_size: &str, error_msg: Option<&str>) -> String {
    let safe_name = escape_html(file_name);
    let safe_size = escape_html(file_size);
    let err_html = error_msg
        .map(|m| format!(r#"<div class="err">{}</div>"#, escape_html(m)))
        .unwrap_or_default();
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Wi-Fi Share — {safe_name}</title>
  <style>
    * {{ box-sizing: border-box; margin: 0; padding: 0; }}
    body {{
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      min-height: 100vh; display: flex; align-items: center; justify-content: center;
      background:
        radial-gradient(circle at 18% 20%, rgba(56, 189, 248, 0.35), transparent 42%),
        radial-gradient(circle at 82% 78%, rgba(168, 85, 247, 0.30), transparent 45%),
        #070b14;
      color: #f8fafc; padding: 20px;
    }}
    .card {{
      width: 100%; max-width: 420px;
      background: linear-gradient(145deg, rgba(255,255,255,0.16), rgba(255,255,255,0.05));
      border: 1px solid rgba(255,255,255,0.24);
      backdrop-filter: blur(28px) saturate(160%);
      -webkit-backdrop-filter: blur(28px) saturate(160%);
      border-radius: 28px; padding: 34px 26px; text-align: center;
      box-shadow: inset 0 1px 0 rgba(255,255,255,0.35), 0 24px 60px rgba(0,0,0,0.5);
    }}
    h1 {{ font-size: 20px; font-weight: 700; word-break: break-word; margin-bottom: 8px; }}
    .meta {{ font-size: 14px; color: rgba(241,245,249,0.75); margin-bottom: 22px; }}
    .code-input {{
      width: 100%; padding: 14px 18px; border-radius: 16px;
      background: rgba(255,255,255,0.10); border: 1px solid rgba(255,255,255,0.28);
      color: #fff; font-size: 24px; letter-spacing: 0.35em; text-align: center;
      outline: none; margin-bottom: 16px;
    }}
    .code-input::placeholder {{ color: rgba(255,255,255,0.4); letter-spacing: 0.25em; }}
    .err {{
      margin-bottom: 14px; padding: 10px 14px; border-radius: 12px;
      background: rgba(239,68,68,0.25); border: 1px solid rgba(252,165,165,0.4);
      color: #fecaca; font-size: 14px;
    }}
    .btn {{
      display: inline-flex; align-items: center; justify-content: center;
      width: 100%; padding: 15px 22px; border-radius: 999px; cursor: pointer;
      background: linear-gradient(135deg, rgba(56,189,248,0.88), rgba(99,102,241,0.88));
      border: 1px solid rgba(255,255,255,0.38);
      color: #fff; text-decoration: none; font-size: 16px; font-weight: 600;
    }}
  </style>
</head>
<body>
  <div class="card">
    <h1>{safe_name}</h1>
    <div class="meta">Size: {safe_size}</div>
    {err_html}
    <form action="/download" method="GET">
      <input class="code-input" name="code" type="text" inputmode="numeric" maxlength="4"
             placeholder="0000" required autocomplete="off" />
      <button class="btn" type="submit">Download File</button>
    </form>
  </div>
</body>
</html>"#
    )
}

const TITLE_BAR_H: f32 = 40.0;

#[derive(Clone, Copy)]
struct Layout {
    top_card: Rect,
    pick_btn: Rect,
    qr_card: Rect,
    devices_card: Rect,
}

impl Layout {
    fn compute(w: f32, h: f32) -> Self {
        let pad = 28.0;
        let gap = 22.0;
        let top_offset = TITLE_BAR_H + 10.0;
        let inner_w = (w - pad * 2.0).max(200.0);

        let top_h = 104.0;
        let top_card = Rect::new(pad, top_offset, inner_w, top_h);
        let btn_w = (inner_w - 64.0).max(160.0);
        let btn_h = 52.0;
        let pick_btn = Rect::new(
            pad + (inner_w - btn_w) * 0.5,
            top_offset + (top_h - btn_h) * 0.5,
            btn_w,
            btn_h,
        );

        let row_y = top_card.y + top_card.height + gap;
        let row_h = (h - row_y - pad).max(160.0);
        let qr_w = row_h.min(inner_w * 0.42);
        let qr_card = Rect::new(pad, row_y, qr_w, row_h);

        let dev_x = qr_card.x + qr_card.width + gap;
        let dev_w = (inner_w - qr_w - gap).max(160.0);
        let devices_card = Rect::new(dev_x, row_y, dev_w, row_h);

        Self { top_card, pick_btn, qr_card, devices_card }
    }
}

fn title_btn_rects(w: f32) -> (Rect, Rect, Rect, Rect) {
    let bw = 44.0;
    let close = Rect::new(w - bw, 0.0, bw, TITLE_BAR_H);
    let max = Rect::new(w - bw * 2.0, 0.0, bw, TITLE_BAR_H);
    let min = Rect::new(w - bw * 3.0, 0.0, bw, TITLE_BAR_H);
    let settings = Rect::new(w - bw * 4.0, 0.0, bw, TITLE_BAR_H);
    (settings, min, max, close)
}

fn contains(r: Rect, p: Vec2) -> bool {
    p.x >= r.x && p.x <= r.x + r.width && p.y >= r.y && p.y <= r.y + r.height
}

struct GpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    bg_pipeline: wgpu::RenderPipeline,
    bg_group: wgpu::BindGroup,
    bg_uniforms: wgpu::Buffer,
    overlay_pipeline: wgpu::RenderPipeline,
    overlay_sampler: wgpu::Sampler,
    overlay_tex: wgpu::Texture,
    overlay_group: wgpu::BindGroup,
    content_tex: wgpu::Texture,
    content_view: wgpu::TextureView,
}

fn create_overlay_texture(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    w: u32,
    h: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("overlay"),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("overlay-bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
        ],
    });
    (tex, group)
}

fn draw_text_centered(
    buf: &mut [u8],
    img_w: u32,
    img_h: u32,
    font: &FontRef<'_>,
    text: &str,
    size_px: f32,
    cx: f32,
    y_top: f32,
    color: [u8; 4],
) {
    let scale = PxScale::from(size_px);
    let scaled = font.as_scaled(scale);
    let mut width = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            width += scaled.kern(p, gid);
        }
        width += scaled.h_advance(gid);
        prev = Some(gid);
    }

    let mut x = cx - width * 0.5;
    let baseline = y_top + scaled.ascent();
    prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            x += scaled.kern(p, gid);
        }
        let glyph = gid.with_scale_and_position(scale, point(x, baseline));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && py >= 0 && (px as u32) < img_w && (py as u32) < img_h {
                    let idx = ((py as u32 * img_w + px as u32) * 4) as usize;
                    let src_a = (cov * color[3] as f32).round().clamp(0.0, 255.0) / 255.0;
                    if src_a <= 0.0 {
                        return;
                    }
                    let dst_a = buf[idx + 3] as f32 / 255.0;
                    let out_a = src_a + dst_a * (1.0 - src_a);
                    if out_a > 0.0 {
                        let inv = dst_a * (1.0 - src_a);
                        buf[idx] = ((color[0] as f32 * src_a + buf[idx] as f32 * inv) / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[idx + 1] = ((color[1] as f32 * src_a + buf[idx + 1] as f32 * inv) / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[idx + 2] = ((color[2] as f32 * src_a + buf[idx + 2] as f32 * inv) / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
        x += scaled.h_advance(gid);
        prev = Some(gid);
    }
}

fn draw_text_left(
    buf: &mut [u8],
    img_w: u32,
    img_h: u32,
    font: &FontRef<'_>,
    text: &str,
    size_px: f32,
    x_left: f32,
    y_top: f32,
    max_x: f32,
    color: [u8; 4],
) {
    let scale = PxScale::from(size_px);
    let scaled = font.as_scaled(scale);
    let mut x = x_left;
    let baseline = y_top + scaled.ascent();
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            x += scaled.kern(p, gid);
        }
        if x + scaled.h_advance(gid) > max_x {
            break;
        }
        let glyph = gid.with_scale_and_position(scale, point(x, baseline));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && py >= 0 && (px as u32) < img_w && (py as u32) < img_h {
                    let idx = ((py as u32 * img_w + px as u32) * 4) as usize;
                    let src_a = (cov * color[3] as f32).round().clamp(0.0, 255.0) / 255.0;
                    if src_a <= 0.0 {
                        return;
                    }
                    let dst_a = buf[idx + 3] as f32 / 255.0;
                    let out_a = src_a + dst_a * (1.0 - src_a);
                    if out_a > 0.0 {
                        let inv = dst_a * (1.0 - src_a);
                        buf[idx] = ((color[0] as f32 * src_a + buf[idx] as f32 * inv) / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[idx + 1] = ((color[1] as f32 * src_a + buf[idx + 1] as f32 * inv) / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[idx + 2] = ((color[2] as f32 * src_a + buf[idx + 2] as f32 * inv) / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
        x += scaled.h_advance(gid);
        prev = Some(gid);
    }
}

fn fill_rect_alpha(
    buf: &mut [u8],
    img_w: u32,
    img_h: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [u8; 4],
) {
    let x0 = (x as i32).max(0);
    let y0 = (y as i32).max(0);
    let x1 = ((x + w) as i32).min(img_w as i32);
    let y1 = ((y + h) as i32).min(img_h as i32);
    let src_a = color[3] as f32 / 255.0;
    for py in y0..y1 {
        for px in x0..x1 {
            let idx = ((py as u32 * img_w + px as u32) * 4) as usize;
            let dst_a = buf[idx + 3] as f32 / 255.0;
            let out_a = src_a + dst_a * (1.0 - src_a);
            if out_a > 0.0 {
                let inv = dst_a * (1.0 - src_a);
                buf[idx] = ((color[0] as f32 * src_a + buf[idx] as f32 * inv) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                buf[idx + 1] = ((color[1] as f32 * src_a + buf[idx + 1] as f32 * inv) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                buf[idx + 2] = ((color[2] as f32 * src_a + buf[idx + 2] as f32 * inv) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn quick_places() -> Vec<(String, PathBuf)> {
    let mut places = Vec::new();
    if let Ok(home) = std::env::var("USERPROFILE") {
        let h = PathBuf::from(&home);
        for (label, sub) in [
            ("Робочий стіл", "Desktop"),
            ("Завантаження", "Downloads"),
            ("Документи", "Documents"),
            ("Зображення", "Pictures"),
            ("Відео", "Videos"),
        ] {
            let p = h.join(sub);
            if p.is_dir() {
                places.push((label.to_string(), p));
            }
        }
    }
    for letter in b'C'..=b'Z' {
        let drive = format!("{}:\\", letter as char);
        let p = PathBuf::from(&drive);
        if p.is_dir() {
            places.push((format!("Диск {}:", letter as char), p));
        }
    }
    places
}

fn draw_qr(buf: &mut [u8], img_w: u32, img_h: u32, rect: Rect, scale: f32, url: &str) {
    let Ok(code) = QrCode::new(url.as_bytes()) else { return };
    let rx = (rect.x * scale) as i32;
    let ry = (rect.y * scale) as i32;
    let rw = (rect.width * scale) as i32;
    let rh = (rect.height * scale) as i32;
    let pad = (16.0 * scale) as i32;

    // White rounded-ish inner plate for reliable camera scanning
    for py in (ry + pad - 6).max(0)..(ry + rh - pad + 6).min(img_h as i32) {
        for px in (rx + pad - 6).max(0)..(rx + rw - pad + 6).min(img_w as i32) {
            let idx = ((py as u32 * img_w + px as u32) * 4) as usize;
            buf[idx] = 255;
            buf[idx + 1] = 255;
            buf[idx + 2] = 255;
            buf[idx + 3] = 255;
        }
    }

    let modules = code.width() as i32;
    let avail = (rw - pad * 2).max(1);
    let mod_px = (avail / modules).max(1);
    let qr_px = mod_px * modules;
    let ox = rx + (rw - qr_px) / 2;
    let oy = ry + (rh - qr_px) / 2;

    for my in 0..modules {
        for mx in 0..modules {
            if code[(mx as usize, my as usize)] == QrColor::Dark {
                for dy in 0..mod_px {
                    for dx in 0..mod_px {
                        let px = ox + mx * mod_px + dx;
                        let py = oy + my * mod_px + dy;
                        if px >= 0 && py >= 0 && (px as u32) < img_w && (py as u32) < img_h {
                            let idx = ((py as u32 * img_w + px as u32) * 4) as usize;
                            buf[idx] = 15;
                            buf[idx + 1] = 23;
                            buf[idx + 2] = 42;
                            buf[idx + 3] = 255;
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone)]
struct DirEntryItem {
    name: String,
    path: PathBuf,
    is_dir: bool,
    size: u64,
}

fn read_dir_sorted(dir: &std::path::Path) -> Vec<DirEntryItem> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = path.is_dir();
            let size = if is_dir {
                0
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            };
            let item = DirEntryItem { name, path, is_dir, size };
            if is_dir {
                dirs.push(item);
            } else {
                files.push(item);
            }
        }
    }
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    dirs.extend(files);
    dirs
}

struct App {
    font_data: Vec<u8>,
    gpu: Option<GpuState>,
    overlay_bgl: Option<wgpu::BindGroupLayout>,
    scene: Scene,
    selected_file: Option<PathBuf>,
    file_name: String,
    file_size_str: String,
    port: u16,
    is_sharing: bool,
    share_url: String,
    pin_code: String,
    downloads: Arc<Mutex<Vec<String>>>,
    shared_file: Arc<Mutex<Option<(PathBuf, String, String, String, String)>>>,
    stop_flag: Arc<AtomicBool>,
    server_running: bool,
    overlay_dirty: bool,
    last_downloads_len: usize,
    cursor: Vec2,
    start_time: Instant,
    last_frame: Instant,
    // Built-in Liquid Glass file explorer (ported UX from rustyfiles)
    browser_open: bool,
    current_dir: PathBuf,
    dir_entries: Vec<DirEntryItem>,
    browser_scroll: usize,
    places: Vec<(String, PathBuf)>,
    hovered_row: Option<usize>,
    hovered_place: Option<usize>,
    // Settings panel (tabbed per user sketch)
    settings_open: bool,
    settings_tab: usize, // 0 = додаток, 1 = передача файлів, 2 = кастомізація
    lang: u8,            // 0 = Українська, 1 = English, 2 = Русский
    bg_animated: bool,
    glass_physics: bool,
    dark_glass: bool,
    glass_transparency: f32,
    bg_theme: u8, // 0 = Океан, 1 = Фіолетовий, 2 = Смарагд, 3 = Обсидіан
    picking_wallpaper: bool,
    wallpaper_name: String,
    fps_cap: u32, // 0 = unlimited, 30, 60
    bg_needs_render: bool,
    frozen_time: f32,
    // Real transfer speed settings
    buf_size_kb: Arc<std::sync::atomic::AtomicUsize>,
    multi_thread_transfer: Arc<AtomicBool>,
}

fn config_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("wifi-share");
        let _ = std::fs::create_dir_all(&dir);
        return dir.join("config.txt");
    }
    PathBuf::from("wifi-share-config.txt")
}

impl App {
    fn save_config(&self) {
        let data = format!(
            "lang={}\nbg_animated={}\nglass_physics={}\ndark_glass={}\nglass_transparency={}\nbg_theme={}\nfps_cap={}\nbuf_size_kb={}\nmulti_thread={}\n",
            self.lang,
            self.bg_animated,
            self.glass_physics,
            self.dark_glass,
            self.glass_transparency,
            self.bg_theme,
            self.fps_cap,
            self.buf_size_kb.load(Ordering::Relaxed),
            self.multi_thread_transfer.load(Ordering::Relaxed),
        );
        let _ = std::fs::write(config_path(), data);
    }

    fn new() -> Self {
        let font_data = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf")
            .or_else(|_| std::fs::read(r"C:\Windows\Fonts\arial.ttf"))
            .unwrap_or_default();
        let places = quick_places();
        let current_dir = std::env::var("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Downloads"))
            .ok()
            .filter(|p| p.is_dir())
            .or_else(|| std::env::var("USERPROFILE").ok().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(r"C:\"));
        let dir_entries = read_dir_sorted(&current_dir);

        // Defaults (English as primary language)
        let mut lang: u8 = 1;
        let mut bg_animated = true;
        let mut glass_physics = true;
        let mut dark_glass = true;
        let mut glass_transparency: f32 = 0.5;
        let mut bg_theme: u8 = 0;
        let mut fps_cap: u32 = 60;
        let mut buf_size_kb: usize = 256;
        let mut multi_thread = true;

        if let Ok(content) = std::fs::read_to_string(config_path()) {
            for line in content.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    match k.trim() {
                        "lang" => if let Ok(x) = v.trim().parse() { lang = x; },
                        "bg_animated" => if let Ok(x) = v.trim().parse() { bg_animated = x; },
                        "glass_physics" => if let Ok(x) = v.trim().parse() { glass_physics = x; },
                        "dark_glass" => if let Ok(x) = v.trim().parse() { dark_glass = x; },
                        "glass_transparency" => if let Ok(x) = v.trim().parse() { glass_transparency = x; },
                        "bg_theme" => if let Ok(x) = v.trim().parse() { bg_theme = x; },
                        "fps_cap" => if let Ok(x) = v.trim().parse() { fps_cap = x; },
                        "buf_size_kb" => if let Ok(x) = v.trim().parse() { buf_size_kb = x; },
                        "multi_thread" => if let Ok(x) = v.trim().parse() { multi_thread = x; },
                        _ => {}
                    }
                }
            }
        }

        Self {
            font_data,
            gpu: None,
            overlay_bgl: None,
            scene: Scene::new(),
            selected_file: None,
            file_name: String::new(),
            file_size_str: String::new(),
            port: 8080,
            is_sharing: false,
            share_url: String::new(),
            pin_code: String::new(),
            downloads: Arc::new(Mutex::new(Vec::new())),
            shared_file: Arc::new(Mutex::new(None)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            server_running: false,
            overlay_dirty: true,
            last_downloads_len: 0,
            cursor: Vec2::ZERO,
            start_time: Instant::now(),
            last_frame: Instant::now(),
            browser_open: false,
            current_dir,
            dir_entries,
            browser_scroll: 0,
            places,
            hovered_row: None,
            hovered_place: None,
            settings_open: false,
            settings_tab: 0,
            lang,
            bg_animated,
            glass_physics,
            dark_glass,
            glass_transparency,
            bg_theme,
            picking_wallpaper: false,
            wallpaper_name: String::new(),
            fps_cap,
            bg_needs_render: true,
            frozen_time: 0.0,
            buf_size_kb: Arc::new(std::sync::atomic::AtomicUsize::new(buf_size_kb)),
            multi_thread_transfer: Arc::new(AtomicBool::new(multi_thread)),
        }
    }

    fn navigate_to(&mut self, dir: PathBuf) {
        self.dir_entries = read_dir_sorted(&dir);
        self.current_dir = dir;
        self.browser_scroll = 0;
        self.overlay_dirty = true;
    }

    fn rebuild_scene(&mut self, w: f32, h: f32) {
        self.scene = Scene::new();
        self.scene.appearance.dark = self.dark_glass;
        self.scene.appearance.transparency = self.glass_transparency;
        self.scene.physics = self.glass_physics;
        self.bg_needs_render = true;

        if self.settings_open {
            let pad = 28.0;
            let inner_w = (w - pad * 2.0).max(200.0);
            let tab_bar = Rect::new(pad, TITLE_BAR_H + 14.0, inner_w, 66.0);
            self.scene.add(
                Glass::new(tab_bar)
                    .shape(Shape::Rounded(24.0))
                    .material(Material::regular()),
            );
            let tab_gap = 16.0;
            let tab_w = (inner_w - 28.0 - tab_gap * 2.0) / 3.0;
            for i in 0..3 {
                let r = Rect::new(tab_bar.x + 14.0 + i as f32 * (tab_w + tab_gap), tab_bar.y + 11.0, tab_w, 44.0);
                let mat = if self.settings_tab == i {
                    Material::tinted(Color::BLUE)
                } else {
                    Material::clear()
                };
                self.scene.add(Glass::new(r).shape(Shape::Capsule).material(mat).interactive().z(1));
            }
            let content_panel = Rect::new(pad, tab_bar.y + tab_bar.height + 18.0, inner_w, (h - (tab_bar.y + tab_bar.height + 18.0) - pad).max(200.0));
            self.scene.add(
                Glass::new(content_panel)
                    .shape(Shape::Rounded(28.0))
                    .material(Material::regular()),
            );
            let row_count = match self.settings_tab {
                2 => 4,
                0 => 3,
                _ => 2,
            };
            let row_h = if self.settings_tab == 2 { 44.0 } else { 48.0 };
            let row_step = if self.settings_tab == 2 { 52.0 } else { 58.0 };
            for i in 0..row_count {
                let row = Rect::new(content_panel.x + 32.0, content_panel.y + 22.0 + i as f32 * row_step, content_panel.width - 64.0, row_h);
                self.scene.add(
                    Glass::new(row)
                        .shape(Shape::Capsule)
                        .material(Material::clear())
                        .interactive()
                        .z(1),
                );
            }
            let close_btn = Rect::new(w * 0.5 - 86.0, content_panel.y + content_panel.height - 54.0, 172.0, 40.0);
            self.scene.add(
                Glass::new(close_btn)
                    .shape(Shape::Capsule)
                    .material(Material::tinted(Color::BLUE))
                    .interactive()
                    .z(1),
            );
            self.overlay_dirty = true;
            return;
        }

        if self.browser_open {
            let panel = Rect::new(28.0, 28.0, (w - 56.0).max(200.0), (h - 56.0).max(200.0));
            self.scene.add(
                Glass::new(panel)
                    .shape(Shape::Rounded(28.0))
                    .material(Material::regular()),
            );
            let back_btn = Rect::new(46.0, 44.0, 118.0, 42.0);
            let close_btn = Rect::new(w - 164.0, 44.0, 118.0, 42.0);
            self.scene.add(
                Glass::new(back_btn)
                    .shape(Shape::Capsule)
                    .material(Material::clear())
                    .interactive()
                    .z(1),
            );
            self.scene.add(
                Glass::new(close_btn)
                    .shape(Shape::Capsule)
                    .material(Material::tinted(Color::hex(0xEF4444)))
                    .interactive()
                    .z(1),
            );
            self.overlay_dirty = true;
            return;
        }

        let lay = Layout::compute(w, h);

        self.scene.add(
            Glass::new(lay.top_card)
                .shape(Shape::Rounded(28.0))
                .material(Material::regular()),
        );
        self.scene.add(
            Glass::new(lay.pick_btn)
                .shape(Shape::Capsule)
                .material(if self.selected_file.is_some() {
                    Material::tinted(Color::BLUE)
                } else {
                    Material::clear()
                })
                .interactive()
                .z(1),
        );
        self.scene.add(
            Glass::new(lay.qr_card)
                .shape(Shape::Rounded(28.0))
                .material(Material::regular()),
        );
        self.scene.add(
            Glass::new(lay.devices_card)
                .shape(Shape::Rounded(28.0))
                .material(Material::regular()),
        );
        self.overlay_dirty = true;
    }

    fn start_server(&mut self) {
        let Some(file_path) = self.selected_file.clone() else { return };
        let pin = generate_pin();
        self.pin_code = pin.clone();
        let html_page = render_page(&self.file_name, &self.file_size_str, None);
        if let Ok(mut sf) = self.shared_file.lock() {
            *sf = Some((file_path, self.file_name.clone(), self.file_size_str.clone(), html_page, pin));
        }
        if let Ok(mut list) = self.downloads.lock() {
            list.clear();
        }
        self.last_downloads_len = 0;

        let ip = local_ip()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "127.0.0.1".to_string());
        self.share_url = format!("http://{}:{}/", ip, self.port);
        self.is_sharing = true;
        self.overlay_dirty = true;

        if self.server_running {
            return;
        }

        let bind_addr = format!("0.0.0.0:{}", self.port);
        let server = match Server::http(&bind_addr) {
            Ok(s) => s,
            Err(_) => {
                // Fallback to port 0 (any free port) if 8080 is busy
                match Server::http("0.0.0.0:0") {
                    Ok(s) => s,
                    Err(_) => return,
                }
            }
        };
        if let Some(addr) = server.server_addr().to_ip() {
            self.port = addr.port();
            self.share_url = format!("http://{}:{}/", ip, self.port);
        }

        self.server_running = true;
        let stop_flag = self.stop_flag.clone();
        let downloads = self.downloads.clone();
        let shared_file = self.shared_file.clone();
        let buf_size_kb = self.buf_size_kb.clone();
        let multi_thread = self.multi_thread_transfer.clone();

        thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match server.recv_timeout(Duration::from_millis(250)) {
                    Ok(Some(request)) => {
                        let client = parse_device_name(&request);
                        if request.url() == "/favicon.ico" {
                            let _ = request.respond(Response::empty(404));
                            continue;
                        }
                        let current = shared_file.lock().ok().and_then(|g| g.clone());
                        let Some((path, fname, fsize, html, pin)) = current else {
                            let _ = request.respond(Response::empty(404));
                            continue;
                        };
                        let buf_bytes = buf_size_kb.load(Ordering::Relaxed) * 1024;
                        let parallel = multi_thread.load(Ordering::Relaxed);
                        let downloads_c = downloads.clone();

                        let handle = move || {
                            let url = request.url().to_string();
                            if url.starts_with("/download") {
                                let provided_code = url
                                    .split('?')
                                    .nth(1)
                                    .and_then(|q| {
                                        q.split('&')
                                            .find_map(|pair| pair.strip_prefix("code="))
                                    })
                                    .unwrap_or("");
                                if provided_code != pin {
                                    let err_page = render_page(&fname, &fsize, Some("Invalid confirmation code. Please check the app."));
                                    let mut response = Response::from_string(err_page)
                                        .with_status_code(tiny_http::StatusCode(403));
                                    if let Ok(h) = Header::from_bytes(
                                        &b"Content-Type"[..],
                                        &b"text/html; charset=utf-8"[..],
                                    ) {
                                        response.add_header(h);
                                    }
                                    let _ = request.respond(response);
                                    return;
                                }
                                match File::open(&path) {
                                    Ok(file) => {
                                        let file_len = file.metadata().ok().map(|m| m.len());
                                        let reader = std::io::BufReader::with_capacity(buf_bytes, file);
                                        let mut headers = Vec::new();
                                        let disp = format!(
                                            "attachment; filename=\"{}\"",
                                            fname.replace('"', "")
                                        );
                                        if let Ok(h) = Header::from_bytes(
                                            &b"Content-Disposition"[..],
                                            disp.as_bytes(),
                                        ) {
                                            headers.push(h);
                                        }
                                        if let Ok(h) = Header::from_bytes(
                                            &b"Content-Type"[..],
                                            &b"application/octet-stream"[..],
                                        ) {
                                            headers.push(h);
                                        }
                                        let response = Response::new(
                                            tiny_http::StatusCode(200),
                                            headers,
                                            reader,
                                            file_len.map(|l| l as usize),
                                            None,
                                        );
                                        if request.respond(response).is_ok() {
                                            if let Ok(mut list) = downloads_c.lock() {
                                                list.push(client);
                                            }
                                        }
                                    }
                                    Err(_) => {
                                        let _ = request.respond(Response::empty(500));
                                    }
                                }
                            } else {
                                let mut response = Response::from_string(html);
                                if let Ok(h) = Header::from_bytes(
                                    &b"Content-Type"[..],
                                    &b"text/html; charset=utf-8"[..],
                                ) {
                                    response.add_header(h);
                                }
                                let _ = request.respond(response);
                            }
                        };

                        if parallel {
                            thread::spawn(handle);
                        } else {
                            handle();
                        }
                    }
                    Ok(None) => continue,
                    Err(_) => break,
                }
            }
        });
    }

    fn upload_overlay(&mut self) {
        let Some(gpu) = &self.gpu else { return };
        let w = gpu.config.width.max(1);
        let h = gpu.config.height.max(1);
        let scale = gpu.window.scale_factor() as f32;
        let lw = w as f32 / scale;
        let lh = h as f32 / scale;
        let lay = Layout::compute(lw, lh);

        let mut buf = vec![0u8; (w * h * 4) as usize];
        let devices = self.downloads.lock().map(|l| l.clone()).unwrap_or_default();
        self.last_downloads_len = devices.len();

        if let Ok(font) = FontRef::try_from_slice(&self.font_data) {
            // Custom Liquid Glass Title Bar
            fill_rect_alpha(
                &mut buf, w, h, 0.0, 0.0, w as f32, TITLE_BAR_H * scale,
                [10, 14, 28, 120],
            );
            fill_rect_alpha(
                &mut buf, w, h, 0.0, (TITLE_BAR_H - 1.0) * scale, w as f32, 1.0 * scale,
                [255, 255, 255, 36],
            );
            draw_text_left(
                &mut buf, w, h, &font, "Wi-Fi Share", 14.5 * scale,
                16.0 * scale, 10.0 * scale, (lw - 150.0) * scale, [245, 248, 255, 245],
            );

            let (set_r, min_r, max_r, close_r) = title_btn_rects(lw);
            if contains(set_r, self.cursor) {
                fill_rect_alpha(&mut buf, w, h, set_r.x * scale, 0.0, set_r.width * scale, TITLE_BAR_H * scale, [255, 255, 255, 36]);
            }
            if contains(min_r, self.cursor) {
                fill_rect_alpha(&mut buf, w, h, min_r.x * scale, 0.0, min_r.width * scale, TITLE_BAR_H * scale, [255, 255, 255, 36]);
            }
            if contains(max_r, self.cursor) {
                fill_rect_alpha(&mut buf, w, h, max_r.x * scale, 0.0, max_r.width * scale, TITLE_BAR_H * scale, [255, 255, 255, 36]);
            }
            if contains(close_r, self.cursor) {
                fill_rect_alpha(&mut buf, w, h, close_r.x * scale, 0.0, close_r.width * scale, TITLE_BAR_H * scale, [239, 68, 68, 210]);
            }
            draw_text_centered(&mut buf, w, h, &font, "⚙", 15.0 * scale, (set_r.x + 22.0) * scale, 9.0 * scale, [255, 255, 255, 240]);
            draw_text_centered(&mut buf, w, h, &font, "—", 14.0 * scale, (min_r.x + 22.0) * scale, 10.0 * scale, [255, 255, 255, 240]);
            draw_text_centered(&mut buf, w, h, &font, "□", 14.0 * scale, (max_r.x + 22.0) * scale, 9.0 * scale, [255, 255, 255, 240]);
            draw_text_centered(&mut buf, w, h, &font, "×", 17.0 * scale, (close_r.x + 22.0) * scale, 7.0 * scale, [255, 255, 255, 250]);

            if self.settings_open {
                let pad = 28.0;
                let inner_w = (lw - pad * 2.0).max(200.0);
                let tab_bar_y = TITLE_BAR_H + 14.0;
                let tab_gap = 16.0;
                let tab_w = (inner_w - 28.0 - tab_gap * 2.0) / 3.0;
                let tabs = match self.lang {
                    1 => ["app", "file transfer", "customization"],
                    2 => ["приложение", "передача файлов", "кастомизация"],
                    _ => ["додаток", "передача файлів", "кастомізація"],
                };
                for (i, title) in tabs.iter().enumerate() {
                    let tx = pad + 14.0 + i as f32 * (tab_w + tab_gap) + tab_w * 0.5;
                    draw_text_centered(&mut buf, w, h, &font, title, 15.5 * scale, tx * scale, (tab_bar_y + 22.0) * scale, [255, 255, 255, 255]);
                }

                let content_y = tab_bar_y + 66.0 + 18.0;
                let content_h = (lh - content_y - pad).max(200.0);
                let cx = w as f32 * 0.5;

                let on_off = |b: bool| match (self.lang, b) {
                    (1, true) => "On",
                    (1, false) => "Off",
                    (2, true) => "Вкл",
                    (2, false) => "Выкл",
                    (_, true) => "Увімк",
                    (_, false) => "Вимк",
                };

                match self.settings_tab {
                    0 => {
                        let fps_lbl = match (self.lang, self.fps_cap) {
                            (1, 30) => "FPS Limit:  30 (eco)",
                            (1, 60) => "FPS Limit:  60 (balanced)",
                            (1, _) => "FPS Limit:  Unlimited",
                            (2, 30) => "Лимит FPS:  30 (экономия)",
                            (2, 60) => "Лимит FPS:  60 (баланс)",
                            (2, _) => "Лимит FPS:  Без лимита",
                            (_, 30) => "Ліміт FPS:  30 (економія)",
                            (_, 60) => "Ліміт FPS:  60 (баланс)",
                            _ => "Ліміт FPS:  Без ліміту",
                        };
                        let ph_lbl = match self.lang {
                            1 => format!("Glass Spring Physics:  {}", on_off(self.glass_physics)),
                            2 => format!("Физика пружин стекла:  {}", on_off(self.glass_physics)),
                            _ => format!("Фізика пружин скла:  {}", on_off(self.glass_physics)),
                        };
                        let lang_lbl = match self.lang {
                            1 => "Language:  English",
                            2 => "Язык:  Русский",
                            _ => "Мова:  Українська",
                        };
                        draw_text_centered(&mut buf, w, h, &font, fps_lbl, 16.5 * scale, cx, (content_y + 34.0) * scale, [255, 255, 255, 250]);
                        draw_text_centered(&mut buf, w, h, &font, &ph_lbl, 16.5 * scale, cx, (content_y + 92.0) * scale, [255, 255, 255, 250]);
                        draw_text_centered(&mut buf, w, h, &font, lang_lbl, 16.5 * scale, cx, (content_y + 150.0) * scale, [165, 225, 255, 255]);
                    }
                    1 => {
                        let kb = self.buf_size_kb.load(Ordering::Relaxed);
                        let sz = if kb >= 1024 {
                            format!("{} MB", kb / 1024)
                        } else {
                            format!("{} KB", kb)
                        };
                        let buf_lbl = match self.lang {
                            1 => format!("Transfer Buffer:  {}", sz),
                            2 => format!("Буфер передачи:  {}", sz),
                            _ => format!("Буфер передачі:  {}", sz),
                        };
                        let mt = self.multi_thread_transfer.load(Ordering::Relaxed);
                        let mt_lbl = match self.lang {
                            1 => format!("Parallel Transfer:  {}", on_off(mt)),
                            2 => format!("Параллельная раздача:  {}", on_off(mt)),
                            _ => format!("Паралельна роздача:  {}", on_off(mt)),
                        };
                        draw_text_centered(&mut buf, w, h, &font, &buf_lbl, 16.5 * scale, cx, (content_y + 34.0) * scale, [165, 225, 255, 255]);
                        draw_text_centered(&mut buf, w, h, &font, &mt_lbl, 16.5 * scale, cx, (content_y + 92.0) * scale, [165, 225, 255, 255]);
                    }
                    _ => {
                        let bg_lbl = match self.lang {
                            1 => format!("Background Animation:  {}", on_off(self.bg_animated)),
                            2 => format!("Анимация фона:  {}", on_off(self.bg_animated)),
                            _ => format!("Анімація фону:  {}", on_off(self.bg_animated)),
                        };
                        let theme_lbl = match (self.lang, self.dark_glass) {
                            (1, true) => "Glass Theme:  Dark",
                            (1, false) => "Glass Theme:  Light",
                            (2, true) => "Тема стекла:  Тёмная",
                            (2, false) => "Тема стекла:  Светлая",
                            (_, true) => "Тема скла:  Темна",
                            (_, false) => "Тема скла:  Світла",
                        };
                        let color_name = match (self.lang, self.bg_theme) {
                            (1, 1) => "Violet",
                            (1, 2) => "Emerald",
                            (1, 3) => "Obsidian",
                            (1, _) => "Ocean",
                            (2, 1) => "Фиолетовый",
                            (2, 2) => "Изумрудный",
                            (2, 3) => "Обсидиан",
                            (2, _) => "Океан",
                            (_, 1) => "Фіолетовий",
                            (_, 2) => "Смарагдовий",
                            (_, 3) => "Обсидіан",
                            _ => "Океан",
                        };
                        let col_lbl = match self.lang {
                            1 => format!("Background Color:  {}", color_name),
                            2 => format!("Цвет фона:  {}", color_name),
                            _ => format!("Колір фону:  {}", color_name),
                        };
                        let wp_lbl = if self.wallpaper_name.is_empty() {
                            match self.lang {
                                1 => "Wallpaper:  Choose image (.png/.jpg)".to_string(),
                                2 => "Обои:  Выбрать изображение (.png/.jpg)".to_string(),
                                _ => "Шпалери:  Обрати зображення (.png/.jpg)".to_string(),
                            }
                        } else {
                            match self.lang {
                                1 => format!("Wallpaper:  {}", self.wallpaper_name),
                                2 => format!("Обои:  {}", self.wallpaper_name),
                                _ => format!("Шпалери:  {}", self.wallpaper_name),
                            }
                        };
                        draw_text_centered(&mut buf, w, h, &font, &bg_lbl, 15.5 * scale, cx, (content_y + 32.0) * scale, [255, 255, 255, 250]);
                        draw_text_centered(&mut buf, w, h, &font, theme_lbl, 15.5 * scale, cx, (content_y + 84.0) * scale, [255, 255, 255, 250]);
                        draw_text_centered(&mut buf, w, h, &font, &col_lbl, 15.5 * scale, cx, (content_y + 136.0) * scale, [165, 225, 255, 255]);
                        draw_text_centered(&mut buf, w, h, &font, &wp_lbl, 15.5 * scale, cx, (content_y + 188.0) * scale, [165, 225, 255, 255]);
                    }
                }
                let done_lbl = match self.lang {
                    1 => "Done",
                    2 => "Готово",
                    _ => "Готово",
                };
                draw_text_centered(&mut buf, w, h, &font, done_lbl, 16.5 * scale, cx, (content_y + content_h - 45.0) * scale, [255, 255, 255, 255]);
            } else if self.browser_open {
                let cx = w as f32 * 0.5;
                let sidebar_w = 188.0;
                let list_x = sidebar_w + 26.0;
                let right_edge = (lw - 44.0) * scale;

                // Header buttons & path bar
                draw_text_centered(
                    &mut buf, w, h, &font, "← Назад", 16.5 * scale,
                    105.0 * scale, 53.0 * scale, [255, 255, 255, 255],
                );
                draw_text_centered(
                    &mut buf, w, h, &font, "Закрити", 16.5 * scale,
                    (lw - 105.0) * scale, 53.0 * scale, [255, 255, 255, 255],
                );
                let path_str = self.current_dir.to_string_lossy();
                let short_path = if path_str.chars().count() > 40 {
                    let tail: String = path_str.chars().rev().take(37).collect::<Vec<_>>().into_iter().rev().collect();
                    format!("...{}", tail)
                } else {
                    path_str.to_string()
                };
                draw_text_centered(
                    &mut buf, w, h, &font, &short_path, 15.5 * scale,
                    cx, 54.0 * scale, [215, 235, 255, 240],
                );

                // Divider between sidebar and file list
                fill_rect_alpha(
                    &mut buf, w, h,
                    (sidebar_w + 10.0) * scale, 100.0 * scale,
                    1.0 * scale, (lh - 140.0) * scale,
                    [255, 255, 255, 48],
                );

                // Left sidebar: quick places
                let place_row_h = 36.0;
                for (i, (label, _)) in self.places.iter().enumerate() {
                    let y = 104.0 + i as f32 * place_row_h;
                    if y + place_row_h > lh - 36.0 {
                        break;
                    }
                    if self.hovered_place == Some(i) {
                        fill_rect_alpha(
                            &mut buf, w, h,
                            40.0 * scale, y * scale,
                            (sidebar_w - 40.0) * scale, (place_row_h - 4.0) * scale,
                            [255, 255, 255, 34],
                        );
                    }
                    let is_active = self.current_dir == self.places[i].1;
                    let col = if is_active {
                        [125, 211, 252, 255]
                    } else {
                        [235, 242, 252, 235]
                    };
                    draw_text_left(
                        &mut buf, w, h, &font, label, 15.5 * scale,
                        50.0 * scale, (y + 6.0) * scale,
                        (sidebar_w + 2.0) * scale, col,
                    );
                }

                // Right file list: left-aligned name, right-aligned size, hover highlight
                let row_h = 36.0;
                let start_y = 104.0;
                let max_rows = ((lh - start_y - 40.0) / row_h).max(1.0) as usize;
                for (idx, item) in self
                    .dir_entries
                    .iter()
                    .skip(self.browser_scroll)
                    .take(max_rows)
                    .enumerate()
                {
                    let y = start_y + idx as f32 * row_h;
                    if self.hovered_row == Some(idx) {
                        fill_rect_alpha(
                            &mut buf, w, h,
                            (list_x - 8.0) * scale, y * scale,
                            (lw - list_x - 32.0) * scale, (row_h - 2.0) * scale,
                            [255, 255, 255, 38],
                        );
                    }
                    let prefix = if item.is_dir { "▸ " } else { "" };
                    let name_text = format!("{}{}", prefix, item.name);
                    let color = if item.is_dir {
                        [147, 215, 255, 255]
                    } else {
                        [255, 255, 255, 248]
                    };
                    let size_reserve = if item.is_dir { 20.0 } else { 96.0 };
                    draw_text_left(
                        &mut buf, w, h, &font, &name_text, 16.0 * scale,
                        list_x * scale, (y + 7.0) * scale,
                        right_edge - size_reserve * scale, color,
                    );
                    if !item.is_dir {
                        let sz = format_size(item.size);
                        draw_text_left(
                            &mut buf, w, h, &font, &sz, 13.5 * scale,
                            right_edge - 82.0 * scale, (y + 9.0) * scale,
                            right_edge, [205, 222, 240, 215],
                        );
                    }
                }
            } else {
                let btn_cx = (lay.pick_btn.x + lay.pick_btn.width * 0.5) * scale;
                let btn_label = if self.selected_file.is_some() {
                    format!("{}  ({})", self.file_name, self.file_size_str)
                } else {
                    match self.lang {
                        1 => "Choose file".to_string(),
                        2 => "Выбрать файл".to_string(),
                        _ => "Обрати файл".to_string(),
                    }
                };
                draw_text_centered(
                    &mut buf, w, h, &font, &btn_label, 22.0 * scale,
                    btn_cx, (lay.pick_btn.y + 13.0) * scale, [255, 255, 255, 255],
                );

                let qr_cx = (lay.qr_card.x + lay.qr_card.width * 0.5) * scale;
                if !self.is_sharing {
                    let qr_hint = match self.lang {
                        1 => "QR code will appear here",
                        2 => "QR-код появится здесь",
                        _ => "QR-код з'явиться тут",
                    };
                    draw_text_centered(
                        &mut buf, w, h, &font, qr_hint, 17.0 * scale,
                        qr_cx, (lay.qr_card.y + lay.qr_card.height * 0.5 - 12.0) * scale,
                        [225, 236, 248, 225],
                    );
                }

                let dev_cx = (lay.devices_card.x + lay.devices_card.width * 0.5) * scale;
                let dev_title = match self.lang {
                    1 => "Downloaded by",
                    2 => "Скачали файл",
                    _ => "Завантажили файл",
                };
                draw_text_centered(
                    &mut buf, w, h, &font, dev_title, 20.0 * scale,
                    dev_cx, (lay.devices_card.y + 20.0) * scale, [255, 255, 255, 255],
                );
                if self.is_sharing && !self.pin_code.is_empty() {
                    let pin_lbl = match self.lang {
                        1 => format!("PIN code:  {}", self.pin_code),
                        2 => format!("Код подтверждения:  {}", self.pin_code),
                        _ => format!("Код підтвердження:  {}", self.pin_code),
                    };
                    draw_text_centered(
                        &mut buf, w, h, &font, &pin_lbl, 19.0 * scale,
                        dev_cx, (lay.devices_card.y + 54.0) * scale, [125, 211, 252, 255],
                    );
                }

                if devices.is_empty() {
                    let empty_lbl = match self.lang {
                        1 => "No downloads yet",
                        2 => "Пока никто не скачал",
                        _ => "Поки що ніхто не скачав",
                    };
                    draw_text_centered(
                        &mut buf, w, h, &font, empty_lbl, 17.0 * scale,
                        dev_cx, (lay.devices_card.y + lay.devices_card.height * 0.5 + 14.0) * scale,
                        [210, 226, 242, 210],
                    );
                } else {
                    for (i, d) in devices.iter().rev().take(5).enumerate() {
                        let y = (lay.devices_card.y + 94.0 + i as f32 * 34.0) * scale;
                        let line = format!("• {}", d);
                        draw_text_centered(
                            &mut buf, w, h, &font, &line, 17.0 * scale,
                            dev_cx, y, [235, 245, 255, 250],
                        );
                    }
                }
            }
        }

        if !self.settings_open && !self.browser_open && self.is_sharing && !self.share_url.is_empty() {
            draw_qr(&mut buf, w, h, lay.qr_card, scale, &self.share_url);
        }

        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &gpu.overlay_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &buf,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.overlay_dirty = false;
    }

    fn init_gpu(&mut self, event_loop: &ActiveEventLoop) {
        let attrs = Window::default_attributes()
            .with_title("Wi-Fi Share — Liquid Glass")
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(760.0, 500.0))
            .with_min_inner_size(LogicalSize::new(620.0, 420.0));
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));

        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone()).expect("surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("GPU adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("GPU device");

        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            color_space: Default::default(),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let renderer = Renderer::new(&device, format);

        let bg_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bg"),
            source: wgpu::ShaderSource::Wgsl(BG_WGSL.into()),
        });
        let bg_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bg-u"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bg_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bg-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bg_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bg-bg"),
            layout: &bg_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: bg_uniforms.as_entire_binding() }],
        });
        let bg_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bg-pl"),
            bind_group_layouts: &[Some(&bg_bgl)],
            immediate_size: 0,
        });
        let bg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bg-pipe"),
            layout: Some(&bg_pl),
            vertex: wgpu::VertexState { module: &bg_shader, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &bg_shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let overlay_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay"),
            source: wgpu::ShaderSource::Wgsl(OVERLAY_WGSL.into()),
        });
        let overlay_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let overlay_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ov-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let (overlay_tex, overlay_group) = create_overlay_texture(&device, &overlay_bgl, &overlay_sampler, config.width, config.height);
        let overlay_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ov-pl"),
            bind_group_layouts: &[Some(&overlay_bgl)],
            immediate_size: 0,
        });
        let overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ov-pipe"),
            layout: Some(&overlay_pl),
            vertex: wgpu::VertexState { module: &overlay_shader, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &overlay_shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let content_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("content"),
            size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let content_view = content_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let scale = window.scale_factor() as f32;
        self.rebuild_scene(config.width as f32 / scale, config.height as f32 / scale);

        self.overlay_bgl = Some(overlay_bgl);
        self.gpu = Some(GpuState {
            window,
            surface,
            device,
            queue,
            config,
            renderer,
            bg_pipeline,
            bg_group,
            bg_uniforms,
            overlay_pipeline,
            overlay_sampler,
            overlay_tex,
            overlay_group,
            content_tex,
            content_view,
        });
        self.overlay_dirty = true;
    }

    fn render_frame(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_frame).as_secs_f32();
        if self.fps_cap > 0 {
            let min_dt = 1.0 / self.fps_cap as f32;
            if elapsed < min_dt {
                if let Some(gpu) = &self.gpu {
                    gpu.window.request_redraw();
                }
                return;
            }
        }
        let dt = elapsed.min(0.05);
        self.last_frame = now;
        let _ = self.scene.update(dt);

        if let Ok(list) = self.downloads.lock() {
            if list.len() != self.last_downloads_len {
                self.overlay_dirty = true;
            }
        }
        if self.overlay_dirty {
            self.upload_overlay();
        }

        let Some(gpu) = &mut self.gpu else { return };
        let t = if self.bg_animated {
            self.frozen_time = self.start_time.elapsed().as_secs_f32();
            self.frozen_time
        } else {
            self.frozen_time
        };
        let content_changed = self.bg_animated || self.bg_needs_render;
        self.bg_needs_render = false;

        let uniforms: [f32; 4] = [gpu.config.width as f32, gpu.config.height as f32, t, self.bg_theme as f32];
        let mut raw = [0u8; 16];
        for (i, v) in uniforms.iter().enumerate() {
            raw[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        gpu.queue.write_buffer(&gpu.bg_uniforms, 0, &raw);

        let output = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            _ => return,
        };
        let target_view = output.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());

        // 1. Render gradient background only when animated or resized
        if content_changed {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bg-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &gpu.content_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&gpu.bg_pipeline);
            pass.set_bind_group(0, &gpu.bg_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // 2. Render real Liquid Glass shapes on top of content (reuses blur pyramid when content_changed == false!)
        let scale = gpu.window.scale_factor() as f32;
        gpu.renderer.render(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &Frame {
                content: &gpu.content_view,
                target: &target_view,
                size: (gpu.config.width, gpu.config.height),
                scale,
                content_changed,
            },
            &self.scene,
        );

        // 3. Draw crisp text & QR overlay on top
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ov-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&gpu.overlay_pipeline);
            pass.set_bind_group(0, &gpu.overlay_group, &[]);
            pass.draw(0..3, 0..1);
        }

        gpu.queue.submit([encoder.finish()]);
        gpu.queue.present(output);
        gpu.window.request_redraw();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() {
            self.init_gpu(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.stop_flag.store(true, Ordering::SeqCst);
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                let (w, h, scale) = if let (Some(gpu), Some(bgl)) = (&mut self.gpu, &self.overlay_bgl) {
                    gpu.config.width = new_size.width.max(1);
                    gpu.config.height = new_size.height.max(1);
                    gpu.surface.configure(&gpu.device, &gpu.config);
                    gpu.content_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("content"),
                        size: wgpu::Extent3d { width: gpu.config.width, height: gpu.config.height, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: gpu.config.format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    });
                    gpu.content_view = gpu.content_tex.create_view(&wgpu::TextureViewDescriptor::default());
                    let (ot, og) = create_overlay_texture(&gpu.device, bgl, &gpu.overlay_sampler, gpu.config.width, gpu.config.height);
                    gpu.overlay_tex = ot;
                    gpu.overlay_group = og;
                    let s = gpu.window.scale_factor() as f32;
                    (gpu.config.width as f32 / s, gpu.config.height as f32 / s, s)
                } else {
                    return;
                };
                let _ = scale;
                self.rebuild_scene(w, h);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self.gpu.as_ref().map(|g| g.window.scale_factor() as f32).unwrap_or(1.0);
                self.cursor = Vec2::new(position.x as f32 / scale, position.y as f32 / scale);
                self.scene.pointer_move(self.cursor);

                if self.browser_open {
                    let sidebar_w = 188.0;
                    let new_place = if self.cursor.x >= 40.0 && self.cursor.x <= sidebar_w && self.cursor.y >= 104.0 {
                        let i = ((self.cursor.y - 104.0) / 36.0) as usize;
                        if i < self.places.len() { Some(i) } else { None }
                    } else {
                        None
                    };
                    let new_row = if self.cursor.x >= sidebar_w + 18.0 && self.cursor.y >= 104.0 {
                        let i = ((self.cursor.y - 104.0) / 36.0) as usize;
                        if self.browser_scroll + i < self.dir_entries.len() { Some(i) } else { None }
                    } else {
                        None
                    };
                    if new_place != self.hovered_place || new_row != self.hovered_row {
                        self.hovered_place = new_place;
                        self.hovered_row = new_row;
                        self.overlay_dirty = true;
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.browser_open {
                    let dy = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(p) => (p.y / 24.0) as f32,
                    };
                    if dy < 0.0 {
                        let max_scroll = self.dir_entries.len().saturating_sub(1);
                        self.browser_scroll = (self.browser_scroll + 2).min(max_scroll);
                    } else if dy > 0.0 {
                        self.browser_scroll = self.browser_scroll.saturating_sub(2);
                    }
                    self.overlay_dirty = true;
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => match state {
                ElementState::Pressed => {
                    if let Some(gpu) = &self.gpu {
                        let scale = gpu.window.scale_factor() as f32;
                        let lw = gpu.config.width as f32 / scale;
                        let lh = gpu.config.height as f32 / scale;
                        let (set_r, min_r, max_r, close_r) = title_btn_rects(lw);
                        if self.cursor.y <= TITLE_BAR_H {
                            if contains(close_r, self.cursor) {
                                self.stop_flag.store(true, Ordering::SeqCst);
                                event_loop.exit();
                                return;
                            } else if contains(min_r, self.cursor) {
                                gpu.window.set_minimized(true);
                                return;
                            } else if contains(max_r, self.cursor) {
                                gpu.window.set_maximized(!gpu.window.is_maximized());
                                return;
                            } else if contains(set_r, self.cursor) {
                                self.settings_open = !self.settings_open;
                                self.browser_open = false;
                                self.rebuild_scene(lw, lh);
                                return;
                            } else {
                                let _ = gpu.window.drag_window();
                                return;
                            }
                        }
                    }
                    self.scene.pointer_down(self.cursor);
                }
                ElementState::Released => {
                    self.scene.pointer_up();
                    if let Some(gpu) = &self.gpu {
                        let scale = gpu.window.scale_factor() as f32;
                        let lw = gpu.config.width as f32 / scale;
                        let lh = gpu.config.height as f32 / scale;

                        if self.settings_open {
                            let pad = 28.0;
                            let inner_w = (lw - pad * 2.0).max(200.0);
                            let tab_bar_y = TITLE_BAR_H + 14.0;
                            let tab_gap = 16.0;
                            let tab_w = (inner_w - 28.0 - tab_gap * 2.0) / 3.0;
                            let mut switched = false;
                            for i in 0..3 {
                                let r = Rect::new(pad + 14.0 + i as f32 * (tab_w + tab_gap), tab_bar_y + 11.0, tab_w, 44.0);
                                if contains(r, self.cursor) {
                                    self.settings_tab = i;
                                    switched = true;
                                }
                            }
                            if switched {
                                self.rebuild_scene(lw, lh);
                                return;
                            }

                            let content_y = tab_bar_y + 66.0 + 18.0;
                            let content_h = (lh - content_y - pad).max(200.0);
                            let row = |i: usize| Rect::new(pad + 32.0, content_y + 22.0 + i as f32 * 58.0, inner_w - 64.0, 48.0);
                            let close_btn = Rect::new(lw * 0.5 - 86.0, content_y + content_h - 54.0, 172.0, 40.0);

                            if contains(close_btn, self.cursor) {
                                self.settings_open = false;
                                self.rebuild_scene(lw, lh);
                                return;
                            }

                            match self.settings_tab {
                                0 => {
                                    if contains(row(0), self.cursor) {
                                        self.fps_cap = match self.fps_cap { 30 => 60, 60 => 0, _ => 30 };
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    } else if contains(row(1), self.cursor) {
                                        self.glass_physics = !self.glass_physics;
                                        self.scene.physics = self.glass_physics;
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    } else if contains(row(2), self.cursor) {
                                        self.lang = (self.lang + 1) % 3;
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    }
                                }
                                1 => {
                                    if contains(row(0), self.cursor) {
                                        let next = match self.buf_size_kb.load(Ordering::Relaxed) {
                                            64 => 256,
                                            256 => 1024,
                                            1024 => 4096,
                                            _ => 64,
                                        };
                                        self.buf_size_kb.store(next, Ordering::Relaxed);
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    } else if contains(row(1), self.cursor) {
                                        let cur = self.multi_thread_transfer.load(Ordering::Relaxed);
                                        self.multi_thread_transfer.store(!cur, Ordering::Relaxed);
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    }
                                }
                                _ => {
                                    let crow = |i: usize| Rect::new(pad + 32.0, content_y + 22.0 + i as f32 * 52.0, inner_w - 64.0, 44.0);
                                    if contains(crow(0), self.cursor) {
                                        self.bg_animated = !self.bg_animated;
                                        self.bg_needs_render = true;
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    } else if contains(crow(1), self.cursor) {
                                        self.dark_glass = !self.dark_glass;
                                        self.scene.appearance.dark = self.dark_glass;
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    } else if contains(crow(2), self.cursor) {
                                        self.bg_theme = (self.bg_theme + 1) % 4;
                                        self.wallpaper_name.clear();
                                        self.bg_needs_render = true;
                                        self.save_config();
                                        self.overlay_dirty = true;
                                    } else if contains(crow(3), self.cursor) {
                                        self.picking_wallpaper = true;
                                        self.settings_open = false;
                                        self.browser_open = true;
                                        self.browser_scroll = 0;
                                        self.dir_entries = read_dir_sorted(&self.current_dir);
                                        self.rebuild_scene(lw, lh);
                                    }
                                }
                            }
                        } else if self.browser_open {
                            let back_btn = Rect::new(46.0, 44.0, 118.0, 42.0);
                            let close_btn = Rect::new(lw - 164.0, 44.0, 118.0, 42.0);
                            let sidebar_w = 188.0;
                            if contains(back_btn, self.cursor) {
                                if let Some(parent) = self.current_dir.parent().map(PathBuf::from) {
                                    self.navigate_to(parent);
                                }
                            } else if contains(close_btn, self.cursor) {
                                self.browser_open = false;
                                self.rebuild_scene(lw, lh);
                            } else if self.cursor.x >= 40.0 && self.cursor.x <= sidebar_w && self.cursor.y >= 104.0 {
                                let i = ((self.cursor.y - 104.0) / 36.0) as usize;
                                if let Some((_, p)) = self.places.get(i).cloned() {
                                    self.navigate_to(p);
                                }
                            } else if self.cursor.x >= sidebar_w + 18.0 && self.cursor.y >= 104.0 && self.cursor.y <= lh - 36.0 {
                                let row_idx = ((self.cursor.y - 104.0) / 36.0) as usize;
                                if let Some(item) = self.dir_entries.get(self.browser_scroll + row_idx).cloned() {
                                    if item.is_dir {
                                        self.navigate_to(item.path);
                                    } else if self.picking_wallpaper {
                                        self.picking_wallpaper = false;
                                        self.wallpaper_name = item.name;
                                        self.browser_open = false;
                                        self.settings_open = true;
                                        self.settings_tab = 2;
                                        self.bg_needs_render = true;
                                        self.rebuild_scene(lw, lh);
                                    } else {
                                        self.file_name = item.name;
                                        self.file_size_str = format_size(item.size);
                                        self.selected_file = Some(item.path);
                                        self.browser_open = false;
                                        self.start_server();
                                        self.rebuild_scene(lw, lh);
                                    }
                                }
                            }
                        } else {
                            let lay = Layout::compute(lw, lh);
                            if contains(lay.pick_btn, self.cursor) {
                                self.browser_open = true;
                                self.browser_scroll = 0;
                                self.dir_entries = read_dir_sorted(&self.current_dir);
                                self.rebuild_scene(lw, lh);
                            }
                        }
                    }
                }
            },
            WindowEvent::RedrawRequested => self.render_frame(),
            _ => {}
        }
    }
}

fn main() {
    let event_loop = EventLoop::new().expect("event loop");
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::new();
    event_loop.run_app(&mut app).expect("run app");
}
