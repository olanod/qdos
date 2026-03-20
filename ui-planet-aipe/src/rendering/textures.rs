use bevy::image::{ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct TexturesPlugin;

impl Plugin for TexturesPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreStartup, generate_textures);
    }
}

// ── Resource holding generated texture handles ──────────────────────────────

/// Shared textures available to all material-spawning systems.
#[derive(Resource)]
pub struct PaperTextures {
    /// Subtle fiber/grain pattern — use as `base_color_texture` on paper materials.
    pub paper_diffuse: Handle<Image>,
    /// Matching normal map derived from the diffuse grain — gives the surface
    /// a tactile paper-fiber bumpiness under directional light.
    pub paper_normal: Handle<Image>,
    /// Coarser canvas/linen weave for the globe background surface.
    pub canvas_diffuse: Handle<Image>,
    /// Cardboard fiber grain overlay — desaturated + brightened from Paper005
    /// color map so it adds visible fiber detail without overpowering space tints.
    pub cardboard_grain: Handle<Image>,
    /// Photo-scanned cardboard normal map (OpenGL convention).
    pub cardboard_normal: Handle<Image>,
    /// Packed metallic-roughness (G=roughness, B=metallic=0) for `StandardMaterial`.
    pub cardboard_metallic_roughness: Handle<Image>,
}

// ── Constants ───────────────────────────────────────────────────────────────

const PAPER_SIZE: u32 = 256;
const CANVAS_SIZE: u32 = 256;

/// How much the paper grain varies from the base brightness (0.0–1.0).
/// Kept very low so the texture adds subtle life without overpowering
/// the space tint colors.
const PAPER_GRAIN_STRENGTH: f32 = 0.06;

/// The coarser canvas weave is a bit stronger.
const CANVAS_GRAIN_STRENGTH: f32 = 0.09;

/// Normal map bump intensity — higher = deeper apparent fiber relief.
const NORMAL_STRENGTH: f32 = 0.9;

// ── System ──────────────────────────────────────────────────────────────────

fn generate_textures(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    asset_server: Res<AssetServer>,
) {
    let paper_pixels = generate_paper_grain(PAPER_SIZE, PAPER_GRAIN_STRENGTH, 42);
    let paper_diffuse = images.add(pixels_to_image(&paper_pixels, PAPER_SIZE));

    let paper_normal = images.add(normal_map_from_heightmap(
        &paper_pixels,
        PAPER_SIZE,
        NORMAL_STRENGTH,
    ));

    let canvas_pixels = generate_canvas_weave(CANVAS_SIZE, CANVAS_GRAIN_STRENGTH, 137);
    let canvas_diffuse = images.add(pixels_to_image(&canvas_pixels, CANVAS_SIZE));

    // Photo-scanned cardboard PBR set (Paper005, ambientCG CC0).
    // All three textures tile across the space platform, so use Repeat wrapping.
    let repeat_sampler = ImageSamplerDescriptor {
        address_mode_u: bevy::image::ImageAddressMode::Repeat,
        address_mode_v: bevy::image::ImageAddressMode::Repeat,
        ..default()
    };
    let rs = repeat_sampler.clone();
    let cardboard_grain = asset_server.load_with_settings(
        "textures/paper003_grain.jpg",
        move |s: &mut ImageLoaderSettings| {
            s.sampler = ImageSampler::Descriptor(rs.clone());
        },
    );
    // Normal map must be loaded as linear (not sRGB) so normals aren't
    // gamma-warped to near-flat.
    let rs = repeat_sampler.clone();
    let cardboard_normal = asset_server.load_with_settings(
        "textures/paper003_normal.jpg",
        move |s: &mut ImageLoaderSettings| {
            s.sampler = ImageSampler::Descriptor(rs.clone());
            s.is_srgb = false;
        },
    );
    // Metallic-roughness is also linear data.
    let rs = repeat_sampler.clone();
    let cardboard_metallic_roughness = asset_server.load_with_settings(
        "textures/paper003_metallic_roughness.png",
        move |s: &mut ImageLoaderSettings| {
            s.sampler = ImageSampler::Descriptor(rs.clone());
            s.is_srgb = false;
        },
    );

    commands.insert_resource(PaperTextures {
        paper_diffuse,
        paper_normal,
        canvas_diffuse,
        cardboard_grain,
        cardboard_normal,
        cardboard_metallic_roughness,
    });
}

