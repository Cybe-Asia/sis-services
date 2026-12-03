//! A tenant's logo (ADR 0029 Decision 7). The Owner uploads a PNG, WebP or JPEG; it is decoded, bounded and
//! written again as a PNG (transparency kept, no metadata) in the object store article covers already use, then
//! served publicly at a stable, immutable URL that the Owner saves as `brand.logoUrl`. SVG is refused, not
//! sanitised: it can carry script, and the offer letter PDF embeds raster logos only.
use image::{
    codecs::png::PngEncoder, DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder,
    ImageFormat, ImageReader,
};
use std::io::Cursor;

pub const UPLOAD_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const UPLOAD_TYPES: [&str; 3] = ["image/png", "image/webp", "image/jpeg"];
const SOURCE_MAX_SIDE: u32 = 4096;
const SOURCE_MIN_SIDE: u32 = 32;
/// Headers and letterheads draw a logo at most a few hundred pixels wide.
const STORED_MAX_SIDE: u32 = 512;
/// The offer letter reads a logo of at most 1 MiB (admission-services `Logo::fetch`).
pub const STORED_MAX_BYTES: usize = 1024 * 1024;

/// The logo as it is stored, or `None` when the bytes are not a PNG, WebP or JPEG picture of a reasonable size.
/// Runs on the caller's thread: call it from a blocking task.
pub fn normalize(source: &[u8]) -> Option<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::WebP | ImageFormat::Jpeg)
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(SOURCE_MAX_SIDE);
    limits.max_image_height = Some(SOURCE_MAX_SIDE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    if picture.width() < SOURCE_MIN_SIDE || picture.height() < SOURCE_MIN_SIDE {
        return None;
    }
    if picture.width() > STORED_MAX_SIDE || picture.height() > STORED_MAX_SIDE {
        picture = picture.resize(
            STORED_MAX_SIDE,
            STORED_MAX_SIDE,
            image::imageops::FilterType::Lanczos3,
        );
    }
    let rgba = picture.to_rgba8();
    let mut stored = Vec::new();
    PngEncoder::new(&mut stored)
        .write_image(&rgba, rgba.width(), rgba.height(), ExtendedColorType::Rgba8)
        .ok()?;
    (stored.len() <= STORED_MAX_BYTES).then_some(stored)
}

/// A random id per upload, so a URL never changes what it shows and can be cached for good.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The file name of a stored logo (`<32 hex>.png`) back to its id; anything else is not a logo.
pub fn id_of(file: &str) -> Option<&str> {
    file.strip_suffix(".png")
        .filter(|id| id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Where a logo lives in the bucket this service shares: its own prefix, one object per upload.
pub fn object_key(tenant: &str, logo: &str) -> String {
    format!("sis/tenant-logos/{tenant}/{logo}.png")
}

/// The public URL of a logo, under `TENANT_LOGO_PUBLIC_ORIGIN` (the public host that routes `/api/v1/sis-service`).
pub fn public_url(origin: &str, tenant: &str, logo: &str) -> String {
    format!(
        "{}/api/v1/sis-service/tenant-logos/{tenant}/{logo}.png",
        origin.trim_end_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn encoded(picture: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    #[test]
    fn a_logo_is_stored_as_a_bounded_png_that_keeps_transparency() {
        let wide = DynamicImage::new_rgba8(2000, 1000);
        let stored = normalize(&encoded(wide, ImageFormat::Png)).unwrap();
        assert_eq!(image::guess_format(&stored).unwrap(), ImageFormat::Png);
        let read = image::load_from_memory(&stored).unwrap();
        assert_eq!((read.width(), read.height()), (512, 256));
        assert_eq!(
            read.to_rgba8()[(10, 10)][3],
            0,
            "transparent stays transparent"
        );
        let small =
            normalize(&encoded(DynamicImage::new_rgb8(120, 80), ImageFormat::Jpeg)).unwrap();
        let read = image::load_from_memory(&small).unwrap();
        assert_eq!((read.width(), read.height()), (120, 80));
        assert!(normalize(&encoded(DynamicImage::new_rgba8(64, 64), ImageFormat::WebP)).is_some());
    }

    #[test]
    fn svg_and_unreasonable_pictures_are_refused() {
        assert!(normalize(
            b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>"
        )
        .is_none());
        assert!(normalize(b"<?xml version='1.0'?><svg/>").is_none());
        assert!(normalize(b"").is_none());
        assert!(normalize(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").is_none());
        assert!(normalize(&encoded(DynamicImage::new_rgb8(16, 16), ImageFormat::Png)).is_none());
        let mut huge = encoded(DynamicImage::new_rgb8(64, 64), ImageFormat::Png);
        huge[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        assert!(normalize(&huge).is_none());
    }

    #[test]
    fn ids_keys_and_urls() {
        let id = new_id();
        assert_eq!(id_of(&format!("{id}.png")), Some(id.as_str()));
        for bad in [
            "x.png",
            "../a.png",
            &format!("{id}.svg"),
            &format!("{}.png", id.to_uppercase()),
        ] {
            assert!(id_of(bad).is_none(), "{bad}");
        }
        assert_eq!(
            object_key("TENANT-002", "ab"),
            "sis/tenant-logos/TENANT-002/ab.png"
        );
        assert_eq!(
            public_url("https://api.twsi.school/", "TENANT-002", "ab"),
            "https://api.twsi.school/api/v1/sis-service/tenant-logos/TENANT-002/ab.png"
        );
    }
}
