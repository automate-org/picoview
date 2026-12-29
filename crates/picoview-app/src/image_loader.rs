use std::cell::RefCell;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{
    FilterType as FirFilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
};
use gpui::{Image, ImageFormat, RenderImage};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, Frame, ImageBuffer, ImageEncoder, Rgba, RgbaImage};
use picoview_core::ExifParser;
use smallvec::{smallvec, SmallVec};
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::{JpegDecoder, JpegScale};

/// Default display decode cap (pixels on longest edge) to avoid uploading massive 24-100MP
/// bitmaps into CPU/GPU memory at 1x fit-to-screen. Full 1:1 resolution is loaded on zoom.
pub const DEFAULT_DISPLAY_MAX_DIM: u32 = 2400;

type DecodedStatic = (SmallVec<[Frame; 1]>, u32, u32, bool, Arc<RenderImage>);

#[derive(Clone)]
pub struct LoadedPhoto {
    pub original_width: u32,
    pub original_height: u32,
    pub is_downsampled: bool,
    pub ambient_bg: Arc<RenderImage>,
    /// Cached BGRA RenderImages for 0, 90, 180, 270 degree clockwise rotations.
    rotations: [Option<Arc<RenderImage>>; 4],
}

impl LoadedPhoto {
    /// Returns the RenderImage for `quarter_turns` (0..4) clockwise, computing and caching on demand.
    pub fn render_image_for_rotation(&mut self, quarter_turns: usize) -> Arc<RenderImage> {
        let idx = quarter_turns % 4;
        if let Some(existing) = &self.rotations[idx] {
            return existing.clone();
        }
        let base = self.rotations[0]
            .as_ref()
            .expect("base 0-degree RenderImage must always exist");
        let rotated = Arc::new(rotate_render_image(base, idx));
        self.rotations[idx] = Some(rotated.clone());
        rotated
    }

    pub fn display_dimensions(&self, quarter_turns: usize) -> (u32, u32) {
        if quarter_turns % 2 == 1 {
            (self.original_height, self.original_width)
        } else {
            (self.original_width, self.original_height)
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn all_render_images(&self) -> Vec<Arc<RenderImage>> {
        let mut imgs = Vec::with_capacity(5);
        imgs.push(self.ambient_bg.clone());
        for rot in self.rotations.iter().flatten() {
            imgs.push(rot.clone());
        }
        imgs
    }
}

/// Decodes an image file into BGRA RenderImage + small blurred ambient backdrop.
/// When `max_dim` is `Some(limit)`, static images larger than `limit` on their longest edge
/// are downsampled before creating GPU textures to keep memory footprint minimal.
pub fn decode_photo(path: &Path, max_dim: Option<u32>) -> Result<LoadedPhoto> {
    let bytes = fs::read(path)?;
    let format = image::guess_format(&bytes).map_err(|e| anyhow!("无法识别图片格式: {e}"))?;

    let orientation = ExifParser::parse_bytes(&bytes)
        .ok()
        .and_then(|ex| ex.orientation)
        .unwrap_or(1);

    // Large JPEGs can be downscaled during IDCT, avoiding a full-resolution decode.
    if format == image::ImageFormat::Jpeg {
        if let Some(limit) = max_dim {
            if let Some((frames, width, height, is_downsampled, ambient_bg)) =
                decode_jpeg_scaled_photo(&bytes, orientation, limit)
            {
                drop(bytes);
                let base_render = Arc::new(RenderImage::new(frames));
                return Ok(LoadedPhoto {
                    original_width: width,
                    original_height: height,
                    is_downsampled,
                    ambient_bg,
                    rotations: [Some(base_render), None, None, None],
                });
            }
        }
    }

    let (mut bgra_frames, original_width, original_height, is_downsampled, ambient_bg) =
        match format {
            image::ImageFormat::Gif => {
                let decoder = GifDecoder::new(Cursor::new(&bytes))?;
                let mut frames = SmallVec::new();
                let mut orig_dims = None;
                let mut ambient = None;
                for frame in decoder.into_frames() {
                    let mut frame = frame?;
                    if orig_dims.is_none() {
                        orig_dims = Some(frame.buffer().dimensions());
                        ambient = Some(Arc::new(build_ambient_backdrop(frame.buffer())));
                    }
                    rgba_to_bgra_in_place(frame.buffer_mut());
                    frames.push(frame);
                }
                drop(bytes);
                let (w, h) = orig_dims.ok_or_else(|| anyhow!("空 GIF 文件"))?;
                (frames, w, h, false, ambient.unwrap())
            }
            image::ImageFormat::WebP => {
                let mut decoder = WebPDecoder::new(Cursor::new(&bytes))?;
                if decoder.has_animation() {
                    let _ = decoder.set_background_color(Rgba([0, 0, 0, 0]));
                    let mut frames = SmallVec::new();
                    let mut orig_dims = None;
                    let mut ambient = None;
                    for frame in decoder.into_frames() {
                        let mut frame = frame?;
                        if orig_dims.is_none() {
                            orig_dims = Some(frame.buffer().dimensions());
                            ambient = Some(Arc::new(build_ambient_backdrop(frame.buffer())));
                        }
                        rgba_to_bgra_in_place(frame.buffer_mut());
                        frames.push(frame);
                    }
                    drop(bytes);
                    let (w, h) = orig_dims.ok_or_else(|| anyhow!("空 WebP 动画文件"))?;
                    (frames, w, h, false, ambient.unwrap())
                } else {
                    let dyn_img =
                        apply_exif_orientation(DynamicImage::from_decoder(decoder)?, orientation);
                    drop(bytes);
                    finish_static_image(dyn_img, max_dim)
                }
            }
            _ => {
                let dyn_img = apply_exif_orientation(
                    image::load_from_memory_with_format(&bytes, format)?,
                    orientation,
                );
                drop(bytes);
                finish_static_image(dyn_img, max_dim)
            }
        };

    bgra_frames.shrink_to_fit();
    let base_render = Arc::new(RenderImage::new(bgra_frames));

    Ok(LoadedPhoto {
        original_width,
        original_height,
        is_downsampled,
        ambient_bg,
        rotations: [Some(base_render), None, None, None],
    })
}

fn fit_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_dim || long == 0 {
        return (width, height);
    }
    let scale = max_dim as f64 / long as f64;
    let w = ((width as f64 * scale).round() as u32).max(1);
    let h = ((height as f64 * scale).round() as u32).max(1);
    (w, h)
}

fn resize_rgba(src: &RgbaImage, width: u32, height: u32, use_alpha: bool) -> RgbaImage {
    if src.width() == width && src.height() == height {
        return src.clone();
    }

    let fallback =
        || image::imageops::resize(src, width, height, image::imageops::FilterType::Triangle);
    let Ok(src_view) = FirImageRef::new(src.width(), src.height(), src.as_raw(), PixelType::U8x4)
    else {
        return fallback();
    };
    let mut dst = FirImage::new(width, height, PixelType::U8x4);
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FirFilterType::Bilinear))
        .use_alpha(use_alpha);
    let resized = RESIZER.with(|cell| cell.borrow_mut().resize(&src_view, &mut dst, &options));
    if resized.is_err() {
        return fallback();
    }
    RgbaImage::from_raw(width, height, dst.into_vec()).unwrap_or_else(fallback)
}

