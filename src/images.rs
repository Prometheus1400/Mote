//! Images `read` returns: recognising one, scaling it down, keeping its bytes
//! beside the session store and loading them for a request.
//!
//! History holds only an [`Image`] description. The file it names is
//! `<store root>/images/<sha256>`, shared by every session and fork that
//! refers to it, so a conversation keeps what the model saw when the original
//! file changes or goes away. Nothing deletes these files yet.

use anyhow::Context as _;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, imageops::FilterType};
use sha2::{Digest, Sha256};

use crate::contracts::{
    CancelToken, Entry, Image, Message, Model, ModelError, Outcome, Pending, Preview, Reply,
    Request,
};

/// A longer side than this is scaled down.
const MAX_SIDE: u32 = 2000;
/// Largest image decoded, so that a small file cannot fill memory.
const MAX_PIXELS: u64 = 100_000_000;
/// Largest file sent. Base64 keeps it at 5 MB, the tightest limit for one
/// image among the providers.
const MAX_SENT_BYTES: usize = 3_750_000;
/// Most image bytes in one request, newest first. In base64 this is 20 MB,
/// which leaves room for the text under Anthropic's 32 MB.
const MAX_REQUEST_BYTES: u64 = 15_000_000;
/// Most images in one request. Anthropic takes 100 for its smaller models.
const MAX_REQUEST_IMAGES: usize = 100;
/// Where the files are, under the session store root.
const DIRECTORY: &str = "images";

fn media_type(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

/// The accepted format of a file, from its content.
fn sniff(source: &[u8]) -> Option<(ImageFormat, &'static str)> {
    let format = image::guess_format(source).ok()?;
    Some((format, media_type(format)?))
}

/// Whether a file holds an image a model can be sent.
pub fn is_image(source: &[u8]) -> bool {
    sniff(source).is_some()
}

fn encode(image: &DynamicImage, format: ImageFormat) -> anyhow::Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    if format == ImageFormat::Jpeg {
        // JPEG has no transparency: show what is see-through as white.
        let rgba = image.to_rgba8();
        let flat = image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            let over =
                |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
            image::Rgb([over(r), over(g), over(b)])
        });
        flat.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 85))
    } else {
        image.write_to(&mut out, format)
    }
    .map_err(|error| anyhow::anyhow!("cannot be re-encoded: {error}"))?;
    Ok(out.into_inner())
}

/// An image ready to send, and the size of the one it was made from.
pub struct Prepared {
    pub image: Image,
    source: (u32, u32),
}

impl Prepared {
    /// What the tool result says about the image read from `path`.
    pub fn describe(&self, path: &str) -> String {
        let Image { width, height, .. } = self.image;
        let mut text = format!("Read image {path}: {width}×{height}");
        if self.source != (width, height) {
            let (width, height) = self.source;
            text.push_str(&format!(", scaled down from {width}×{height}"));
        }
        text
    }
}

/// Check and, where needed, scale or rotate one image file, identified by its
/// content. The error completes a sentence that starts with the file's name.
pub fn prepare(source: Vec<u8>) -> anyhow::Result<Prepared> {
    prepare_with_pixels(source).map(|(prepared, _)| prepared)
}

