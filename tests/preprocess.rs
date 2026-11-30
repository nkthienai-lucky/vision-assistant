mod support;

use std::io::Cursor;

use support::fixtures::valid_png_fixture;
use vision_assistant::application::pipeline::preprocess::{
    Limits, PreprocessError, check_pixel_cap, validate_and_decode,
};

fn jpeg_with_exif_orientation(orientation: u16) -> Vec<u8> {
    let mut rgb = image::RgbImage::new(4, 2);
    for y in 0..2 {
        for x in 0..4 {
            let color = if y == 0 { [255, 0, 0] } else { [0, 0, 255] };
            rgb.put_pixel(x, y, image::Rgb(color));
        }
    }
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgb8(rgb)
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .expect("fixture must encode as JPEG");

    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    let mut value = [0u8; 4];
    value[..2].copy_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&value);
    tiff.extend_from_slice(&0u32.to_le_bytes());

    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let segment_len = u16::try_from(payload.len() + 2).expect("APP1 segment fits");

    let mut bytes = vec![0xff, 0xd8];
    bytes.extend_from_slice(&[0xff, 0xe1]);
    bytes.extend_from_slice(&segment_len.to_be_bytes());
    bytes.extend_from_slice(&payload);
    bytes.extend_from_slice(&jpeg[2..]);
    bytes
}

#[test]
fn rejects_image_over_pixel_cap() {
    let bytes = valid_png_fixture(8000, 8000);
    let result = validate_and_decode(&bytes, "image/png", &Limits::default());
    assert!(matches!(result, Err(PreprocessError::PixelCap)));
}

#[test]
fn rejects_decoded_dimensions_over_pixel_cap() {
    assert!(matches!(
        check_pixel_cap(9, 2, 16),
        Err(PreprocessError::PixelCap)
    ));
    assert_eq!(check_pixel_cap(8, 2, 16), Ok(()));
}

#[test]
fn rejects_polyglot_non_image() {
    let bytes = b"this is not an image\x89PNG";
    let result = validate_and_decode(bytes, "image/png", &Limits::default());
    assert!(matches!(result, Err(PreprocessError::InvalidMagic)));
}

#[test]
fn rejects_image_over_byte_cap() {
    let bytes = valid_png_fixture(2, 2);
    let limits = Limits {
        max_bytes: bytes.len() - 1,
        ..Limits::default()
    };
    let result = validate_and_decode(&bytes, "image/png", &limits);
    assert!(matches!(result, Err(PreprocessError::ByteCap)));
}

#[test]
fn byte_cap_is_inclusive() {
    let bytes = valid_png_fixture(2, 2);
    let limits = Limits {
        max_bytes: bytes.len(),
        ..Limits::default()
    };
    assert!(validate_and_decode(&bytes, "image/png", &limits).is_ok());
}

#[test]
fn rejects_truncated_png_with_valid_magic() {
    let bytes = b"\x89PNG\r\n\x1a\nnot-a-complete-image";
    let result = validate_and_decode(bytes, "image/png", &Limits::default());
    assert!(matches!(result, Err(PreprocessError::Decode(_))));
}

#[test]
fn rejects_mime_hint_that_disagrees_with_magic_bytes() {
    let bytes = valid_png_fixture(2, 2);
    let result = validate_and_decode(&bytes, "image/jpeg", &Limits::default());
    assert!(matches!(result, Err(PreprocessError::MimeMismatch)));
}

#[test]
fn accepts_mime_hint_with_parameters_and_mixed_case() {
    let bytes = valid_png_fixture(4, 3);
    let result = validate_and_decode(&bytes, "IMAGE/PNG; charset=binary", &Limits::default())
        .expect("canonical MIME hint must be accepted");
    assert_eq!(result.mime, "image/png");
}