thread_local! {
    // Resizer caches internal scratch buffers, so reuse one per worker thread.
    static RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
}

fn finish_static_image(dyn_img: DynamicImage, max_dim: Option<u32>) -> DecodedStatic {
    let orig_w = dyn_img.width();
    let orig_h = dyn_img.height();
    let has_alpha = dyn_img.color().has_alpha();
    let mut rgba = dyn_img.into_rgba8();

    let is_downsampled = match max_dim {
        Some(limit) if orig_w.max(orig_h) > limit => {
            let (width, height) = fit_dimensions(orig_w, orig_h, limit);
            rgba = resize_rgba(&rgba, width, height, has_alpha);
            true
        }
        _ => false,
    };

    // Build the ambient backdrop from the (already capped) display image to avoid
    // an extra full-resolution resampling pass on huge photos.
    let ambient_bg = Arc::new(build_ambient_backdrop(&rgba));

    rgba_to_bgra_in_place(&mut rgba);
    let frames = smallvec![Frame::new(rgba)];

    (frames, orig_w, orig_h, is_downsampled, ambient_bg)
}

/// Decodes a compact thumbnail (up to `max_dim` x `max_dim`) in BGRA format.
pub fn decode_thumbnail(path: &Path, max_dim: u32) -> Result<Arc<RenderImage>> {
    let bytes = fs::read(path)?;
    let format = image::guess_format(&bytes)?;
    let orientation = ExifParser::parse_bytes(&bytes)
        .ok()
        .and_then(|ex| ex.orientation)
        .unwrap_or(1);

    if format == image::ImageFormat::Jpeg {
        if let Some((_, _, scaled)) = decode_jpeg_scaled_rgba(&bytes, orientation, max_dim) {
            drop(bytes);
            let (width, height) = fit_dimensions(scaled.width(), scaled.height(), max_dim);
            let mut rgba = resize_rgba(&scaled, width, height, false);
            rgba_to_bgra_in_place(&mut rgba);
            return Ok(Arc::new(RenderImage::new(smallvec![Frame::new(rgba)])));
        }
    }

    let dyn_img = image::load_from_memory_with_format(&bytes, format)?;
    drop(bytes);
    let dyn_img = apply_exif_orientation(dyn_img, orientation);
    let has_alpha = dyn_img.color().has_alpha();
    let rgba = dyn_img.into_rgba8();
    let (width, height) = fit_dimensions(rgba.width(), rgba.height(), max_dim);
    let mut thumb = resize_rgba(&rgba, width, height, has_alpha);
    rgba_to_bgra_in_place(&mut thumb);
    Ok(Arc::new(RenderImage::new(smallvec![Frame::new(thumb)])))
}

