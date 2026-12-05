//! BC7 compression for textures on 3D models: a quarter of the memory of
//! RGBA8 (one byte per texel), read by the GPU as it is.
//!
//! Each 4x4 block is stored in BC7's mode 6: one line through colour and
//! alpha, its two ends at 7 bits per channel plus a shared low bit, and
//! sixteen steps along it. The line is fitted by principal components,
//! then refined by least squares. That suits the gradients and flat swatches
//! of most model textures; blocks with several unrelated colours lose some
//! of them, which is why textures can opt out (`compress: false` in their
//! import settings).

use crate::image::{RgbaImage, halved};

/// A texture as BC7 blocks, with its whole mip chain: level 0 is
/// `width` x `height`, each next level half that (at least 1), down to 1x1.
/// Each level is its blocks row by row, 16 bytes each, a partial block at
/// an edge padded by repeating the edge texels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bc7Image {
    pub width: u32,
    pub height: u32,
    /// Colour (sampled in sRGB) or data (normal, metallic and occlusion
    /// maps, read as stored).
    pub srgb: bool,
    pub levels: Vec<Vec<u8>>,
}

impl Bc7Image {
    /// Compresses `image` and its mipmaps. `None` if its sides aren't whole
    /// numbers of blocks (multiples of 4), which GPUs require of level 0.
    /// Colour mipmaps are averaged in linear light, data ones as stored.
    pub fn compress(image: &RgbaImage, srgb: bool) -> Option<Bc7Image> {
        if image.width == 0
            || image.height == 0
            || !image.width.is_multiple_of(4)
            || !image.height.is_multiple_of(4)
        {
            return None;
        }
        let mut levels = vec![compress_level(image)];
        let mut level = std::borrow::Cow::Borrowed(image);
        while level.width > 1 || level.height > 1 {
            let next = if srgb { halved(&level) } else { halved_data(&level) };
            levels.push(compress_level(&next));
            level = std::borrow::Cow::Owned(next);
        }
        Some(Bc7Image { width: image.width, height: image.height, srgb, levels })
    }

    /// Bytes on the GPU, all levels together.
    pub fn byte_len(&self) -> usize {
        self.levels.iter().map(Vec::len).sum()
    }

    /// The file a cache keeps it in: a small header, then each level's
    /// length and blocks.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.byte_len() + 16 + self.levels.len() * 4);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.push(u8::from(self.srgb));
        out.push(self.levels.len() as u8);
        for level in &self.levels {
            out.extend_from_slice(&(level.len() as u32).to_le_bytes());
            out.extend_from_slice(level);
        }
        out
    }

    /// Reads [`Bc7Image::to_bytes`] back; `None` if it isn't one, or is cut short.
    pub fn from_bytes(bytes: &[u8]) -> Option<Bc7Image> {
        let rest = bytes.strip_prefix(MAGIC)?;
        let u32_at =
            |b: &[u8], at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
        let (width, height) = (u32_at(rest, 0)?, u32_at(rest, 4)?);
        let (srgb, count) = (*rest.get(8)? != 0, usize::from(*rest.get(9)?));
        let mut at = 10;
        let mut levels = Vec::with_capacity(count);
        for i in 0..count {
            let len = u32_at(rest, at)? as usize;
            let (w, h) = ((width >> i).max(1), (height >> i).max(1));
            if len != (w.div_ceil(4) * h.div_ceil(4) * 16) as usize {
                return None;
            }
            levels.push(rest.get(at + 4..at + 4 + len)?.to_vec());
            at += 4 + len;
        }
        (at == rest.len() && count > 0).then_some(Bc7Image { width, height, srgb, levels })
    }
}

/// Starts a cached [`Bc7Image`]; the last byte is the format's version.
const MAGIC: &[u8; 6] = b"RBC7\0\x01";

/// `image` at half size, each texel the plain average of the four it
/// covers: for data, where averaging in linear light would bend values.
fn halved_data(image: &RgbaImage) -> RgbaImage {
    let (w, h) = ((image.width / 2).max(1), (image.height / 2).max(1));
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let sx = (x * 2 + dx).min(image.width - 1);
                let sy = (y * 2 + dy).min(image.height - 1);
                let i = ((sy * image.width + sx) * 4) as usize;
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += u32::from(image.rgba[i + c]);
                }
            }
            rgba.extend(sum.map(|s| ((s + 2) / 4) as u8));
        }
    }
    RgbaImage { rgba, width: w, height: h }
}

/// One level's blocks, row by row.
fn compress_level(image: &RgbaImage) -> Vec<u8> {
    let (bw, bh) = (image.width.div_ceil(4), image.height.div_ceil(4));
    let mut out = Vec::with_capacity((bw * bh * 16) as usize);
    let mut block = [[0u8; 4]; 16];
    for by in 0..bh {
        for bx in 0..bw {
            for (i, texel) in block.iter_mut().enumerate() {
                let x = (bx * 4 + i as u32 % 4).min(image.width - 1);
                let y = (by * 4 + i as u32 / 4).min(image.height - 1);
                let at = ((y * image.width + x) * 4) as usize;
                texel.copy_from_slice(&image.rgba[at..at + 4]);
            }
            out.extend_from_slice(&encode_block(&block));
        }
    }
    out
}