#[test]
fn decodes_valid_png_without_transform() {
    let bytes = valid_png_fixture(12, 8);
    let result = validate_and_decode(&bytes, "image/png", &Limits::default())
        .expect("valid PNG must decode");
    assert_eq!(result.width, 12);
    assert_eq!(result.height, 8);
    assert_eq!(result.mime, "image/png");
    assert_eq!(result.transforms, Vec::<String>::new());
    assert_eq!(result.bytes, bytes);
}

#[test]
fn pixel_cap_is_inclusive() {
    let bytes = valid_png_fixture(4, 2);
    let at_cap = Limits {
        max_pixels: 8,
        ..Limits::default()
    };
    assert!(validate_and_decode(&bytes, "image/png", &at_cap).is_ok());

    let one_below = Limits {
        max_pixels: 7,
        ..Limits::default()
    };
    assert!(matches!(
        validate_and_decode(&bytes, "image/png", &one_below),
        Err(PreprocessError::PixelCap)
    ));
}

#[test]
fn applies_exif_orientation_and_records_transform() {
    let bytes = jpeg_with_exif_orientation(6);
    let result = validate_and_decode(&bytes, "image/jpeg", &Limits::default())
        .expect("JPEG with EXIF orientation must decode");
    assert_eq!(result.width, 2);
    assert_eq!(result.height, 4);
    assert_eq!(result.transforms, vec!["exif-orientation=6".to_owned()]);
}

#[test]
fn oriented_jpeg_is_reencoded_upright_and_stays_jpeg() {
    let bytes = jpeg_with_exif_orientation(6);
    let result = validate_and_decode(&bytes, "image/jpeg", &Limits::default())
        .expect("JPEG with EXIF orientation must decode");
    // A full-resolution PNG re-encode of a phone photo can exceed the provider
    // byte cap; photos stay JPEG.
    assert_eq!(result.mime, "image/jpeg");

    let upright = image::load_from_memory(&result.bytes).expect("re-encoded JPEG must decode");
    assert_eq!(upright.width(), 2);
    assert_eq!(upright.height(), 4);
    let top_left = upright.to_rgb8().get_pixel(0, 0).0;
    assert!(
        top_left[2] > 150 && top_left[0] < 100,
        "top-left should be the former bottom-left (blue), got {top_left:?}"
    );
}

#[test]
fn identity_exif_orientation_adds_no_transform() {
    let bytes = jpeg_with_exif_orientation(1);
    let result = validate_and_decode(&bytes, "image/jpeg", &Limits::default())
        .expect("JPEG with identity orientation must decode");
    assert!(result.transforms.is_empty());
    assert_eq!(result.mime, "image/jpeg");
    assert_eq!(result.bytes, bytes);
}

#[test]
fn pdf_input_is_reported_as_an_unwired_path_not_corrupt_bytes() {
    let error = vision_assistant::application::pipeline::preprocess::validate_and_decode(
        b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n",
        "application/pdf",
        &vision_assistant::application::pipeline::preprocess::Limits::default(),
    )
    .expect_err("PDF is not wired into the image pipeline");

    let message = format!("{error}");
    assert!(message.contains("PDF"), "{message}");
}

#[test]
fn large_images_are_downscaled_to_the_long_edge_limit() {
    let bytes = valid_png_fixture(4000, 3000);
    let image = validate_and_decode(&bytes, "image/png", &Limits::default()).unwrap();
    assert_eq!((image.width, image.height), (2048, 1536));
    assert!(image.transforms.iter().any(|t| t.starts_with("resize=")));
    let decoded = image::load_from_memory(&image.bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (2048, 1536));
    assert_eq!(image.mime, "image/png");
}

#[test]
fn images_within_the_limit_pass_through_unchanged() {
    let bytes = valid_png_fixture(1654, 2339 / 2);
    let image = validate_and_decode(&bytes, "image/png", &Limits::default()).unwrap();
    assert_eq!(image.bytes, bytes);
    assert!(image.transforms.is_empty());
}