/// Picks the smallest reduced-IDCT scale whose output still covers `target_side`.
fn pick_jpeg_scale(long_side: usize, target_side: usize) -> Option<JpegScale> {
    const SCALES: [JpegScale; 6] = [
        JpegScale::Eighth,
        JpegScale::ThreeEighths,
        JpegScale::Half,
        JpegScale::FiveEighths,
        JpegScale::ThreeQuarters,
        JpegScale::SevenEighths,
    ];
    SCALES
        .into_iter()
        .find(|scale| (long_side * scale.numerator()).div_ceil(scale.denominator()) >= target_side)
}

/// Decodes a JPEG at a reduced IDCT scale, authoritatively applying EXIF orientation.
/// Returns None when the image is small enough for a normal decode or the format is
/// unsupported by the scaled path, in which case callers fall back to `image`.
fn decode_jpeg_scaled_rgba(
    bytes: &[u8],
    orientation: u32,
    target_side: u32,
) -> Option<(u32, u32, RgbaImage)> {
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    let long_side = width.max(height);
    if long_side <= target_side as usize {
        return None;
    }
    let input_colorspace = decoder.input_colorspace()?;
    if !matches!(
        input_colorspace,
        ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::YCCK | ColorSpace::CMYK
    ) {
        return None;
    }

    let scale = pick_jpeg_scale(long_side, target_side as usize)?;
    let (scaled_width, scaled_height) = decoder.scaled_dimensions(scale)?;
    let options = decoder.options().jpeg_set_out_colorspace(ColorSpace::RGBA);
    decoder.set_options(options);
    let output_size = decoder.scaled_output_buffer_size(scale)?;
    let mut output = vec![0u8; output_size];
    decoder.decode_scaled_into(scale, &mut output).ok()?;
    let rotated = matches!(orientation, 5..=8);
    let (orig_w, orig_h) = if rotated {
        (height as u32, width as u32)
    } else {
        (width as u32, height as u32)
    };
    let rgba = RgbaImage::from_raw(scaled_width as u32, scaled_height as u32, output)?;
    let oriented = apply_exif_orientation(DynamicImage::ImageRgba8(rgba), orientation);
    Some((orig_w, orig_h, oriented.into_rgba8()))
}

fn decode_jpeg_scaled_photo(bytes: &[u8], orientation: u32, max_dim: u32) -> Option<DecodedStatic> {
    let (orig_w, orig_h, scaled) = decode_jpeg_scaled_rgba(bytes, orientation, max_dim)?;
    let (width, height) = fit_dimensions(scaled.width(), scaled.height(), max_dim);
    let mut rgba = if width != scaled.width() || height != scaled.height() {
        resize_rgba(&scaled, width, height, false)
    } else {
        scaled
    };
    let ambient_bg = Arc::new(build_ambient_backdrop(&rgba));
    rgba_to_bgra_in_place(&mut rgba);
    Some((
        smallvec![Frame::new(rgba)],
        orig_w,
        orig_h,
        true,
        ambient_bg,
    ))
}

/// Encodes the currently displayed (rotated) RenderImage frame 0 as a PNG for clipboard export.
pub fn render_image_to_gpui_image(render_image: &RenderImage) -> Result<Image> {
    let size = render_image.size(0);
    let bgra = render_image
        .as_bytes(0)
        .ok_or_else(|| anyhow!("图像帧为空"))?;
    let width = size.width.0 as u32;
    let height = size.height.0 as u32;
    let mut rgba: RgbaImage = ImageBuffer::from_raw(width, height, bgra.to_vec())
        .ok_or_else(|| anyhow!("图像帧大小无效"))?;
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let rgba = rgba.into_raw();

    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
    encoder.write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)?;

    Ok(Image::from_bytes(ImageFormat::Png, png_bytes))
}

