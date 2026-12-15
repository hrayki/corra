mod decode;
mod shelf;
pub mod upload;

use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Result, anyhow, bail};
use corra_proto::InputPart;
use corra_proto::images::{HeldImages, ImageLimits, ImageRef, Thumb};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::{DynamicImage, ImageEncoder, RgbImage};

pub use decode::{Fit, Source, sniff};
pub use shelf::Shelf;

pub const KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);
const THUMB_EDGE: u32 = 384;
const MIN_TOKENS: u64 = 256;
const MIN_BYTES: u64 = 48 << 10;
const SMALLEST: u32 = 64;

static HOST: LazyLock<corra_host::Host> = LazyLock::new(corra_host::Host::read);
static DECODING: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(HOST.decoders(decode::WHOLE_BYTES)));

#[derive(Clone, Copy, Debug)]
pub struct Share {
    pub fit: Fit,
    pub bytes: u64,
}

pub fn share(limits: &ImageLimits, held: &HeldImages, remaining: usize) -> Option<Share> {
    if held.all.count >= limits.per_request {
        return None;
    }
    let remaining = remaining.max(1) as u64;
    let room_bytes = (limits.request_bytes / 10 * 9).saturating_sub(held.all.bytes);
    let room_tokens = (limits.window / 2).saturating_sub(held.all.tokens);
    let bytes = limits.image_bytes.min(room_bytes / remaining);
    let tokens = u64::from(limits.tokens).min(room_tokens / remaining);
    if bytes < MIN_BYTES || tokens < MIN_TOKENS {
        return None;
    }
    let pixels = if limits.pixels_per_token == 0 {
        u64::from(limits.long_edge).pow(2)
    } else {
        tokens * u64::from(limits.pixels_per_token)
    };
    Some(Share {
        fit: Fit {
            long_edge: limits.long_edge,
            pixels,
        },
        bytes,
    })
}

pub(crate) fn shrink(image: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    use image::imageops::thumbnail;
    if let DynamicImage::ImageRgba8(pixels) = image {
        return DynamicImage::ImageRgba8(thumbnail(pixels, width, height));
    }
    if let DynamicImage::ImageRgb8(pixels) = image {
        return DynamicImage::ImageRgb8(thumbnail(pixels, width, height));
    }
    DynamicImage::ImageRgb8(thumbnail(&image.to_rgb8(), width, height))
}

fn base64_len(n: u64) -> u64 {
    n.div_ceil(3) * 4
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Png,
    Jpeg(u8),
}

fn flatten(image: &DynamicImage) -> RgbImage {
    let DynamicImage::ImageRgba8(rgba) = image else {
        return image.to_rgb8();
    };
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (to, from) in rgb.pixels_mut().zip(rgba.pixels()) {
        let a = u16::from(from.0[3]);
        to.0 = [0, 1, 2].map(|i| ((u16::from(from.0[i]) * a + 255 * (255 - a)) / 255) as u8);
    }
    rgb
}

fn encode(image: &DynamicImage, format: Format) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match format {
        Format::Png => {
            PngEncoder::new_with_quality(&mut out, CompressionType::Default, PngFilter::Adaptive)
                .write_image(
                    image.as_bytes(),
                    image.width(),
                    image.height(),
                    image.color().into(),
                )?
        }
        Format::Jpeg(q) => {
            let rgb = flatten(image);
            JpegEncoder::new_with_quality(&mut out, q).write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )?;
        }
    }
    Ok(out)
}

fn media_type(format: Format) -> &'static str {
    match format {
        Format::Png => "image/png",
        Format::Jpeg(_) => "image/jpeg",
    }
}

fn fitted(
    image: DynamicImage,
    lossless: bool,
    bytes: u64,
) -> Result<(DynamicImage, Format, Vec<u8>)> {
    let alpha = image.color().has_alpha();
    let mut image = image;
    let mut format = if lossless || alpha {
        Format::Png
    } else {
        Format::Jpeg(85)
    };
    loop {
        let encoded = encode(&image, format)?;
        if base64_len(encoded.len() as u64) <= bytes {
            return Ok((image, format, encoded));
        }
        format = match format {
            Format::Png => Format::Jpeg(85),
            Format::Jpeg(q) if q > 60 => Format::Jpeg(q - 12),
            Format::Jpeg(_) => {
                let (w, h) = (image.width() * 3 / 4, image.height() * 3 / 4);
                if w.max(h) < SMALLEST {
                    bail!("it doesn't fit in {bytes} bytes at any size");
                }
                image = shrink(&image, w.max(1), h.max(1));
                Format::Jpeg(85)
            }
        };
    }
}

