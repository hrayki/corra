use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageFormat, RgbImage, RgbaImage};

pub(super) const WHOLE_BYTES: u64 = 192 << 20;
const MAX_SIDE: u32 = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Jpeg,
    Png,
    Gif,
    Webp,
    Bmp,
    Tiff,
    Heif,
}

impl Source {
    pub fn media_type(self) -> &'static str {
        match self {
            Source::Jpeg => "image/jpeg",
            Source::Png => "image/png",
            Source::Gif => "image/gif",
            Source::Webp => "image/webp",
            Source::Bmp => "image/bmp",
            Source::Tiff => "image/tiff",
            Source::Heif => "image/heic",
        }
    }

    pub fn lossless(self) -> bool {
        match self {
            Source::Png | Source::Gif | Source::Bmp | Source::Tiff => true,
            Source::Jpeg | Source::Webp | Source::Heif => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    pub long_edge: u32,
    pub pixels: u64,
}

impl Fit {
    pub fn size(self, width: u32, height: u32) -> (u32, u32) {
        let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
        let by_edge = f64::from(self.long_edge) / w.max(h);
        let by_pixels = (self.pixels as f64 / (w * h)).sqrt();
        let s = by_edge.min(by_pixels).min(1.0);
        let fit = |n: f64| ((n * s).floor() as u32).max(1);
        (fit(w), fit(h))
    }
}

pub struct Decoded {
    pub image: DynamicImage,
    pub original: Option<(u32, u32)>,
    pub turned: bool,
}

pub fn sniff(path: &Path) -> Option<Source> {
    let mut head = [0u8; 64];
    let n = File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    let head = &head[..n];
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        let heif = [
            &b"heic"[..],
            b"heix",
            b"heim",
            b"heis",
            b"hevc",
            b"hevx",
            b"mif1",
            b"msf1",
            b"avif",
            b"avis",
        ];
        return heif.contains(&brand).then_some(Source::Heif);
    }
    let format = image::guess_format(head).ok()?;
    [
        (ImageFormat::Jpeg, Source::Jpeg),
        (ImageFormat::Png, Source::Png),
        (ImageFormat::Gif, Source::Gif),
        (ImageFormat::WebP, Source::Webp),
        (ImageFormat::Bmp, Source::Bmp),
        (ImageFormat::Tiff, Source::Tiff),
    ]
    .into_iter()
    .find_map(|(f, s)| (f == format).then_some(s))
}

pub fn decode(path: &Path, source: Source, fit: Fit) -> Result<Decoded> {
    let (image, original, turned) = match source {
        Source::Jpeg => jpeg(path, fit)?,
        Source::Png => png_rows(path, fit)?,
        Source::Heif => (heif(path, fit)?, None, false),
        Source::Gif | Source::Webp | Source::Bmp | Source::Tiff => whole(path, source)?,
    };
    Ok(Decoded {
        image: opaque_if_unused(image),
        original,
        turned,
    })
}

fn oriented(image: DynamicImage, orientation: Option<Orientation>) -> (DynamicImage, bool) {
    match orientation {
        Some(o) if o != Orientation::NoTransforms => {
            let mut image = image;
            image.apply_orientation(o);
            (image, true)
        }
        Some(_) | None => (image, false),
    }
}

type Got = (DynamicImage, Option<(u32, u32)>, bool);

fn jpeg(path: &Path, fit: Fit) -> Result<Got> {
    let mut d = jpeg_decoder::Decoder::new(BufReader::new(File::open(path)?));
    d.read_info()?;
    let info = d.info().context("a JPEG without a header")?;
    let original = (u32::from(info.width), u32::from(info.height));
    let (w, h) = fit.size(original.0, original.1);
    let to = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
    let (w, h) = d.scale(to(w), to(h))?;
    let pixels = d.decode()?;
    let info = d.info().context("a JPEG without a header")?;
    let (w, h) = (u32::from(w), u32::from(h));
    let wrong = || anyhow!("the JPEG decoded to the wrong number of pixels");
    let image = match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => {
            DynamicImage::ImageLuma8(GrayImage::from_raw(w, h, pixels).ok_or_else(wrong)?)
        }
        jpeg_decoder::PixelFormat::L16 => {
            let gray: Vec<u8> = pixels.as_chunks::<2>().0.iter().map(|p| p[0]).collect();
            DynamicImage::ImageLuma8(GrayImage::from_raw(w, h, gray).ok_or_else(wrong)?)
        }
        jpeg_decoder::PixelFormat::RGB24 => {
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, pixels).ok_or_else(wrong)?)
        }
        jpeg_decoder::PixelFormat::CMYK32 => {
            let rgb: Vec<u8> = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| {
                    let k = u16::from(p[3]);
                    [0, 1, 2].map(|i| (u16::from(p[i]) * k / 255) as u8)
                })
                .collect();
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, rgb).ok_or_else(wrong)?)
        }
    };
    let orientation = d.exif_data().and_then(Orientation::from_exif_chunk);
    let (image, turned) = oriented(image, orientation);
    Ok((image, Some(original), turned))
}

