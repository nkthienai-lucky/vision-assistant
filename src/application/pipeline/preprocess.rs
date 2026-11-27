use std::io::Cursor;

use image::{
    ImageDecoder, ImageFormat, ImageReader, Limits as DecodeLimits, metadata::Orientation,
};

/// Resource guards applied before any image decoder runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_pixels: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 25 * 1024 * 1024,
            max_pixels: 40_000_000,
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

    let mut output_bytes = bytes.to_vec();
    let mut output_mime = expected_mime.to_owned();
    let mut transforms = Vec::new();
    if let Some(orientation) = exif_orientation(bytes, format, limits)?
        && orientation != Orientation::NoTransforms
    {
        decoded.apply_orientation(orientation);
        transforms.push(format!("exif-orientation={}", orientation.to_exif()));
        output_bytes.clear();
        decoded
            .write_to(&mut Cursor::new(&mut output_bytes), ImageFormat::Png)
            .map_err(|error| PreprocessError::Encode(error.to_string()))?;
        output_mime = "image/png".to_owned();
    }

    Ok(DecodedImage {
        bytes: output_bytes,
        mime: output_mime,
        width: decoded.width(),
        height: decoded.height(),
        transforms,
    })
}