fn thumb(image: &DynamicImage, shelf: &Shelf) -> Result<Option<Thumb>> {
    if image.width().max(image.height()) <= THUMB_EDGE {
        return Ok(None);
    }
    let (w, h) = Fit {
        long_edge: THUMB_EDGE,
        pixels: u64::from(THUMB_EDGE).pow(2),
    }
    .size(image.width(), image.height());
    let small = shrink(image, w, h);
    let format = if small.color().has_alpha() {
        Format::Png
    } else {
        Format::Jpeg(78)
    };
    let bytes = encode(&small, format)?;
    let size = bytes.len() as u64;
    Ok(Some(Thumb {
        media_type: media_type(format).into(),
        sha256: shelf.put(&bytes)?,
        size,
    }))
}

pub struct Wanted<'a> {
    pub path: &'a Path,
    pub name: &'a str,
    pub shown_path: &'a str,
    pub limits: &'a ImageLimits,
    pub share: Share,
}

pub fn take(want: &Wanted, shelf: &Shelf) -> Result<ImageRef> {
    let source = sniff(want.path).ok_or_else(|| anyhow!("it isn't an image Corra reads"))?;
    let decoded = decode::decode(want.path, source, want.share.fit)?;
    let (dw, dh) = (decoded.image.width(), decoded.image.height());
    let (w, h) = want.share.fit.size(dw, dh);
    let file_size = std::fs::metadata(want.path)?.len();
    let as_is = decoded
        .original
        .is_some_and(|(ow, oh)| want.share.fit.size(ow, oh) == (ow, oh))
        && !decoded.turned
        && want.limits.reads(source.media_type())
        && base64_len(file_size) <= want.share.bytes;
    let image = if (w, h) == (dw, dh) {
        decoded.image
    } else {
        shrink(&decoded.image, w, h)
    };
    let thumb = thumb(&image, shelf)?;
    let (media_type, sha256, size, (width, height)) = if as_is {
        let (sha, size) = shelf.put_file(want.path)?;
        (source.media_type(), sha, size, (w, h))
    } else {
        let (image, format, bytes) = fitted(image, source.lossless(), want.share.bytes)?;
        let size = bytes.len() as u64;
        (
            self::media_type(format),
            shelf.put(&bytes)?,
            size,
            (image.width(), image.height()),
        )
    };
    Ok(ImageRef {
        media_type: media_type.into(),
        sha256,
        size,
        name: Some(want.name.to_string()),
        width: Some(width),
        height: Some(height),
        path: Some(want.shown_path.to_string()),
        thumb,
    })
}

pub fn keep(bytes: &[u8], media_type: &str, shelf: &Shelf) -> Result<ImageRef> {
    let sha256 = shelf.put(bytes)?;
    let decoded = image::load_from_memory(bytes).ok();
    let thumb = match &decoded {
        Some(image) => thumb(image, shelf)?,
        None => None,
    };
    Ok(ImageRef {
        media_type: media_type.to_string(),
        sha256,
        size: bytes.len() as u64,
        name: None,
        width: decoded.as_ref().map(DynamicImage::width),
        height: decoded.as_ref().map(DynamicImage::height),
        path: None,
        thumb,
    })
}

pub async fn take_one(want: Wanted<'_>, shelf: &Shelf) -> Result<ImageRef> {
    let _turn = DECODING.acquire().await?;
    let (path, name, shown, limits, share, shelf) = (
        want.path.to_path_buf(),
        want.name.to_string(),
        want.shown_path.to_string(),
        want.limits.clone(),
        want.share,
        shelf.clone(),
    );
    tokio::task::spawn_blocking(move || {
        take(
            &Wanted {
                path: &path,
                name: &name,
                shown_path: &shown,
                limits: &limits,
                share,
            },
            &shelf,
        )
    })
    .await?
}

