//! Frosted glass for floating headers, pills, menus, and modals: what egui has
//! already drawn beneath a rectangle is blurred in place with an OpenGL
//! Gaussian pass and composited back with vibrancy saturation, optional edge
//! fade, and pixel-accurate SDF rounded-corner masking.
//!
//! Render targets grow monotonically in 64-pixel steps and address their
//! active sub-region in shader coordinates, so frosting several surfaces of
//! different sizes in one frame never reallocates GPU textures.

use std::sync::{Arc, Mutex};

use eframe::egui_glow;
use eframe::glow::{self, HasContext};

use crate::theme::Palette;

/// How much smaller the blurred copy is than the region. Downscaling by 4
/// with two 9-tap passes gives a creamy macOS Liquid Glass blur at less than
/// half the GPU pixel and FBO cost during fast scrolling.
const DOWNSCALE: i32 = 4;
/// Horizontal and vertical passes over the small copy.
const PASSES: usize = 2;
/// How much more saturated the blur is than what it covers, as Apple's
/// Liquid Glass gathers and amplifies the colours behind it.
const SATURATION: f32 = 1.62;
/// Texture capacity step in pixels, avoiding per-frame `glTexImage2D` churn.
const CAPACITY_STEP: i32 = 64;

/// Clipped pixel region to frost, alongside the full unclipped widget bounds
/// so rounded corners stay locked to the widget's true corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrostRegion {
    /// Clipped bottom-left x in framebuffer pixels.
    x: i32,
    /// Clipped bottom-left y in framebuffer pixels.
    y: i32,
    /// Clipped width in pixels.
    w: i32,
    /// Clipped height in pixels.
    h: i32,
    /// Offset from the unclipped widget's bottom-left to `(x, y)`.
    offset_x: i32,
    offset_y: i32,
    /// Full unclipped widget size in pixels.
    full_w: i32,
    full_h: i32,
}

impl FrostRegion {
    fn from_bounds(rect: [i32; 4], clip: [i32; 4]) -> Option<Self> {
        let [rx, ry, rw, rh] = rect;
        let [cx, cy, cw, ch] = clip;
        if rw <= 0 || rh <= 0 || cw <= 0 || ch <= 0 {
            return None;
        }
        let x0 = rx.max(cx).max(0);
        let y0 = ry.max(cy).max(0);
        let x1 = (rx + rw).min(cx + cw);
        let y1 = (ry + rh).min(cy + ch);
        let w = x1 - x0;
        let h = y1 - y0;
        (w > 0 && h > 0).then_some(Self {
            x: x0,
            y: y0,
            w,
            h,
            offset_x: x0 - rx,
            offset_y: y0 - ry,
            full_w: rw,
            full_h: rh,
        })
    }
}

/// A paint callback that frosts `rect`, the bottom `fade` points easing from
/// blurred to sharp.
pub fn shape(rect: egui::Rect, fade: f32) -> egui::Shape {
    frost_callback(rect, fade, 0.0)
}

/// A paint callback that frosts `rect` inside a rounded rectangle of `radius`
/// points, keeping pixels outside the rounded corners sharp.
pub fn rounded(rect: egui::Rect, radius: f32) -> egui::Shape {
    frost_callback(rect, 0.0, radius.max(0.0))
}

/// Complete Apple macOS Liquid Glass surface: soft elevation drop shadow, real
/// OpenGL backdrop blur with optical rim refraction & directional specular rim,
/// translucent tint fill, and crisp outer hairline edge.
pub fn surface(
    palette: &Palette,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
) -> egui::Shape {
    surface_faded(palette, rect, radius, fill, 1.0)
}

/// Like [`surface`], smoothly scaling shadow, tint, and rim opacity by
/// `opacity` (`0.0..=1.0`) for butter-smooth modal and popover fade transitions.
pub fn surface_faded(
    palette: &Palette,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
    opacity: f32,
) -> egui::Shape {
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.005 {
        return egui::Shape::Noop;
    }
    let corner = egui::CornerRadius::from(radius);
    let shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: if palette.dark {
            egui::Color32::from_black_alpha((115.0 * alpha).round() as u8)
        } else {
            egui::Color32::from_black_alpha((36.0 * alpha).round() as u8)
        },
    };
    let rim = if palette.dark {
        egui::Stroke::new(
            1.0,
            egui::Color32::from_white_alpha((44.0 * alpha).round() as u8),
        )
    } else {
        egui::Stroke::new(
            1.0,
            egui::Color32::from_black_alpha((22.0 * alpha).round() as u8),
        )
    };
    let mut shapes = vec![shadow.as_shape(rect, corner).into()];
    if alpha > 0.22 {
        shapes.push(rounded(rect, radius));
    }
    shapes.push(egui::Shape::rect_filled(
        rect,
        corner,
        fill.gamma_multiply(alpha),
    ));
    shapes.push(egui::Shape::rect_stroke(
        rect,
        corner,
        rim,
        egui::StrokeKind::Inside,
    ));
    egui::Shape::Vec(shapes)
}