/// Mode 6's sixteen steps from one end of the line to the other, of 64.
const WEIGHTS: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

/// An end of the line as stored: seven bits per channel and the low bit.
#[derive(Clone, Copy)]
struct Endpoint {
    high: [u8; 4],
    low: u8,
}

impl Endpoint {
    /// The nearest storable end to `v` (0 to 255 per channel).
    fn quantize(v: [f32; 4]) -> Endpoint {
        let mut best = (f32::MAX, Endpoint { high: [0; 4], low: 0 });
        for low in 0..2u8 {
            let mut high = [0u8; 4];
            let mut err = 0.0;
            for c in 0..4 {
                let q = ((v[c] - f32::from(low)) / 2.0).round().clamp(0.0, 127.0);
                high[c] = q as u8;
                let d = q * 2.0 + f32::from(low) - v[c];
                err += d * d;
            }
            if err < best.0 {
                best = (err, Endpoint { high, low });
            }
        }
        best.1
    }

    fn colour(self) -> [u32; 4] {
        self.high.map(|h| u32::from(h) << 1 | u32::from(self.low))
    }
}

/// The sixteen colours between two ends.
fn palette(a: Endpoint, b: Endpoint) -> [[u32; 4]; 16] {
    let (a, b) = (a.colour(), b.colour());
    WEIGHTS.map(|w| std::array::from_fn(|c| ((64 - w) * a[c] + w * b[c] + 32) >> 6))
}

/// Each texel's nearest step, and the squared error of the lot.
fn fit(block: &[[u8; 4]; 16], a: Endpoint, b: Endpoint) -> ([u8; 16], u32) {
    let colours = palette(a, b);
    let mut indices = [0u8; 16];
    let mut total = 0;
    for (texel, index) in block.iter().zip(&mut indices) {
        let mut best = (u32::MAX, 0);
        for (k, colour) in colours.iter().enumerate() {
            let err: u32 = (0..4)
                .map(|c| {
                    let d = colour[c].abs_diff(u32::from(texel[c]));
                    d * d
                })
                .sum();
            if err < best.0 {
                best = (err, k as u8);
            }
        }
        *index = best.1;
        total += best.0;
    }
    (indices, total)
}

/// Compresses one 4x4 block (texels row by row) to BC7 mode 6.
pub fn encode_block(block: &[[u8; 4]; 16]) -> [u8; 16] {
    let px: [[f32; 4]; 16] = block.map(|t| t.map(f32::from));
    let mut mean = [0.0f32; 4];
    for p in &px {
        for c in 0..4 {
            mean[c] += p[c] / 16.0;
        }
    }
    // The direction the texels spread most along: power iteration on
    // their covariance, starting from the texel furthest from the mean
    // (never square to the spread, as a box's diagonal can be).
    let mut cov = [[0.0f32; 4]; 4];
    for p in &px {
        let d: [f32; 4] = std::array::from_fn(|c| p[c] - mean[c]);
        for i in 0..4 {
            for j in 0..4 {
                cov[i][j] += d[i] * d[j];
            }
        }
    }
    let distance = |p: &[f32; 4]| (0..4).map(|c| (p[c] - mean[c]).powi(2)).sum::<f32>();
    let far = px.iter().max_by(|a, b| distance(a).total_cmp(&distance(b))).copied().unwrap_or(mean);
    let mut axis: [f32; 4] = std::array::from_fn(|c| far[c] - mean[c]);
    for _ in 0..8 {
        let next: [f32; 4] = std::array::from_fn(|i| (0..4).map(|j| cov[i][j] * axis[j]).sum());
        let len = next.iter().map(|v| v * v).sum::<f32>().sqrt();
        if len < 1e-6 {
            break;
        }
        axis = next.map(|v| v / len);
    }
    let len = axis.iter().map(|v| v * v).sum::<f32>().sqrt();
    let axis = if len < 1e-6 { [0.5; 4] } else { axis.map(|v| v / len) };
    let (mut tmin, mut tmax) = (f32::MAX, f32::MIN);
    for p in &px {
        let t: f32 = (0..4).map(|c| (p[c] - mean[c]) * axis[c]).sum();
        tmin = tmin.min(t);
        tmax = tmax.max(t);
    }
    let end =
        |t: f32| -> [f32; 4] { std::array::from_fn(|c| (mean[c] + axis[c] * t).clamp(0.0, 255.0)) };
    let (mut a, mut b) = (Endpoint::quantize(end(tmin)), Endpoint::quantize(end(tmax)));
    let (mut indices, mut err) = fit(block, a, b);
    // Least squares: the ends that best fit the texels at the steps
    // they chose; kept while they help.
    for _ in 0..2 {
        if err == 0 {
            break;
        }
        let (mut aa, mut ab, mut bb) = (0.0f32, 0.0f32, 0.0f32);
        let (mut xa, mut xb) = ([0.0f32; 4], [0.0f32; 4]);
        for (p, &k) in px.iter().zip(&indices) {
            let w = WEIGHTS[usize::from(k)] as f32 / 64.0;
            let v = 1.0 - w;
            aa += v * v;
            ab += v * w;
            bb += w * w;
            for c in 0..4 {
                xa[c] += v * p[c];
                xb[c] += w * p[c];
            }
        }
        let det = aa * bb - ab * ab;
        if det.abs() < 1e-6 {
            break;
        }
        let na = Endpoint::quantize(std::array::from_fn(|c| {
            ((bb * xa[c] - ab * xb[c]) / det).clamp(0.0, 255.0)
        }));
        let nb = Endpoint::quantize(std::array::from_fn(|c| {
            ((aa * xb[c] - ab * xa[c]) / det).clamp(0.0, 255.0)
        }));
        let (ni, ne) = fit(block, na, nb);
        if ne >= err {
            break;
        }
        (a, b, indices, err) = (na, nb, ni, ne);
    }
    // The first texel's step must have its top bit clear: if not, swap
    // the ends and count the steps from the other one.
    if indices[0] >= 8 {
        std::mem::swap(&mut a, &mut b);
        indices = indices.map(|k| 15 - k);
    }
    let mut bits = 1u128 << 6;
    let mut at = 7;
    let mut put = |value: u128, width: u32| {
        bits |= value << at;
        at += width;
    };
    for c in 0..4 {
        put(u128::from(a.high[c]), 7);
        put(u128::from(b.high[c]), 7);
    }
    put(u128::from(a.low), 1);
    put(u128::from(b.low), 1);
    for (i, &k) in indices.iter().enumerate() {
        put(u128::from(k), if i == 0 { 3 } else { 4 });
    }
    bits.to_le_bytes()
}