// ── Paper grain generator ───────────────────────────────────────────────────
//
//  Produces a square grid of grayscale brightness values centered around 1.0.
//  The pattern mimics paper fiber: fine-grained noise with slight directional
//  streaks (horizontal bias) and a sprinkling of darker fiber clumps.

fn generate_paper_grain(size: u32, strength: f32, seed: u32) -> Vec<f32> {
    let n = (size * size) as usize;
    let hash_norm = |v: u32| -> f32 { v as f32 / u32::MAX as f32 };

    // Layer 1: fine value noise (single pixel scale).
    let mut pixels: Vec<f32> = (0..n)
        .map(|i| 1.0 + (hash_norm(hash_u32(i as u32, seed)) * 2.0 - 1.0) * strength * 0.5)
        .collect();

    // Layer 2: horizontal fiber streaks (row-correlated noise).
    for y in 0..size {
        let row_bias = hash_norm(hash_u32(y, seed.wrapping_add(7919))) * 2.0 - 1.0;
        for x in 0..size {
            let modulation = hash_norm(hash_u32(
                x.wrapping_mul(3) + y.wrapping_mul(7),
                seed.wrapping_add(104729),
            )) * 0.5
                + 0.5;
            pixels[(y * size + x) as usize] += row_bias * strength * 0.35 * modulation;
        }
    }

    // Layer 3: sparse darker fiber clumps (low-frequency blobs).
    let blob_scale = 8.0_f32;
    for y in 0..size {
        for x in 0..size {
            let blob = value_noise_2d(
                x as f32 / blob_scale,
                y as f32 / blob_scale,
                seed.wrapping_add(55661),
            );
            pixels[(y * size + x) as usize] += blob * strength * 0.6;
        }
    }

    pixels.iter_mut().for_each(|p| *p = p.clamp(0.96, 1.0));
    pixels
}

// ── Canvas weave generator ──────────────────────────────────────────────────
//
//  A coarser, more regular pattern than paper grain — mimics a linen or
//  canvas cloth weave.  Achieved with a grid-aligned modulation.

fn generate_canvas_weave(size: u32, strength: f32, seed: u32) -> Vec<f32> {
    let weave_period = 4.0_f32;

    let mut pixels: Vec<f32> = (0..size * size)
        .map(|idx| {
            let (x, y) = (idx % size, idx / size);
            let fx = x as f32 / weave_period;
            let fy = y as f32 / weave_period;

            let thread_h = ((fx * std::f32::consts::TAU).sin() * 0.5 + 0.5).powf(0.8);
            let thread_v = ((fy * std::f32::consts::TAU).sin() * 0.5 + 0.5).powf(0.8);
            let checker = ((fx.floor() as i32 + fy.floor() as i32) % 2 == 0) as u32 as f32;
            let weave = thread_h * checker + thread_v * (1.0 - checker);

            let noise = (hash_u32(idx, seed) as f32 / u32::MAX as f32) * 2.0 - 1.0;
            1.0 + (weave - 0.5) * strength + noise * strength * 0.25
        })
        .collect();

    pixels.iter_mut().for_each(|p| *p = p.clamp(0.96, 1.0));
    pixels
}

// ── Normal map from heightmap ───────────────────────────────────────────────
//
//  Derives a tangent-space normal map from a grayscale heightmap using the
//  Sobel operator.  The result encodes normals as RGB where (0.5, 0.5, 1.0)
//  is flat (pointing straight up).