fn frost_callback(rect: egui::Rect, fade: f32, radius: f32) -> egui::Shape {
    egui::Shape::Callback(egui::PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let ppp = info.pixels_per_point;
            let fade_px = (fade * ppp).round() as i32;
            let radius_px = radius * ppp;
            let gl = painter.gl();
            let mut glass = GLASS.lock().unwrap_or_else(|p| p.into_inner());
            // A window made anew has a new context; the old one took its
            // objects with it. A context that cannot frost is asked once.
            if is_stale(glass.as_ref().map(|(made_for, _)| made_for), gl) {
                // SAFETY: called on the painting thread with its context current.
                *glass = Some((Arc::clone(gl), unsafe { Glass::new(gl) }));
            }
            if let Some((_, Some(glass))) = glass.as_mut() {
                // SAFETY: as above.
                unsafe { glass.frost(gl, &info, fade_px, radius_px) };
            }
        })),
    })
}

/// Whether objects made for `made_for` cannot be used with `context`. The
/// `Arc` is compared, not its address: holding it keeps a closed window's
/// context from being replaced at the same address, which reused its dead
/// framebuffers on a window reopened from the tray (#638).
fn is_stale<T>(made_for: Option<&Arc<T>>, context: &Arc<T>) -> bool {
    made_for.is_none_or(|made_for| !Arc::ptr_eq(made_for, context))
}

/// Rounds `value` up to a positive multiple of [`CAPACITY_STEP`].
fn bucket(value: i32) -> i32 {
    let v = value.max(1);
    ((v + CAPACITY_STEP - 1) / CAPACITY_STEP) * CAPACITY_STEP
}

/// The objects for the current context, kept with it, or nothing where it
/// cannot run them.
static GLASS: Mutex<Option<(Arc<glow::Context>, Option<Glass>)>> = Mutex::new(None);

/// One full-size and two small render targets, and the two programs.
struct BlurUniforms {
    texture: Option<glow::UniformLocation>,
    region: Option<glow::UniformLocation>,
    inv_cap: Option<glow::UniformLocation>,
    dir: Option<glow::UniformLocation>,
}

struct ComposeUniforms {
    sharp: Option<glow::UniformLocation>,
    blur: Option<glow::UniformLocation>,
    clip_size: Option<glow::UniformLocation>,
    offset: Option<glow::UniformLocation>,
    full_size: Option<glow::UniformLocation>,
    sharp_inv_cap: Option<glow::UniformLocation>,
    blur_region: Option<glow::UniformLocation>,
    blur_inv_cap: Option<glow::UniformLocation>,
    fade: Option<glow::UniformLocation>,
    radius: Option<glow::UniformLocation>,
    saturation: Option<glow::UniformLocation>,
}

struct Glass {
    blur: glow::Program,
    blur_u: BlurUniforms,
    compose: glow::Program,
    compose_u: ComposeUniforms,
    vao: glow::VertexArray,
    sharp: Target,
    small: [Target; 2],
}

struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    capacity: (i32, i32),
}

const VERTEX: &str = r"
out vec2 v_uv;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
";

/// Nine taps folded into five linear samples, clamped to the active sub-region
/// of a larger pooled texture so edge samples never bleed into unused texels.
const BLUR: &str = r"
uniform sampler2D u_texture;
uniform vec2 u_region;
uniform vec2 u_inv_cap;
uniform vec2 u_dir;
in vec2 v_uv;
out vec4 o_color;

vec4 tap(vec2 px, vec2 offset) {
    vec2 clamped = clamp(px + offset, vec2(0.5), max(u_region - vec2(0.5), vec2(0.5)));
    return texture(u_texture, clamped * u_inv_cap);
}