/// [`prepare`], also returning the decoded pixels when the prepared bytes are
/// the source unchanged. Any other result is `None`, because its bytes were
/// made here and the pixels of them were never decoded.
pub(crate) fn prepare_with_pixels(
    source: Vec<u8>,
) -> anyhow::Result<(Prepared, Option<DynamicImage>)> {
    let (format, media) = sniff(&source).context("is not a PNG, JPEG, GIF or WebP image")?;
    // Its text has its cause already, so it is not kept as one.
    let unreadable = |error: image::ImageError| anyhow::anyhow!("cannot be read: {error}");
    let mut decoder = ImageReader::with_format(Cursor::new(&source), format)
        .into_decoder()
        .map_err(unreadable)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        anyhow::bail!("is too large an image: {width}×{height}");
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    // Decoding in full rejects a damaged file now, rather than in every
    // later request that would carry it.
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    // Providers ignore orientation metadata, so it is applied here.
    decoded.apply_orientation(orientation);
    let original = (decoded.width(), decoded.height());
    let too_long = original.0 > MAX_SIDE || original.1 > MAX_SIDE;
    let unchanged =
        !too_long && source.len() <= MAX_SENT_BYTES && orientation == Orientation::NoTransforms;
    let (data, media) = if unchanged {
        (source, media)
    } else {
        if too_long {
            decoded = decoded.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle);
        }
        // Screenshots stay lossless while that is small enough.
        let mut format = match format {
            ImageFormat::Jpeg => ImageFormat::Jpeg,
            _ => ImageFormat::Png,
        };
        let mut data = encode(&decoded, format)?;
        while data.len() > MAX_SENT_BYTES {
            if format == ImageFormat::Jpeg {
                let (width, height) = (decoded.width() / 2, decoded.height() / 2);
                decoded = decoded.resize(width.max(1), height.max(1), FilterType::Triangle);
            }
            format = ImageFormat::Jpeg;
            data = encode(&decoded, format)?;
        }
        (data, media_type(format).expect("PNG and JPEG are accepted"))
    };
    let prepared = Prepared {
        image: Image {
            sha256: digest(&data),
            media_type: media.to_string(),
            width: decoded.width(),
            height: decoded.height(),
            bytes: data.len() as u64,
            data: Some(data.into()),
        },
        source: original,
    };
    Ok((prepared, unchanged.then_some(decoded)))
}

fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The image files beside one session store.
#[derive(Clone, Debug)]
pub struct ImageStore {
    directory: PathBuf,
}

impl ImageStore {
    pub fn new(store_root: &Path) -> ImageStore {
        ImageStore {
            directory: store_root.join(DIRECTORY),
        }
    }

    /// `None` for anything that is not a digest, so a description can never
    /// name a file outside the directory.
    pub fn path(&self, sha256: &str) -> Option<PathBuf> {
        let digest = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit());
        digest.then(|| self.directory.join(sha256))
    }

    /// Write the file of `image` if it is not there yet. It appears whole or
    /// not at all, readable only by this user.
    pub fn save(&self, image: &Image) -> anyhow::Result<()> {
        let (Some(path), Some(data)) = (self.path(&image.sha256), &image.data) else {
            anyhow::bail!("cannot save an image without its content");
        };
        if std::fs::metadata(&path).is_ok_and(|file| file.len() == image.bytes) {
            return Ok(());
        }
        self.write(&path, data).context("cannot save an image")
    }

    fn write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
        let mut directory = std::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
        directory.create(&self.directory)?;
        // Two calls that save the same image never share an unfinished file.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let unfinished = path.with_extension(format!("{}-{number}.part", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options.open(&unfinished).and_then(|mut file| {
            file.write_all(data)?;
            file.sync_all()?;
            std::fs::rename(&unfinished, path)
        });
        if written.is_err() {
            let _ = std::fs::remove_file(&unfinished);
        }
        written
    }

    /// The bytes `image` describes, or `None` when the file is missing or is
    /// not what was saved.
    fn load(&self, image: &Image) -> Option<Arc<[u8]>> {
        let data = std::fs::read(self.path(&image.sha256)?).ok()?;
        (digest(&data) == image.sha256).then(|| data.into())
    }
}

/// An image in the form providers take.
pub struct Encoded<'a> {
    pub media_type: &'a str,
    pub base64: String,
}

impl Encoded<'_> {
    pub fn url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, self.base64)
    }
}

/// The text and images of a tool result to send. The text says so when an
/// image is no longer there.
pub fn to_send(outcome: &Outcome) -> (String, Vec<Encoded<'_>>) {
    let mut text = outcome.content.clone();
    let mut images = Vec::new();
    for image in &outcome.images {
        match &image.data {
            Some(data) => images.push(Encoded {
                media_type: &image.media_type,
                base64: base64::engine::general_purpose::STANDARD.encode(data),
            }),
            None => text.push_str("\n[The image is no longer available.]"),
        }
    }
    (text, images)
}

/// Told to a model that cannot be sent an image.
const NOT_ACCEPTED: &str = "\n[The image is not shown: this model is not set up to take images.]";
/// Told instead of an image that newer ones leave no room for.
const NO_ROOM: &str =
    "\n[The image is not shown again: newer ones take its place. Read it again if you need it.]";

/// Whether the model with this connection and ID takes images.
pub type AcceptsImages = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// A model route that loads each request's images just before it is sent.
pub struct ImageModel {
    pub inner: Arc<dyn Model>,
    pub store: ImageStore,
    pub accepts: AcceptsImages,
}

