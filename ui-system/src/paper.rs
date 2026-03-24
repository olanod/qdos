/// Procedural parchment/paper texture generation.
///
/// Produces a warm beige texture with subtle fiber-like variations
/// matching the qdos logo background aesthetic.

use slint::{Image, SharedPixelBuffer, Rgba8Pixel};

/// Base parchment color (warm beige from the logo background).
const BASE: [f32; 3] = [0.91, 0.86, 0.78]; // ~#E8DCC8

/// Generate a paper texture as a Slint Image.
pub fn generate(width: u32, height: u32, seed: u32) -> Image {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let pixels = buf.make_mut_bytes();

    for y in 0..height {
        for x in 0..width {
            let fx = x as f32;
            let fy = y as f32;

            // Large-scale color variation (slow undulation)
            let broad = fbm(fx * 0.002, fy * 0.002, seed, 3) * 0.04;

            // Medium fiber texture
            let fiber = fbm(fx * 0.01, fy * 0.03, seed ^ 0xA5A5, 4) * 0.03;

            // Fine grain noise
            let grain = hash_f(x, y, seed ^ 0xDEAD) * 0.025 - 0.0125;

            // Subtle vignette (darken edges slightly)
            let cx = (fx / width as f32 - 0.5) * 2.0;
            let cy = (fy / height as f32 - 0.5) * 2.0;
            let vignette = 1.0 - (cx * cx + cy * cy) * 0.06;

            let lum = (1.0 + broad + fiber + grain) * vignette;

            let r = (BASE[0] * lum * 255.0).clamp(0.0, 255.0) as u8;
            let g = (BASE[1] * lum * 255.0).clamp(0.0, 255.0) as u8;
            let b = (BASE[2] * lum * 255.0).clamp(0.0, 255.0) as u8;

            let idx = ((y * width + x) * 4) as usize;
            pixels[idx] = r;
            pixels[idx + 1] = g;
            pixels[idx + 2] = b;
            pixels[idx + 3] = 255;
        }
    }

    Image::from_rgba8(buf)
}

/// Fractional Brownian motion — layered noise for natural texture.
fn fbm(x: f32, y: f32, seed: u32, octaves: u32) -> f32 {
    let mut val = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut max_amp = 0.0;

    for i in 0..octaves {
        val += value_noise(x * freq, y * freq, seed.wrapping_add(i)) * amp;
        max_amp += amp;
        amp *= 0.5;
        freq *= 2.0;
    }

    val / max_amp
}

/// Smooth value noise using bilinear interpolation of hash values.
fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();

    // Smoothstep for less grid-like appearance
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);

    let v00 = hash_i(ix, iy, seed);
    let v10 = hash_i(ix + 1, iy, seed);
    let v01 = hash_i(ix, iy + 1, seed);
    let v11 = hash_i(ix + 1, iy + 1, seed);

    let top = v00 + (v10 - v00) * sx;
    let bot = v01 + (v11 - v01) * sx;
    top + (bot - top) * sy
}

/// Hash a grid coordinate to a float in [-1, 1].
fn hash_i(x: i32, y: i32, seed: u32) -> f32 {
    let h = (x as u32)
        .wrapping_mul(374761393)
        .wrapping_add((y as u32).wrapping_mul(668265263))
        .wrapping_add(seed.wrapping_mul(1274126177));
    let h = h ^ (h >> 13);
    let h = h.wrapping_mul(1103515245);
    let h = h ^ (h >> 16);
    (h & 0xFFFF) as f32 / 32768.0 - 1.0
}

/// Hash a pixel coordinate to a float in [0, 1].
fn hash_f(x: u32, y: u32, seed: u32) -> f32 {
    let h = x
        .wrapping_mul(374761393)
        .wrapping_add(y.wrapping_mul(668265263))
        .wrapping_add(seed);
    let h = h ^ (h >> 13);
    let h = h.wrapping_mul(1103515245);
    let h = h ^ (h >> 16);
    (h & 0xFFFF) as f32 / 65535.0
}
