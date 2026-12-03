//! PNG and JPEG decoding into the RGBA8 pixels the renderer uploads.

use std::fmt;

/// Decoded pixels, 4 bytes per pixel in row order, top row first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// `image` at half its width and height (an odd last row or column joins
/// the one before): each texel the average of the four it covers, in
/// linear light so dark and bright edges don't go muddy, by alpha so
/// clear texels don't bleed their colour in.
pub fn halved(image: &RgbaImage) -> RgbaImage {
    let (w, h) = ((image.width / 2).max(1), (image.height / 2).max(1));
    let to_linear = |v: u8| (f32::from(v) / 255.0).powf(2.2);
    let to_srgb = |v: f32| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut alpha) = ([0.0f32; 3], 0.0f32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let sx = (x * 2 + dx).min(image.width - 1);
                let sy = (y * 2 + dy).min(image.height - 1);
                let i = ((sy * image.width + sx) * 4) as usize;
                let a = f32::from(image.rgba[i + 3]) / 255.0;
                for (c, total) in sum.iter_mut().enumerate() {
                    *total += to_linear(image.rgba[i + c]) * a;
                }
                alpha += a;
            }
            let colour = sum.map(|v| if alpha > 0.0 { to_srgb(v / alpha) } else { 0 });
            rgba.extend(colour);
            rgba.push((alpha / 4.0 * 255.0).round() as u8);
        }
    }
    RgbaImage { rgba, width: w, height: h }
}

/// Why a PNG could not be turned into RGBA8 pixels.
#[derive(Debug)]
pub enum PngError {
    /// The bytes are not a PNG the decoder can read.
    Decode(png::DecodingError),
    /// The image decoded, but to something other than 8-bit RGBA, such as
    /// greyscale or RGB without alpha.
    NotRgba(png::ColorType),
    /// The image is too large to hold in memory.
    TooLarge,
}

impl fmt::Display for PngError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PngError::Decode(e) => write!(f, "invalid PNG: {e}"),
            PngError::NotRgba(c) => write!(f, "PNG decodes to {c:?}, not RGBA"),
            PngError::TooLarge => f.write_str("PNG is too large to decode"),
        }
    }
}

impl std::error::Error for PngError {}

impl From<png::DecodingError> for PngError {
    fn from(e: png::DecodingError) -> Self {
        PngError::Decode(e)
    }
}

/// Decodes a PNG into RGBA8. Palette images and low bit depths are
/// expanded; anything that still isn't RGBA after that is an error.
pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage, PngError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info()?;
    let mut rgba = vec![0; reader.output_buffer_size().ok_or(PngError::TooLarge)?];
    let info = reader.next_frame(&mut rgba)?;
    if info.color_type != png::ColorType::Rgba {
        return Err(PngError::NotRgba(info.color_type));
    }
    rgba.truncate(info.buffer_size());
    Ok(RgbaImage { rgba, width: info.width, height: info.height })
}

/// Decodes any PNG into RGBA8, unlike [`decode_png`]: greyscale and RGB
/// images get an opaque alpha channel, greyscale is copied to red, green
/// and blue, and 16-bit channels are cut to 8 bits. What textures and
/// images embedded in glTF models are read with.
pub fn decode_png_to_rgba(bytes: &[u8]) -> Result<RgbaImage, PngError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or(PngError::TooLarge)?];
    let info = reader.next_frame(&mut pixels)?;
    pixels.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Rgb => {
            pixels.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
        }
        png::ColorType::GrayscaleAlpha => {
            pixels.as_chunks::<2>().0.iter().flat_map(|&[g, a]| [g, g, g, a]).collect()
        }
        png::ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        other => return Err(PngError::NotRgba(other)),
    };
    Ok(RgbaImage { rgba, width: info.width, height: info.height })
}