fn png_rows(path: &Path, fit: Fit) -> Result<Got> {
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if reader.info().interlaced {
        return whole(path, Source::Png);
    }
    let channels = match reader.output_color_type().0 {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => bail!("a PNG palette wasn't expanded"),
    };
    let (tw, th) = fit.size(width, height);
    let k = (width / tw).min(height / th).max(1) as usize;
    let (ow, oh) = (width as usize / k, height as usize / k);
    let mut out = Vec::with_capacity(ow * oh * 4);
    let mut acc = vec![0u32; ow * channels];
    let mut rows = 0usize;
    while let Some(row) = reader.next_row()? {
        if out.len() >= ow * oh * 4 {
            break;
        }
        let data = row.data();
        for x in 0..ow * k {
            for c in 0..channels {
                acc[(x / k) * channels + c] += u32::from(data[x * channels + c]);
            }
        }
        rows += 1;
        if rows == k {
            let n = (k * k) as u32;
            for px in acc.chunks_exact(channels) {
                let v = |i: usize| (px[i] / n) as u8;
                out.extend_from_slice(&match channels {
                    1 => [v(0), v(0), v(0), 255],
                    2 => [v(0), v(0), v(0), v(1)],
                    3 => [v(0), v(1), v(2), 255],
                    _ => [v(0), v(1), v(2), v(3)],
                });
            }
            acc.fill(0);
            rows = 0;
        }
    }
    let image = RgbaImage::from_raw(ow as u32, (out.len() / (ow * 4)) as u32, out)
        .context("the PNG ended early")?;
    Ok((
        DynamicImage::ImageRgba8(image),
        Some((width, height)),
        false,
    ))
}

fn whole(path: &Path, source: Source) -> Result<Got> {
    use image::codecs::{
        bmp::BmpDecoder, gif::GifDecoder, png::PngDecoder, tiff::TiffDecoder, webp::WebPDecoder,
    };
    let file = BufReader::new(File::open(path)?);
    let mut decoder: Box<dyn ImageDecoder> = match source {
        Source::Png => Box::new(PngDecoder::new(file)?),
        Source::Gif => Box::new(GifDecoder::new(file)?),
        Source::Webp => Box::new(WebPDecoder::new(file)?),
        Source::Bmp => Box::new(BmpDecoder::new(file)?),
        Source::Tiff => Box::new(TiffDecoder::new(file)?),
        Source::Jpeg | Source::Heif => bail!("{source:?} images decode on their own path"),
    };
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(WHOLE_BYTES);
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation().ok();
    let image = DynamicImage::from_decoder(decoder)?;
    let original = (image.width(), image.height());
    let (image, turned) = oriented(image, orientation);
    Ok((image, Some(original), turned))
}

fn heif(path: &Path, fit: Fit) -> Result<DynamicImage> {
    let info = heifer::read_info_reader(BufReader::new(File::open(path)?))
        .map_err(|e| anyhow!("couldn't read the HEIF image: {e}"))?;
    let (w, h) = fit.size(info.width, info.height);
    let options = heifer::PreviewOptions::new(w, h).with_decode_options(
        heifer::Options::new()
            .with_max_threads(crate::HOST.decode_threads(WHOLE_BYTES))
            .with_max_memory_bytes(WHOLE_BYTES)
            .with_fallback_to_coded_color(true),
    );
    let decoded = heifer::decode_reader_preview_rgba8(BufReader::new(File::open(path)?), &options)
        .map_err(|e| anyhow!("couldn't decode the HEIF image: {e}"))?;
    let image = RgbaImage::from_raw(decoded.width, decoded.height, decoded.data)
        .context("the HEIF image decoded to the wrong number of pixels")?;
    Ok(DynamicImage::ImageRgba8(image))
}

fn opaque_if_unused(image: DynamicImage) -> DynamicImage {
    if !image.color().has_alpha() {
        return DynamicImage::ImageRgb8(image.into_rgb8());
    }
    let image = image.into_rgba8();
    if image.pixels().any(|p| p.0[3] != 255) {
        DynamicImage::ImageRgba8(image)
    } else {
        DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(image).into_rgb8())
    }
}