/// Reads a mode 6 block back to texels (for tests and checks); other
/// modes come back black.
pub fn decode_block(block: &[u8; 16]) -> [[u8; 4]; 16] {
    let bits = u128::from_le_bytes(*block);
    if bits & 0x7f != 1 << 6 {
        return [[0; 4]; 16];
    }
    let mut at = 7;
    let mut take = |width: u32| {
        let v = (bits >> at) & ((1 << width) - 1);
        at += width;
        v as u8
    };
    let (mut a, mut b) = ([0u8; 4], [0u8; 4]);
    for c in 0..4 {
        a[c] = take(7);
        b[c] = take(7);
    }
    let (la, lb) = (take(1), take(1));
    let colours = palette(Endpoint { high: a, low: la }, Endpoint { high: b, low: lb });
    std::array::from_fn(|i| {
        let k = take(if i == 0 { 3 } else { 4 });
        colours[usize::from(k)].map(|v| v as u8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(block: &[[u8; 4]; 16]) -> u32 {
        let back = decode_block(&encode_block(block));
        block
            .iter()
            .zip(&back)
            .map(|(a, b)| (0..4).map(|c| u32::from(a[c].abs_diff(b[c]))).max().unwrap_or(0))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn flat_blocks_come_back_exactly() {
        for colour in [[0, 0, 0, 255], [255, 255, 255, 255], [200, 31, 77, 255], [9, 10, 11, 0]] {
            assert!(round_trip(&[colour; 16]) <= 1, "{colour:?}");
        }
    }

    #[test]
    fn gradients_stay_close() {
        let block: [[u8; 4]; 16] = std::array::from_fn(|i| {
            let t = i as u8 * 16;
            [t, 255 - t, t / 2, 255]
        });
        assert!(round_trip(&block) <= 6, "{}", round_trip(&block));
        // A gradient in alpha alone too.
        let fade: [[u8; 4]; 16] = std::array::from_fn(|i| [90, 140, 60, i as u8 * 17]);
        assert!(round_trip(&fade) <= 6, "{}", round_trip(&fade));
    }

    #[test]
    fn two_colours_keep_both() {
        let block: [[u8; 4]; 16] =
            std::array::from_fn(
                |i| if i % 3 == 0 { [250, 20, 20, 255] } else { [20, 20, 250, 255] },
            );
        assert!(round_trip(&block) <= 3, "{}", round_trip(&block));
    }

    #[test]
    fn whole_mip_chains_compress_and_round_trip_as_bytes() {
        let image = RgbaImage {
            rgba: (0..12 * 8).flat_map(|i| [i as u8, 0, 255 - i as u8, 255]).collect(),
            width: 12,
            height: 8,
        };
        let c = Bc7Image::compress(&image, true).expect("multiples of 4");
        // 12x8, 6x4, 3x2, 1x1: 6, 2, 1 and 1 blocks.
        let blocks: Vec<usize> = c.levels.iter().map(|l| l.len() / 16).collect();
        assert_eq!(blocks, [6, 2, 1, 1]);
        assert_eq!(Bc7Image::from_bytes(&c.to_bytes()), Some(c.clone()));
        assert_eq!(Bc7Image::from_bytes(&c.to_bytes()[..20]), None);
        let odd = RgbaImage { rgba: vec![0; 6 * 4 * 4], width: 6, height: 4 };
        assert!(Bc7Image::compress(&odd, true).is_none());
    }
}