/// Why an image file could not be turned into RGBA8 pixels.
#[derive(Debug)]
pub enum ImageError {
    /// It starts like a PNG, but [`decode_png_to_rgba`] failed.
    Png(PngError),
    /// It starts like a JPEG, but isn't one the decoder can read.
    Jpeg(String),
    /// Neither a PNG nor a JPEG, judged by its first bytes.
    UnknownFormat,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::Png(e) => e.fmt(f),
            ImageError::Jpeg(e) => write!(f, "invalid JPEG: {e}"),
            ImageError::UnknownFormat => f.write_str("not a PNG or JPEG image"),
        }
    }
}

impl std::error::Error for ImageError {}

impl From<PngError> for ImageError {
    fn from(e: PngError) -> Self {
        ImageError::Png(e)
    }
}

/// The first bytes of every PNG file.
const PNG_MAGIC: &[u8] = b"\x89PNG";
/// A JPEG's start-of-image marker and the first byte of the next marker.
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];

/// Whether `bytes` start like a PNG or a JPEG, the formats
/// [`decode_image_to_rgba`] reads.
pub fn is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_MAGIC) || bytes.starts_with(JPEG_MAGIC)
}

/// Decodes a PNG or a JPEG into RGBA8, telling them apart by their first
/// bytes (not the file name). PNGs go through [`decode_png_to_rgba`].
/// JPEGs (baseline or progressive; greyscale, RGB/YCbCr or CMYK) become
/// opaque RGBA. A JPEG's EXIF orientation is not applied: pixels come out
/// as stored.
pub fn decode_image_to_rgba(bytes: &[u8]) -> Result<RgbaImage, ImageError> {
    if bytes.starts_with(PNG_MAGIC) {
        Ok(decode_png_to_rgba(bytes)?)
    } else if bytes.starts_with(JPEG_MAGIC) {
        decode_jpeg_to_rgba(bytes)
    } else {
        Err(ImageError::UnknownFormat)
    }
}

fn decode_jpeg_to_rgba(bytes: &[u8]) -> Result<RgbaImage, ImageError> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(bytes, options);
    let pixels = decoder.decode().map_err(|e| ImageError::Jpeg(e.to_string()))?;
    let info = decoder.info().ok_or_else(|| ImageError::Jpeg("no image header".to_owned()))?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let channels = decoder.get_output_colorspace().map_or(0, |c| c.num_components());
    let expected = width as usize * height as usize;
    // RGBA was asked for; convert whatever the decoder chose to give
    // instead (it keeps one-component greyscale as it is).
    let rgba = match channels {
        4 => pixels,
        3 => pixels.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
        1 => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        n => return Err(ImageError::Jpeg(format!("decoded to {n} channels"))),
    };
    if rgba.len() != expected * 4 {
        return Err(ImageError::Jpeg("decoded to the wrong number of pixels".to_owned()));
    }
    Ok(RgbaImage { rgba, width, height })
}