fn normal_map_from_heightmap(heightmap: &[f32], size: u32, bump_strength: f32) -> Image {
    let s = size as usize;
    let data: Vec<u8> = (0..s * s)
        .flat_map(|i| {
            let (x, y) = (i % s, i / s);
            let xm = if x == 0 { s - 1 } else { x - 1 };
            let xp = if x == s - 1 { 0 } else { x + 1 };
            let ym = if y == 0 { s - 1 } else { y - 1 };
            let yp = if y == s - 1 { 0 } else { y + 1 };

            let left = heightmap[y * s + xm];
            let right = heightmap[y * s + xp];
            let up = heightmap[ym * s + x];
            let down = heightmap[yp * s + x];

            let nx = -(right - left) * bump_strength;
            let ny = -(down - up) * bump_strength;
            let nz = 1.0;
            let len = (nx * nx + ny * ny + nz * nz).sqrt();

            let encode = |v: f32| -> u8 { ((v / len * 0.5 + 0.5) * 255.0) as u8 };
            [encode(nx), encode(ny), encode(nz), 255]
        })
        .collect();

    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8Unorm,
        default(),
    )
}

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Convert a grayscale float buffer (centered on 1.0) to an RGBA Image.
///
/// The brightness values multiply the material's base_color, so 1.0 = no
/// change, < 1.0 = slightly darker grain.  We store as a neutral white
/// image with the grain encoded in the RGB channels.
fn pixels_to_image(pixels: &[f32], size: u32) -> Image {
    let data: Vec<u8> = pixels
        .iter()
        .flat_map(|&b| {
            let v = (b.clamp(0.0, 1.0) * 255.0) as u8;
            [v, v, v, 255]
        })
        .collect();

    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        default(),
    )
}

/// Simple deterministic hash — maps an input + seed to a pseudo-random u32.
/// Uses a variant of the Wang hash for speed and decent distribution.
fn hash_u32(mut x: u32, seed: u32) -> u32 {
    x = x.wrapping_add(seed);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9f3b);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9f3b);
    x ^ (x >> 16)
}

/// 2D value noise — smooth pseudo-random field.
///
/// Returns a value roughly in −0.5..0.5 for the given continuous coordinates.
/// Uses bilinear interpolation between integer-grid hash values.
fn value_noise_2d(x: f32, y: f32, seed: u32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();

    // Smoothstep for interpolation (fewer grid artifacts than linear).
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);

    let hash_at = |gx: i32, gy: i32| -> f32 {
        let h = hash_u32(
            (gx as u32).wrapping_mul(374761393).wrapping_add(gy as u32),
            seed,
        );
        h as f32 / u32::MAX as f32 - 0.5
    };

    let n00 = hash_at(xi, yi);
    let n10 = hash_at(xi + 1, yi);
    let n01 = hash_at(xi, yi + 1);
    let n11 = hash_at(xi + 1, yi + 1);

    let nx0 = n00 + (n10 - n00) * sx;
    let nx1 = n01 + (n11 - n01) * sx;

    nx0 + (nx1 - nx0) * sy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_grain_has_correct_size() {
        let pixels = generate_paper_grain(64, 0.05, 1);
        assert_eq!(pixels.len(), 64 * 64);
    }

    #[test]
    fn paper_grain_values_in_range() {
        let pixels = generate_paper_grain(64, 0.1, 42);
        for p in &pixels {
            assert!((0.96..=1.0).contains(p), "pixel value {} out of range", p);
        }
    }

    #[test]
    fn canvas_weave_has_correct_size() {
        let pixels = generate_canvas_weave(128, 0.08, 99);
        assert_eq!(pixels.len(), 128 * 128);
    }

    #[test]
    fn normal_map_has_correct_dimensions() {
        let heightmap = vec![0.95_f32; 32 * 32];
        let img = normal_map_from_heightmap(&heightmap, 32, 1.0);
        assert_eq!(img.width(), 32);
        assert_eq!(img.height(), 32);
    }

    #[test]
    fn value_noise_is_bounded() {
        for i in 0..100 {
            let v = value_noise_2d(i as f32 * 0.37, i as f32 * 0.71, 12345);
            assert!((-0.5..=0.5).contains(&v), "noise value {} out of range", v);
        }
    }
}