/// Load the images of `input`, or say in the text why one is left out.
fn fill(input: &mut [Message], store: &ImageStore, accepted: bool) {
    let (mut bytes, mut count) = (0, 0);
    for message in input.iter_mut().rev() {
        let Message::Conversation(Entry::Tool(outcome)) = message else {
            continue;
        };
        if outcome.images.is_empty() {
            continue;
        }
        bytes += outcome.images.iter().map(|image| image.bytes).sum::<u64>();
        count += outcome.images.len();
        let note = if !accepted {
            NOT_ACCEPTED
        } else if bytes > MAX_REQUEST_BYTES || count > MAX_REQUEST_IMAGES {
            NO_ROOM
        } else {
            for image in &mut outcome.images {
                image.data = store.load(image);
            }
            continue;
        };
        outcome.images.clear();
        outcome.content.push_str(note);
    }
}

impl Model for ImageModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let has_images = req.input.iter().any(|message| {
            matches!(message, Message::Conversation(Entry::Tool(outcome)) if !outcome.images.is_empty())
        });
        if !has_images {
            return self.inner.attempt(req, cancel, emit);
        }
        let accepted = (self.accepts)(&req.connection, &req.model);
        let store = self.store.clone();
        Box::pin(async move {
            let mut filled = (*req).clone();
            let mut input = std::mem::take(&mut filled.input);
            filled.input = tokio::task::spawn_blocking(move || {
                fill(&mut input, &store, accepted);
                input
            })
            .await
            .map_err(|error| {
                ModelError::with_code(
                    crate::contracts::Stop::Failed,
                    "images_not_loaded",
                    format!("the images of this request could not be loaded: {error}"),
                )
            })?;
            self.inner.attempt(Arc::new(filled), cancel, emit).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::Status;

    /// A tiny generated image file.
    fn file(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, 7])
        }));
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn the_type_comes_from_the_content() {
        for (format, media) in [
            (ImageFormat::Png, "image/png"),
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let source = file(3, 2, format);
            assert!(is_image(&source));
            let prepared = prepare(source.clone()).unwrap();
            assert_eq!(prepared.describe("a"), "Read image a: 3×2");
            assert_eq!(prepared.image.media_type, media);
            assert_eq!(prepared.image.data.as_deref(), Some(source.as_slice()));
            let (again, pixels) = prepare_with_pixels(source.clone()).unwrap();
            assert_eq!(again.image.data, prepared.image.data);
            let pixels = pixels.expect("unchanged source keeps its pixels");
            assert_eq!(pixels, image::load_from_memory(&source).unwrap());
        }
        assert!(!is_image(b"plain text"));
        let damaged = file(30, 30, ImageFormat::Png)[..40].to_vec();
        let error = format!("{:#}", prepare(damaged).err().unwrap());
        assert!(error.contains("cannot be read"), "{error}");
        let cause = error.rsplit(": ").next().unwrap();
        assert_eq!(error.matches(cause).count(), 1, "{error}");
    }

    #[test]
    fn a_long_side_is_scaled_down_keeping_the_shape() {
        let (prepared, pixels) = prepare_with_pixels(file(4000, 1000, ImageFormat::Png)).unwrap();
        assert_eq!(
            prepared.describe("wide.png"),
            "Read image wide.png: 2000×500, scaled down from 4000×1000"
        );
        assert_eq!(prepared.image.media_type, "image/png");
        let sent = image::load_from_memory(prepared.image.data.as_deref().unwrap()).unwrap();
        assert_eq!((sent.width(), sent.height()), (2000, 500));
        assert_eq!(prepared.image.estimated_tokens(), 72 * 18);
        assert!(pixels.is_none());
    }

    /// A JPEG of 3 by 2 pixels whose Exif orientation turns it a quarter turn.
    fn turned_jpeg() -> Vec<u8> {
        let jpeg = file(3, 2, ImageFormat::Jpeg);
        // A little-endian TIFF holding one Orientation entry, 6: rotate 90°.
        let mut tiff = b"II*\0\x08\0\0\0\x01\0".to_vec();
        tiff.extend([0x12, 0x01, 0x03, 0x00, 0x01, 0, 0, 0, 0x06, 0x00, 0, 0]);
        tiff.extend([0, 0, 0, 0]);
        let mut segment = b"Exif\0\0".to_vec();
        segment.extend(tiff);
        let length = u16::try_from(segment.len() + 2).unwrap();
        let mut out = jpeg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(length.to_be_bytes());
        out.extend(segment);
        out.extend(&jpeg[2..]);
        out
    }

    #[test]
    fn a_turned_picture_is_made_again_and_has_no_source_pixels() {
        let (prepared, pixels) = prepare_with_pixels(turned_jpeg()).unwrap();
        assert_eq!(
            (prepared.image.width, prepared.image.height),
            (2, 3),
            "the orientation is applied"
        );
        assert!(pixels.is_none());
    }

    #[test]
    fn a_file_over_the_sent_limit_is_made_again_and_has_no_source_pixels() {
        // Trailing bytes after the end of a JPEG make it too big to send as it is.
        let mut source = file(3, 2, ImageFormat::Jpeg);
        source.resize(MAX_SENT_BYTES + 1, 0);
        let (prepared, pixels) = prepare_with_pixels(source.clone()).unwrap();
        assert_ne!(prepared.image.data.as_deref(), Some(source.as_slice()));
        assert!(prepared.image.bytes <= MAX_SENT_BYTES as u64);
        assert!(pixels.is_none());
    }

    #[test]
    fn a_huge_picture_in_a_small_file_is_refused_before_it_is_decoded() {
        // A PNG header alone: 20,000 by 20,000, with a valid checksum.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(20_000u32.to_be_bytes());
        png.extend(20_000u32.to_be_bytes());
        png.extend([8, 2, 0, 0, 0]);
        let mut crc = !0u32;
        for byte in &png[12..] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        png.extend((!crc).to_be_bytes());
        png.extend(b"\0\0\0\0IDAT\x35\xaf\x06\x1e");
        let error = prepare(png).err().unwrap();
        assert_eq!(error.to_string(), "is too large an image: 20000×20000");
    }

    #[test]
    fn saved_bytes_load_back_and_damage_is_noticed() {
        let root = tempfile::tempdir().unwrap();
        let store = ImageStore::new(root.path());
        let image = prepare(file(2, 2, ImageFormat::Png)).unwrap().image;
        store.save(&image).unwrap();
        store.save(&image).unwrap();
        assert_eq!(store.load(&image), image.data);

        let path = root.path().join(DIRECTORY).join(&image.sha256);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&path, b"changed").unwrap();
        assert_eq!(store.load(&image), None);
        let mut outside = image;
        outside.sha256 = "../secret".to_string();
        assert_eq!(store.load(&outside), None);
        assert!(store.save(&outside).is_err());
    }

    fn result(image: &Image) -> Message {
        let mut outcome = Outcome::new("c", Status::Succeeded, "Read image");
        outcome.images = vec![Image {
            data: None,
            ..image.clone()
        }];
        Message::Conversation(Entry::Tool(outcome))
    }

    fn sent(message: &Message) -> (String, usize) {
        let Message::Conversation(Entry::Tool(outcome)) = message else {
            panic!("a tool result");
        };
        let (text, images) = to_send(outcome);
        (text, images.len())
    }

    #[test]
    fn a_request_has_the_newest_images_and_says_why_others_are_missing() {
        let root = tempfile::tempdir().unwrap();
        let store = ImageStore::new(root.path());
        let image = prepare(file(2, 2, ImageFormat::Png)).unwrap().image;
        store.save(&image).unwrap();
        let large = Image {
            bytes: MAX_REQUEST_BYTES,
            ..image.clone()
        };
        let mut lost = image.clone();
        lost.sha256 = "0".repeat(64);

        let mut input = [result(&large), result(&lost), result(&image)];
        fill(&mut input, &store, true);
        let [first, second, third] = input.each_ref().map(sent);
        assert_eq!(third, ("Read image".to_string(), 1));
        assert!(second.0.contains("no longer available"), "{second:?}");
        assert!(first.0.contains("newer ones take its place"), "{first:?}");
        assert_eq!((first.1, second.1), (0, 0));

        let mut input = [result(&image)];
        fill(&mut input, &store, false);
        let (text, images) = sent(&input[0]);
        assert!(text.contains("not set up to take images"), "{text}");
        assert_eq!(images, 0);
    }
}