pub fn is_image(part: &InputPart) -> bool {
    matches!(part, InputPart::File { media_type: Some(t), .. } if t.starts_with("image/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::images::{HeldImages, ImageTally};
    use image::{ImageFormat, RgbImage, Rgba, RgbaImage};

    fn limits(long_edge: u32) -> ImageLimits {
        ImageLimits {
            formats: ["jpeg", "png", "gif", "webp"]
                .iter()
                .map(|f| format!("image/{f}"))
                .collect(),
            long_edge,
            tokens: 4784,
            pixels_per_token: 750,
            image_bytes: 10_000_000,
            per_request: 600,
            request_bytes: 128_000_000,
            window: 1_000_000,
        }
    }

    fn photo(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8])
        }))
    }

    fn saved(
        dir: &Path,
        name: &str,
        image: &DynamicImage,
        format: ImageFormat,
    ) -> std::path::PathBuf {
        let path = dir.join(name);
        image.save_with_format(&path, format).unwrap();
        path
    }

    fn taken(path: &Path, limits: &ImageLimits, share: Share, shelf: &Shelf) -> ImageRef {
        take(
            &Wanted {
                path,
                name: "shot",
                shown_path: "~/shots/t/shot",
                limits,
                share,
            },
            shelf,
        )
        .unwrap()
    }

    fn whole_share(limits: &ImageLimits) -> Share {
        share(limits, &HeldImages::default(), 1).unwrap()
    }

    #[test]
    fn a_big_photo_shrinks_to_the_agents_size_and_its_original_stays() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::at(dir.path().join("shelf"));
        let path = saved(dir.path(), "big.jpg", &photo(1600, 1200), ImageFormat::Jpeg);
        let limits = limits(400);
        let got = taken(&path, &limits, whole_share(&limits), &shelf);
        assert_eq!(got.media_type, "image/jpeg");
        assert_eq!((got.width, got.height), (Some(400), Some(300)));
        let sent = image::load_from_memory(&shelf.read(&got.sha256).unwrap()).unwrap();
        assert_eq!((sent.width(), sent.height()), (400, 300));
        assert!(got.thumb.is_some(), "a 400 px image gets a thumbnail");
        assert!(path.exists(), "the original went");
    }

    #[test]
    fn a_large_screenshot_streams_down_and_keeps_its_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::at(dir.path().join("shelf"));
        let clear = RgbaImage::from_fn(2000, 1500, |x, _| {
            Rgba([10, 20, 30, if x < 1000 { 0 } else { 255 }])
        });
        let path = saved(
            dir.path(),
            "shot.png",
            &DynamicImage::ImageRgba8(clear),
            ImageFormat::Png,
        );
        let limits = limits(500);
        let got = taken(&path, &limits, whole_share(&limits), &shelf);
        assert_eq!(got.media_type, "image/png");
        assert_eq!((got.width, got.height), (Some(500), Some(375)));
        let sent = image::load_from_memory(&shelf.read(&got.sha256).unwrap()).unwrap();
        assert!(sent.color().has_alpha());
        assert_eq!(sent.to_rgba8().get_pixel(10, 10).0[3], 0);
    }

    #[test]
    fn an_iphone_photo_and_a_bitmap_turn_into_formats_the_agent_reads() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::at(dir.path().join("shelf"));
        let heic = dir.path().join("photo.heic");
        std::fs::write(&heic, include_bytes!("../../tests/images/tiny.heic")).unwrap();
        let bmp = saved(dir.path(), "old.bmp", &photo(200, 100), ImageFormat::Bmp);
        let limits = limits(2576);
        let photo = taken(&heic, &limits, whole_share(&limits), &shelf);
        assert_eq!(photo.media_type, "image/jpeg");
        assert_eq!((photo.width, photo.height), (Some(96), Some(64)));
        let bitmap = taken(&bmp, &limits, whole_share(&limits), &shelf);
        assert_eq!(bitmap.media_type, "image/png");
        assert_eq!((bitmap.width, bitmap.height), (Some(200), Some(100)));
    }

    #[test]
    fn an_image_that_already_fits_goes_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::at(dir.path().join("shelf"));
        let path = saved(dir.path(), "small.png", &photo(300, 200), ImageFormat::Png);
        let limits = limits(2576);
        let got = taken(&path, &limits, whole_share(&limits), &shelf);
        let file = std::fs::read(&path).unwrap();
        assert_eq!(shelf.read(&got.sha256).unwrap(), file);
        assert_eq!(got.size, file.len() as u64);
    }

    #[test]
    fn a_photo_over_its_byte_share_is_squeezed_until_it_fits() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::at(dir.path().join("shelf"));
        let mut x = 7u32;
        let noise = RgbImage::from_fn(900, 700, |_, _| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgb([(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8])
        });
        let path = saved(
            dir.path(),
            "busy.png",
            &DynamicImage::ImageRgb8(noise),
            ImageFormat::Png,
        );
        let limits = limits(2576);
        let mut share = whole_share(&limits);
        share.bytes = 60_000;
        let got = taken(&path, &limits, share, &shelf);
        assert!(base64_len(got.size) <= 60_000, "{} bytes", got.size);
        assert_eq!(got.media_type, "image/jpeg");
    }

    fn held(count: u32, bytes: u64, tokens: u64) -> HeldImages {
        HeldImages {
            all: ImageTally {
                count,
                bytes,
                tokens,
            },
            newest: ImageTally::default(),
        }
    }

    #[test]
    fn images_share_what_the_request_has_left() {
        let limits = limits(2576);
        let full = held(600, 0, 0);
        assert!(
            share(&limits, &full, 1).is_none(),
            "past the count per request"
        );
        let most = held(10, 0, 500_000 - 4_000);
        let s = share(&limits, &most, 4).unwrap();
        assert_eq!(s.fit.pixels, 1_000 * 750);
        let nearly = held(10, 115_000_000, 0);
        assert_eq!(share(&limits, &nearly, 1).unwrap().bytes, 200_000);
        assert!(share(&limits, &nearly, 10).is_none());
    }
}