/// `image` as PNG bytes (8-bit RGBA).
pub fn encode_png(image: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&image.rgba))
        .expect("encoding to memory can't fail");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halving_averages_four_texels_in_linear_light() {
        // Black and white side by side, and a clear texel beside a red one.
        let image = RgbaImage {
            rgba: vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 255, 0, 0, 255, //
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 255, 0, 0, 255,
            ],
            width: 4,
            height: 2,
        };
        let half = halved(&image);
        assert_eq!((half.width, half.height), (2, 1));
        // Half white in linear light is a light grey, not 128.
        assert!((180..=190).contains(&half.rgba[0]), "{:?}", &half.rgba[..4]);
        // The clear texels don't darken the red; the alpha halves.
        assert_eq!(&half.rgba[4..8], &[255, 0, 0, 128]);
    }

    fn encode(color: png::ColorType, pixels: &[u8], w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(pixels).unwrap();
        out
    }

    #[test]
    fn encode_png_round_trips_through_decode_png() {
        let image = RgbaImage { rgba: vec![9, 8, 7, 6, 5, 4, 3, 2], width: 1, height: 2 };
        assert_eq!(decode_png(&encode_png(&image)).unwrap(), image);
    }

    #[test]
    fn rgba_round_trips() {
        let pixels = [1, 2, 3, 4, 5, 6, 7, 8];
        let image = decode_png(&encode(png::ColorType::Rgba, &pixels, 2, 1)).unwrap();
        assert_eq!(image, RgbaImage { rgba: pixels.to_vec(), width: 2, height: 1 });
    }

    #[test]
    fn decode_png_to_rgba_expands_every_colour_type() {
        let rgb = decode_png_to_rgba(&encode(png::ColorType::Rgb, &[1, 2, 3, 4, 5, 6], 2, 1));
        assert_eq!(rgb.unwrap().rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
        let grey = decode_png_to_rgba(&encode(png::ColorType::Grayscale, &[7], 1, 1));
        assert_eq!(grey.unwrap().rgba, [7, 7, 7, 255]);
        let ga = decode_png_to_rgba(&encode(png::ColorType::GrayscaleAlpha, &[7, 9], 1, 1));
        assert_eq!(ga.unwrap().rgba, [7, 7, 7, 9]);
        let rgba = decode_png_to_rgba(&encode(png::ColorType::Rgba, &[1, 2, 3, 4], 1, 1));
        assert_eq!(rgba.unwrap(), RgbaImage { rgba: vec![1, 2, 3, 4], width: 1, height: 1 });
        assert!(decode_png_to_rgba(b"not a png").is_err());
    }

    include!("../tests/data/jpegs.rs");

    /// Whether `pixel` is `rgb` and opaque, within JPEG's loss.
    fn near(pixel: &[u8], rgb: [u8; 3]) -> bool {
        pixel.len() == 4
            && pixel[3] == 255
            && pixel.iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 8)
    }

    #[test]
    fn jpegs_decode_to_opaque_rgba() {
        let image = decode_image_to_rgba(TWO_TONE_JPEG).unwrap();
        assert_eq!((image.width, image.height, image.rgba.len()), (16, 8, 16 * 8 * 4));
        for (i, pixel) in image.rgba.chunks(4).enumerate() {
            let rgb = if i % 16 < 8 { [200, 60, 30] } else { [30, 90, 220] };
            assert!(near(pixel, rgb), "pixel {i} is {pixel:?}, not near {rgb:?}");
        }
        let grey = decode_image_to_rgba(GREY_JPEG).unwrap();
        assert_eq!((grey.width, grey.height), (8, 8));
        assert!(grey.rgba.chunks(4).all(|p| near(p, [150; 3])), "{:?}", &grey.rgba[..4]);
    }

    #[test]
    fn images_are_told_apart_by_their_bytes() {
        let png = encode(png::ColorType::Rgb, &[1, 2, 3], 1, 1);
        assert_eq!(decode_image_to_rgba(&png).unwrap().rgba, [1, 2, 3, 255]);
        assert!(is_image(&png) && is_image(TWO_TONE_JPEG) && !is_image(b"GIF89a"));
        assert!(matches!(decode_image_to_rgba(b"GIF89a"), Err(ImageError::UnknownFormat)));
        assert!(matches!(decode_image_to_rgba(&png[..20]), Err(ImageError::Png(_))));
        // A JPEG cut short, or only its first marker.
        let cut = &TWO_TONE_JPEG[..TWO_TONE_JPEG.len() / 2];
        assert!(matches!(decode_image_to_rgba(cut), Err(ImageError::Jpeg(_))));
        assert!(matches!(
            decode_image_to_rgba(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Err(ImageError::Jpeg(_))
        ));
        // The old PNG-only decoder still refuses JPEGs.
        assert!(decode_png(TWO_TONE_JPEG).is_err());
    }

    #[test]
    fn rejects_non_rgba_and_garbage() {
        let rgb = encode(png::ColorType::Rgb, &[1, 2, 3], 1, 1);
        assert!(matches!(decode_png(&rgb), Err(PngError::NotRgba(png::ColorType::Rgb))));
        assert!(matches!(decode_png(b"not a png"), Err(PngError::Decode(_))));
    }
}