void main() {
    vec2 px = v_uv * u_region;
    vec2 near = u_dir * 1.3846153846;
    vec2 far = u_dir * 3.2307692308;
    o_color = tap(px, vec2(0.0)) * 0.2270270270
        + (tap(px, near) + tap(px, -near)) * 0.3162162162
        + (tap(px, far) + tap(px, -far)) * 0.0702702703;
}
";

const COMPOSE: &str = r"
uniform sampler2D u_sharp;
uniform sampler2D u_blur;
uniform vec2 u_clip_size;
uniform vec2 u_offset;
uniform vec2 u_full_size;
uniform vec2 u_sharp_inv_cap;
uniform vec2 u_blur_region;
uniform vec2 u_blur_inv_cap;
uniform float u_fade;
uniform float u_radius;
uniform float u_saturation;
in vec2 v_uv;
out vec4 o_color;
void main() {
    vec2 local_px = v_uv * u_clip_size;
    vec2 sharp_px = clamp(local_px, vec2(0.5), max(u_clip_size - vec2(0.5), vec2(0.5)));
    vec4 sharp = texture(u_sharp, sharp_px * u_sharp_inv_cap);

    vec2 full_px = u_offset + local_px;
    float full_y = full_px.y / max(u_full_size.y, 1.0);
    float frost = u_fade > 0.0 ? smoothstep(0.0, u_fade, full_y) : 1.0;

    vec2 refract_offset = vec2(0.0);
    float glass_light = 0.0;
    if (u_radius > 0.0) {
        float r = min(u_radius, min(u_full_size.x, u_full_size.y) * 0.5);
        vec2 half_size = u_full_size * 0.5;
        vec2 p = full_px - half_size;
        vec2 b = max(half_size - vec2(r), vec2(0.0));
        vec2 d = abs(p) - b;
        float outside = length(max(d, 0.0));
        float inside = min(max(d.x, d.y), 0.0);
        float dist = outside + inside - r;
        frost *= 1.0 - smoothstep(-0.75, 0.75, dist);

        // Analytical outward unit normal of the rounded capsule for Liquid Glass optics.
        vec2 q = max(d, 0.0);
        vec2 sp = vec2(p.x >= 0.0 ? 1.0 : -1.0, p.y >= 0.0 ? 1.0 : -1.0);
        vec2 grad = (outside > 0.001)
            ? (q / outside) * sp
            : ((d.x > d.y) ? vec2(sp.x, 0.0) : vec2(0.0, sp.y));

        // Subtle curved-edge lens refraction near the glass perimeter.
        float rim_zone = smoothstep(-9.0, 0.0, dist);
        refract_offset = -grad * rim_zone * 2.2;

        // Directional Apple macOS 26 Liquid Glass specular rim (top-left + bottom-right caustics)
        // plus soft upper-dome gloss sheen.
        vec2 l1 = normalize(vec2(-0.55, 0.835));
        vec2 l2 = normalize(vec2(0.55, -0.835));
        float rim_band = exp(-abs(dist + 1.0) * 1.05);
        float spec = pow(max(dot(grad, l1), 0.0), 1.55) * 0.36
            + pow(max(dot(grad, l2), 0.0), 2.1) * 0.18
            + 0.06;
        float dome = smoothstep(0.45, 1.0, full_y) * 0.065;
        glass_light = spec * rim_band + dome;
    }

    vec2 blur_px = clamp(v_uv * u_blur_region + refract_offset, vec2(0.5), max(u_blur_region - vec2(0.5), vec2(0.5)));
    vec4 blur = texture(u_blur, blur_px * u_blur_inv_cap);
    float luma = dot(blur.rgb, vec3(0.2126, 0.7152, 0.0722));
    // Colours are premultiplied, so they stay within their alpha.
    blur.rgb = clamp(mix(vec3(luma), blur.rgb, u_saturation), 0.0, blur.a);
    blur.rgb = clamp(blur.rgb + vec3(glass_light * blur.a), 0.0, blur.a);

    o_color = mix(sharp, blur, frost);
}
";

