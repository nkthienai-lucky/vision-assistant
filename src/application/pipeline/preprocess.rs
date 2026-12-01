use std::io::Cursor;

use image::{
    ImageDecoder, ImageFormat, ImageReader, Limits as DecodeLimits, metadata::Orientation,
};

/// Resource guards applied before any image decoder runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_pixels: u64,
    /// Longer images are downscaled before inference: a VLM gains nothing
    /// from a 24 MP phone photo, and image tokens and re-encode size stay bounded.
    pub max_long_edge: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 25 * 1024 * 1024,
            max_pixels: 40_000_000,
            // A4 at 200 dpi is 1654x2339; text stays legible at a 2048 px long edge.
            max_long_edge: 2048,
        }
    }
}

/// Decoded image ready for a vision provider, with any applied transforms recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub transforms: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PreprocessError {
    #[error("image exceeds the byte limit")]
    ByteCap,
    #[error("image exceeds the pixel cap")]
    PixelCap,
    #[error("image bytes do not match a supported image format")]
    InvalidMagic,
    #[error(
        "PDF input is not wired into the image pipeline yet; the text-layer helper exists in pipeline/pdf.rs"
    )]
    PdfNotWired,
    #[error("PDF could not be rendered: {0}")]
    Pdf(String),
    #[error("MIME hint does not match the decoded image format")]
    MimeMismatch,
    #[error("failed to decode image: {0}")]
    Decode(String),
    #[error("failed to encode oriented image: {0}")]
    Encode(String),
}

/// Sniffs only the formats this service accepts, before any decoder is constructed.
fn sniff_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::WebP)
    } else if bytes.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else {
        None
    }
}

const DECODE_BUDGET_BYTES_PER_PIXEL: u64 = 64;
const MAX_DECODE_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

/// Guards both decoder-reported and decoded dimensions against the pixel cap.
pub fn check_pixel_cap(width: u32, height: u32, max_pixels: u64) -> Result<(), PreprocessError> {
    if u64::from(width).saturating_mul(u64::from(height)) > max_pixels {
        Err(PreprocessError::PixelCap)
    } else {
        Ok(())
    }
}

fn decode_limits(limits: &Limits) -> DecodeLimits {
    let mut decode_limits = DecodeLimits::default();
    decode_limits.max_alloc = Some(
        limits
            .max_pixels
            .saturating_mul(DECODE_BUDGET_BYTES_PER_PIXEL)
            .min(MAX_DECODE_BUDGET_BYTES),
    );
    decode_limits
}

fn canonical_mime(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Bmp => "image/bmp",
        _ => "application/octet-stream",
    }
}

fn exif_orientation(
    bytes: &[u8],
    format: ImageFormat,
    limits: &Limits,
) -> Result<Option<Orientation>, PreprocessError> {
    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(decode_limits(limits));
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| PreprocessError::Decode(error.to_string()))?;
    let exif = decoder
        .exif_metadata()
        .map_err(|error| PreprocessError::Decode(error.to_string()))?;
    Ok(exif.as_deref().and_then(Orientation::from_exif_chunk))
}

/// Rejects oversized or malformed input, then decodes dimensions and pixels.
pub fn validate_and_decode(
    bytes: &[u8],
    mime_hint: &str,
    limits: &Limits,
) -> Result<DecodedImage, PreprocessError> {
    if bytes.len() > limits.max_bytes {
        return Err(PreprocessError::ByteCap);
    }

    if bytes.starts_with(b"%PDF-") || mime_hint.eq_ignore_ascii_case("application/pdf") {
        return Err(PreprocessError::PdfNotWired);
    }
    let format = sniff_format(bytes).ok_or(PreprocessError::InvalidMagic)?;
    let expected_mime = canonical_mime(format);
    if !mime_hint
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case(expected_mime)
    {
        return Err(PreprocessError::MimeMismatch);
    }

    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| PreprocessError::Decode(error.to_string()))?;
    check_pixel_cap(width, height, limits.max_pixels)?;

    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(decode_limits(limits));
    let mut decoded = reader
        .decode()
        .map_err(|error| PreprocessError::Decode(error.to_string()))?;
    check_pixel_cap(decoded.width(), decoded.height(), limits.max_pixels)?;

    let mut transforms = Vec::new();
    if let Some(orientation) = exif_orientation(bytes, format, limits)?
        && orientation != Orientation::NoTransforms
    {
        decoded.apply_orientation(orientation);
        transforms.push(format!("exif-orientation={}", orientation.to_exif()));
    }
    let long_edge = decoded.width().max(decoded.height());
    if long_edge > limits.max_long_edge {
        let scale = f64::from(limits.max_long_edge) / f64::from(long_edge);
        let width = ((f64::from(decoded.width()) * scale).round() as u32).max(1);
        let height = ((f64::from(decoded.height()) * scale).round() as u32).max(1);
        decoded = decoded.resize_exact(width, height, image::imageops::FilterType::Triangle);
        transforms.push(format!("resize={width}x{height}"));
    }

    let (output_bytes, output_mime) = if transforms.is_empty() {
        (bytes.to_vec(), expected_mime.to_owned())
    } else {
        // Photos stay JPEG (a full-resolution PNG re-encode can exceed the
        // provider byte cap); everything else becomes lossless PNG.
        let target = if format == ImageFormat::Jpeg {
            ImageFormat::Jpeg
        } else {
            ImageFormat::Png
        };
        let mut encoded = Vec::new();
        let image = if target == ImageFormat::Jpeg {
            image::DynamicImage::ImageRgb8(decoded.to_rgb8())
        } else {
            decoded.clone()
        };
        image
            .write_to(&mut Cursor::new(&mut encoded), target)
            .map_err(|error| PreprocessError::Encode(error.to_string()))?;
        (encoded, canonical_mime(target).to_owned())
    };

    Ok(DecodedImage {
        bytes: output_bytes,
        mime: output_mime,
        width: decoded.width(),
        height: decoded.height(),
        transforms,
    })
}

/// Shrinks an already-validated image so its long edge is at most
/// `max_long_edge`, keeping its format; returns the bytes unchanged when they
/// already fit. Used for the OCR pass: glm-ocr's prompt grows with pixels
/// (4048 tokens at 2048 px), and 1536 px kept every total and tax id on the
/// smoke set while cutting OCR time by about 40%.
pub fn downscale_long_edge(
    image: &DecodedImage,
    max_long_edge: u32,
) -> Result<Vec<u8>, PreprocessError> {
    let long_edge = image.width.max(image.height);
    if long_edge <= max_long_edge || max_long_edge == 0 {
        return Ok(image.bytes.clone());
    }
    let format = if image.mime == "image/jpeg" {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    };
    let decoded = image::load_from_memory_with_format(&image.bytes, format)
        .map_err(|error| PreprocessError::Decode(error.to_string()))?;
    let scale = f64::from(max_long_edge) / f64::from(long_edge);
    let width = ((f64::from(image.width) * scale).round() as u32).max(1);
    let height = ((f64::from(image.height) * scale).round() as u32).max(1);
    let resized = decoded.resize_exact(width, height, image::imageops::FilterType::Triangle);
    let resized = if format == ImageFormat::Jpeg {
        image::DynamicImage::ImageRgb8(resized.to_rgb8())
    } else {
        resized
    };
    let mut encoded = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut encoded), format)
        .map_err(|error| PreprocessError::Encode(error.to_string()))?;
    Ok(encoded)
}