fn build_ambient_backdrop(rgba: &RgbaImage) -> RenderImage {
    let small = resize_rgba(rgba, 96, 96, false);
    let blurred = image::imageops::blur(&small, 12.0);
    let mut out = blurred;
    dim_rgba_to_bgra_opaque(&mut out);
    RenderImage::new(smallvec![Frame::new(out)])
}

fn dim_rgba_to_bgra_opaque(out: &mut RgbaImage) {
    for pixel in out.as_chunks_mut::<4>().0 {
        let [r, g, b, _] = *pixel;
        // 82/256 ≈ 0.32, integer math avoids a float multiply per channel.
        *pixel = [
            ((b as u16 * 82) >> 8) as u8,
            ((g as u16 * 82) >> 8) as u8,
            ((r as u16 * 82) >> 8) as u8,
            255,
        ];
    }
}

fn rotate_render_image(src: &RenderImage, quarter_turns: usize) -> RenderImage {
    let turns = quarter_turns % 4;
    let mut out_frames: SmallVec<[Frame; 1]> = SmallVec::with_capacity(src.frame_count());
    for i in 0..src.frame_count() {
        let size = src.size(i);
        let w = size.width.0 as u32;
        let h = size.height.0 as u32;
        let bytes = src.as_bytes(i).unwrap_or(&[]).to_vec();
        let delay = src.delay(i);
        let buf: RgbaImage = ImageBuffer::from_raw(w, h, bytes).expect("valid BGRA frame buffer");
        let rotated = match turns {
            1 => image::imageops::rotate90(&buf),
            2 => image::imageops::rotate180(&buf),
            3 => image::imageops::rotate270(&buf),
            _ => buf,
        };
        out_frames.push(Frame::from_parts(rotated, 0, 0, delay));
    }
    RenderImage::new(out_frames)
}

fn rgba_to_bgra_in_place(buf: &mut RgbaImage) {
    for pixel in buf.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

fn apply_exif_orientation(img: DynamicImage, orientation: u32) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_decode_rotate_thumbnail_and_clipboard_png() {
        let tmp = std::env::temp_dir().join(format!(
            "picoview_img_test_{}.png",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let img = RgbaImage::from_pixel(40, 20, Rgba([255, 80, 40, 255]));
        img.save(&tmp).unwrap();

        let mut loaded = decode_photo(&tmp, Some(DEFAULT_DISPLAY_MAX_DIM)).unwrap();
        assert_eq!(loaded.original_width, 40);
        assert_eq!(loaded.original_height, 20);
        assert!(!loaded.is_downsampled);
        assert_eq!(loaded.display_dimensions(0), (40, 20));
        assert_eq!(loaded.display_dimensions(1), (20, 40));

        let r0 = loaded.render_image_for_rotation(0);
        assert_eq!(r0.size(0).width.0, 40);
        assert_eq!(r0.size(0).height.0, 20);

        let r90 = loaded.render_image_for_rotation(1);
        assert_eq!(r90.size(0).width.0, 20);
        assert_eq!(r90.size(0).height.0, 40);

        let gpui_img = render_image_to_gpui_image(&r90).unwrap();
        assert!(!gpui_img.bytes.is_empty());

        let thumb = decode_thumbnail(&tmp, 16).unwrap();
        assert_eq!(thumb.size(0).width.0, 16);
        assert_eq!(thumb.size(0).height.0, 8);

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_scaled_jpeg_decode() {
        let tmp = std::env::temp_dir().join(format!(
            "picoview_img_scaled_jpeg_test_{}.jpg",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let rgb = image::RgbImage::from_pixel(400, 200, image::Rgb([255, 80, 40]));
        DynamicImage::ImageRgb8(rgb)
            .save_with_format(&tmp, image::ImageFormat::Jpeg)
            .unwrap();

        let loaded = decode_photo(&tmp, Some(128)).unwrap();
        assert_eq!(loaded.original_width, 400);
        assert_eq!(loaded.original_height, 200);
        assert!(loaded.is_downsampled);
        let img = loaded.rotations[0].as_ref().unwrap();
        assert_eq!(img.size(0).width.0, 128);
        assert_eq!(img.size(0).height.0, 64);

        // RenderImage bytes are BGRA; verify red/blue weren't swapped.
        let bytes = img.as_bytes(0).unwrap();
        assert!(bytes[0] < 100, "blue channel: {}", bytes[0]);
        assert!(bytes[2] > 200, "red channel: {}", bytes[2]);

        let thumb = decode_thumbnail(&tmp, 64).unwrap();
        assert_eq!(thumb.size(0).width.0, 64);
        assert_eq!(thumb.size(0).height.0, 32);

        let _ = fs::remove_file(&tmp);
    }
}