impl Glass {
    /// The programs and an empty vertex array, or nothing where the context
    /// cannot run them; surfaces then fall back cleanly to translucent tint.
    unsafe fn new(gl: &glow::Context) -> Option<Self> {
        let version = egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            log::info!("frosted glass unavailable: {version:?} shaders");
            return None;
        }
        let header = version.version_declaration();
        unsafe {
            let blur = program(gl, header, BLUR)?;
            let compose = program(gl, header, COMPOSE)?;
            let blur_u = BlurUniforms {
                texture: gl.get_uniform_location(blur, "u_texture"),
                region: gl.get_uniform_location(blur, "u_region"),
                inv_cap: gl.get_uniform_location(blur, "u_inv_cap"),
                dir: gl.get_uniform_location(blur, "u_dir"),
            };
            let compose_u = ComposeUniforms {
                sharp: gl.get_uniform_location(compose, "u_sharp"),
                blur: gl.get_uniform_location(compose, "u_blur"),
                clip_size: gl.get_uniform_location(compose, "u_clip_size"),
                offset: gl.get_uniform_location(compose, "u_offset"),
                full_size: gl.get_uniform_location(compose, "u_full_size"),
                sharp_inv_cap: gl.get_uniform_location(compose, "u_sharp_inv_cap"),
                blur_region: gl.get_uniform_location(compose, "u_blur_region"),
                blur_inv_cap: gl.get_uniform_location(compose, "u_blur_inv_cap"),
                fade: gl.get_uniform_location(compose, "u_fade"),
                radius: gl.get_uniform_location(compose, "u_radius"),
                saturation: gl.get_uniform_location(compose, "u_saturation"),
            };
            let vao = gl.create_vertex_array().ok()?;
            Some(Self {
                blur,
                blur_u,
                compose,
                compose_u,
                vao,
                sharp: Target::new(gl)?,
                small: [Target::new(gl)?, Target::new(gl)?],
            })
        }
    }

    /// Blurs the region of the bound framebuffer under `info`'s rectangle.
    unsafe fn frost(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        fade: i32,
        radius: f32,
    ) {
        let region = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        let Some(area) = FrostRegion::from_bounds(
            [
                region.left_px,
                region.from_bottom_px,
                region.width_px,
                region.height_px,
            ],
            [
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            ],
        ) else {
            return;
        };
        let small = ((area.w / DOWNSCALE).max(1), (area.h / DOWNSCALE).max(1));
        unsafe {
            let screen = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            self.sharp.ensure_capacity(gl, (area.w, area.h));
            for target in &mut self.small {
                target.ensure_capacity(gl, small);
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            // Copy sharp pixels and downsampled blur seed into pooled targets.
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, screen);
            for (target, dst_w, dst_h, filter) in [
                (&self.sharp, area.w, area.h, glow::NEAREST),
                (&self.small[0], small.0, small.1, glow::LINEAR),
            ] {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.framebuffer));
                gl.blit_framebuffer(
                    area.x,
                    area.y,
                    area.x + area.w,
                    area.y + area.h,
                    0,
                    0,
                    dst_w,
                    dst_h,
                    glow::COLOR_BUFFER_BIT,
                    filter,
                );
            }
            gl.bind_vertex_array(Some(self.vao));
            gl.use_program(Some(self.blur));
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(self.blur_u.texture.as_ref(), 0);
            gl.uniform_2_f32(
                self.blur_u.region.as_ref(),
                small.0 as f32,
                small.1 as f32,
            );
            gl.viewport(0, 0, small.0, small.1);
            for _ in 0..PASSES {
                for (from, to, direction) in [(0, 1, (1.0, 0.0)), (1, 0, (0.0, 1.0))] {
                    let cap = self.small[from].capacity;
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.small[to].framebuffer));
                    gl.bind_texture(glow::TEXTURE_2D, Some(self.small[from].texture));
                    gl.uniform_2_f32(
                        self.blur_u.inv_cap.as_ref(),
                        1.0 / cap.0 as f32,
                        1.0 / cap.1 as f32,
                    );
                    gl.uniform_2_f32(self.blur_u.dir.as_ref(), direction.0, direction.1);
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
            }
            // Composite back onto the screen within the active clip rect.
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            gl.viewport(area.x, area.y, area.w, area.h);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(area.x, area.y, area.w, area.h);
            gl.use_program(Some(self.compose));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.sharp.texture));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.small[0].texture));
            gl.uniform_1_i32(self.compose_u.sharp.as_ref(), 0);
            gl.uniform_1_i32(self.compose_u.blur.as_ref(), 1);
            gl.uniform_2_f32(
                self.compose_u.clip_size.as_ref(),
                area.w as f32,
                area.h as f32,
            );
            gl.uniform_2_f32(
                self.compose_u.offset.as_ref(),
                area.offset_x as f32,
                area.offset_y as f32,
            );
            gl.uniform_2_f32(
                self.compose_u.full_size.as_ref(),
                area.full_w as f32,
                area.full_h as f32,
            );
            gl.uniform_2_f32(
                self.compose_u.sharp_inv_cap.as_ref(),
                1.0 / self.sharp.capacity.0 as f32,
                1.0 / self.sharp.capacity.1 as f32,
            );
            gl.uniform_2_f32(
                self.compose_u.blur_region.as_ref(),
                small.0 as f32,
                small.1 as f32,
            );
            gl.uniform_2_f32(
                self.compose_u.blur_inv_cap.as_ref(),
                1.0 / self.small[0].capacity.0 as f32,
                1.0 / self.small[0].capacity.1 as f32,
            );
            gl.uniform_1_f32(
                self.compose_u.fade.as_ref(),
                fade as f32 / area.full_h.max(1) as f32,
            );
            gl.uniform_1_f32(self.compose_u.radius.as_ref(), radius);
            gl.uniform_1_f32(self.compose_u.saturation.as_ref(), SATURATION);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            // egui restores the rest of its state after a callback.
        }
    }
}

impl Target {
    unsafe fn new(gl: &glow::Context) -> Option<Self> {
        unsafe {
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (parameter, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            let framebuffer = gl.create_framebuffer().ok()?;
            Some(Self {
                texture,
                framebuffer,
                capacity: (0, 0),
            })
        }
    }

    /// Grows the backing texture monotonically in [`CAPACITY_STEP`] increments
    /// so drawing multiple glass regions per frame never reallocates GPU memory.
    unsafe fn ensure_capacity(&mut self, gl: &glow::Context, needed: (i32, i32)) {
        if needed.0 <= self.capacity.0 && needed.1 <= self.capacity.1 {
            return;
        }
        let next = (
            self.capacity.0.max(bucket(needed.0)),
            self.capacity.1.max(bucket(needed.1)),
        );
        self.capacity = next;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                next.0,
                next.1,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.framebuffer));
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.texture),
                0,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }
}

/// Compiles and links the shared vertex shader with `fragment`.
unsafe fn program(gl: &glow::Context, header: &str, fragment: &str) -> Option<glow::Program> {
    unsafe {
        let program = gl.create_program().ok()?;
        let mut shaders = Vec::new();
        for (kind, source) in [
            (glow::VERTEX_SHADER, VERTEX),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind).ok()?;
            gl.shader_source(shader, &format!("{header}{source}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                log::warn!("frosted glass shader: {}", gl.get_shader_info_log(shader));
                return None;
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        gl.link_program(program);
        for shader in shaders {
            gl.detach_shader(program, shader);
            gl.delete_shader(shader);
        }
        if !gl.get_program_link_status(program) {
            log::warn!(
                "frosted glass program: {}",
                gl.get_program_info_log(program)
            );
            return None;
        }
        Some(program)
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn objects_stay_with_the_context_they_were_made_for() {
        let first = Arc::new(1);
        assert!(is_stale(None, &first));
        assert!(!is_stale(Some(&first), &first));
        assert!(!is_stale(Some(&first), &Arc::clone(&first)));
        // A new context, equal or not, is another one.
        assert!(is_stale(Some(&first), &Arc::new(1)));
    }

    #[test]
    fn frost_region_clips_safely_while_retaining_widget_corners() {
        let clipped = FrostRegion::from_bounds([-20, 10, 200, 80], [0, 0, 150, 500]).unwrap();
        assert_eq!(
            (clipped.x, clipped.y, clipped.w, clipped.h),
            (0, 10, 150, 80)
        );
        assert_eq!((clipped.offset_x, clipped.offset_y), (20, 0));
        assert_eq!((clipped.full_w, clipped.full_h), (200, 80));
        assert_eq!(
            FrostRegion::from_bounds([200, 10, 50, 50], [0, 0, 100, 100]),
            None
        );
    }

    #[test]
    fn capacity_buckets_grow_in_fixed_steps() {
        assert_eq!(bucket(1), 64);
        assert_eq!(bucket(64), 64);
        assert_eq!(bucket(65), 128);
    }
}
