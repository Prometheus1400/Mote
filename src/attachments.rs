//! Images attached to a prompt: recognising one, scaling it down, keeping its
//! bytes beside the session store and loading them for a request.
//!
//! History holds only an [`Image`] description. The file it names is
//! `<store root>/attachments/<sha256>`, shared by every session and fork that
//! refers to it. Nothing deletes it yet.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, imageops::FilterType};
use sha2::{Digest, Sha256};

use crate::contracts::{
    CancelToken, Entry, Image, Message, Model, ModelError, Pending, Preview, Reply, Request,
    UserInput,
};

/// Most images in one message.
pub const MAX_IMAGES: usize = 10;
/// Largest file that can be attached.
pub const MAX_SOURCE_BYTES: u64 = 20 * 1024 * 1024;
/// A longer side than this is scaled down.
pub const MAX_SIDE: u32 = 2000;
/// Largest file sent. Base64 keeps it under 5 MB, the tightest per-image
/// limit among the providers.
const MAX_SENT_BYTES: usize = 3_750_000;
/// Where the files are, under the session store root.
pub const DIRECTORY: &str = "attachments";

fn media_type(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

/// The accepted format of a file that starts with `head`.
fn sniff(head: &[u8]) -> Option<(ImageFormat, &'static str)> {
    let format = image::guess_format(head).ok()?;
    Some((format, media_type(format)?))
}

fn encode(image: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>, String> {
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
    .map_err(|error| format!("cannot be re-encoded: {error}"))?;
    Ok(out.into_inner())
}

/// Check and, where needed, scale or rotate one image file, identified by its
/// content. The error completes a sentence that starts with the file's name.
pub fn prepare(source: Vec<u8>, name: Option<String>) -> Result<Image, String> {
    if source.len() as u64 > MAX_SOURCE_BYTES {
        return Err("is over 20 MB".to_string());
    }
    let (format, media) =
        sniff(&source).ok_or_else(|| "is not a PNG, JPEG, GIF or WebP image".to_string())?;
    let unreadable = |error: image::ImageError| format!("cannot be read: {error}");
    let mut decoder = ImageReader::with_format(Cursor::new(&source), format)
        .into_decoder()
        .map_err(unreadable)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    // Decoding in full rejects a damaged file now, rather than in every
    // later request that would carry it.
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    let oversized =
        decoded.width() > MAX_SIDE || decoded.height() > MAX_SIDE || source.len() > MAX_SENT_BYTES;
    let (data, media, width, height) = if !oversized && orientation == Orientation::NoTransforms {
        let (width, height) = (decoded.width(), decoded.height());
        (source, media, width, height)
    } else {
        // Providers ignore orientation metadata, so it is applied here.
        decoded.apply_orientation(orientation);
        if decoded.width() > MAX_SIDE || decoded.height() > MAX_SIDE {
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
        let media = media_type(format).expect("PNG and JPEG are accepted");
        (data, media, decoded.width(), decoded.height())
    };
    Ok(Image {
        sha256: digest(&data),
        media_type: media.to_string(),
        width,
        height,
        bytes: data.len() as u64,
        name,
        data: Some(data.into()),
    })
}

fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Read and prepare one image file. The error names it.
pub fn read(path: &Path) -> Result<Image, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let shown = name.clone().unwrap_or_else(|| path.display().to_string());
    let mut source = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut source))
        .map_err(|error| format!("{shown}: {error}"))?;
    prepare(source, name).map_err(|reason| format!("{shown} {reason}"))
}

/// Whether `path` is a file whose content is an accepted image.
fn is_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let mut head = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .is_ok_and(|read| sniff(&head[..read]).is_some())
}

/// `file:///a%20b.png` as a path.
fn from_file_url(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let mut out = Vec::new();
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

fn as_path(word: &str, home: Option<&Path>) -> PathBuf {
    if let Some(path) = from_file_url(word) {
        return path.into();
    }
    match (word.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => word.into(),
    }
}

/// The image files a paste names, when it names nothing else. Dragging files
/// into a terminal pastes their paths, quoted or with backslashes. `words`
/// splits a command line the way a shell would.
pub fn pasted_images(
    text: &str,
    words: impl Fn(&str) -> Option<Vec<String>>,
) -> Option<Vec<PathBuf>> {
    let text = text.trim();
    if text.is_empty() || text.len() > 4096 || text.contains('\n') {
        return None;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let home = home.as_deref();
    // Some terminals paste a path as it is, spaces and all.
    let whole = as_path(text, home);
    if is_image_file(&whole) {
        return Some(vec![whole]);
    }
    let paths: Vec<PathBuf> = words(text)?.iter().map(|w| as_path(w, home)).collect();
    (!paths.is_empty() && paths.iter().all(|path| is_image_file(path))).then_some(paths)
}

/// The image files of one session store.
#[derive(Clone, Debug)]
pub struct Attachments {
    directory: PathBuf,
}

impl Attachments {
    pub fn new(store_root: &Path) -> Attachments {
        Attachments {
            directory: store_root.join(DIRECTORY),
        }
    }

    /// `None` for anything that is not a digest, so a description can never
    /// name a file outside the directory.
    fn path(&self, sha256: &str) -> Option<PathBuf> {
        let digest = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit());
        digest.then(|| self.directory.join(sha256))
    }

    /// Write the files of `input` that are not there yet. Each appears whole
    /// or not at all, readable only by this user.
    pub fn save(&self, input: &UserInput) -> Result<(), String> {
        for image in &input.images {
            let Some(path) = self.path(&image.sha256) else {
                return Err("an image has no valid digest".to_string());
            };
            if std::fs::metadata(&path).is_ok_and(|file| file.len() == image.bytes) {
                continue;
            }
            let data = image
                .data
                .as_deref()
                .ok_or_else(|| "an image is no longer in the store".to_string())?;
            self.write(&path, data)
                .map_err(|error| format!("cannot save an image: {error}"))?;
        }
        Ok(())
    }

    fn write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&self.directory)?;
        let unfinished = path.with_extension(format!("{}.part", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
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
    pub fn load(&self, image: &Image) -> Option<Arc<[u8]>> {
        let data = std::fs::read(self.path(&image.sha256)?).ok()?;
        (digest(&data) == image.sha256).then(|| data.into())
    }
}

/// One piece of a user message that has images, in the order to send them.
pub enum Part<'a> {
    Text(String),
    Image {
        media_type: &'a str,
        /// The file in base64.
        data: String,
    },
}

/// A user message as parts: each image, then the text. Images come first and
/// are labelled when there are several, as providers advise, and the labels
/// match the `[Image #n]` in the text.
pub fn parts(input: &UserInput) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    for (number, image) in (1..).zip(&input.images) {
        match &image.data {
            Some(data) => {
                if input.images.len() > 1 {
                    parts.push(Part::Text(format!("Image #{number}:")));
                }
                parts.push(Part::Image {
                    media_type: &image.media_type,
                    data: base64::engine::general_purpose::STANDARD.encode(data),
                });
            }
            None => parts.push(Part::Text(format!(
                "[Image #{number} is no longer available]"
            ))),
        }
    }
    parts.push(Part::Text(input.text.clone()));
    parts
}

/// What a model that cannot read images is told instead of being sent them.
pub const NOT_SHOWN: &str = "[Attached images are not shown: this model does not accept images.]";

/// A model route that loads each request's images just before it is sent, or
/// leaves them out for a model that cannot read them.
pub struct AttachmentModel {
    pub inner: Arc<dyn Model>,
    pub attachments: Attachments,
    pub accepts_images: bool,
}

impl AttachmentModel {
    fn fill(&self, request: &mut Request) {
        for message in &mut request.input {
            let Message::Conversation(Entry::User(input)) = message else {
                continue;
            };
            if input.images.is_empty() {
                continue;
            }
            if !self.accepts_images {
                input.images.clear();
                input.text.push('\n');
                input.text.push_str(NOT_SHOWN);
                continue;
            }
            for image in &mut input.images {
                if image.data.is_none() {
                    image.data = self.attachments.load(image);
                }
            }
        }
    }
}

impl Model for AttachmentModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let has_images = req.input.iter().any(|message| {
            matches!(message, Message::Conversation(Entry::User(input)) if !input.images.is_empty())
        });
        if !has_images {
            return self.inner.attempt(req, cancel, emit);
        }
        let mut filled = (*req).clone();
        self.fill(&mut filled);
        self.inner.attempt(Arc::new(filled), cancel, emit)
    }
}

/// `«data PNGf89504E47…»`, as `osascript` prints clipboard data.
fn from_applescript_data(output: &str) -> Option<Vec<u8>> {
    let hex = output
        .trim()
        .strip_prefix("«data PNGf")?
        .strip_suffix('»')?
        .as_bytes();
    let nibble = |c: u8| (c as char).to_digit(16).map(|n| n as u8);
    hex.chunks(2)
        .map(|pair| match pair {
            [high, low] => Some(nibble(*high)? << 4 | nibble(*low)?),
            _ => None,
        })
        .collect()
}

/// The image on this machine's clipboard, as a PNG file. It asks the system's
/// own tool: `osascript` on macOS, `wl-paste` or `xclip` elsewhere.
pub async fn clipboard_image() -> Result<Vec<u8>, String> {
    let (program, arguments): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("osascript", &["-e", "the clipboard as «class PNGf»"])
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        ("wl-paste", &["--type", "image/png"])
    } else if cfg!(unix) {
        (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-o"],
        )
    } else {
        return Err("pasting an image from the clipboard is not supported here".to_string());
    };
    let run = tokio::process::Command::new(program)
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .map_err(|_| format!("{program} did not answer"))?
        .map_err(|error| format!("cannot run {program}: {error}"))?;
    let data = if cfg!(target_os = "macos") {
        std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(from_applescript_data)
    } else {
        Some(output.stdout)
    };
    data.filter(|data| output.status.success() && !data.is_empty())
        .ok_or_else(|| "there is no image on the clipboard".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let image = prepare(source.clone(), None).unwrap();
            assert_eq!(image.media_type, media);
            assert_eq!((image.width, image.height), (3, 2));
            assert_eq!(image.data.as_deref(), Some(source.as_slice()));
        }
        let refused = prepare(b"not an image".to_vec(), None).unwrap_err();
        assert!(refused.contains("is not a PNG"), "{refused}");
        let damaged = file(30, 30, ImageFormat::Png)[..40].to_vec();
        assert!(
            prepare(damaged, None)
                .unwrap_err()
                .contains("cannot be read")
        );
    }

    #[test]
    fn a_long_side_is_scaled_down_keeping_the_shape() {
        let image = prepare(file(4000, 1000, ImageFormat::Png), None).unwrap();
        assert_eq!((image.width, image.height), (2000, 500));
        assert_eq!(image.media_type, "image/png");
        let sent = image::load_from_memory(image.data.as_deref().unwrap()).unwrap();
        assert_eq!((sent.width(), sent.height()), (2000, 500));
        assert_eq!(image.estimated_tokens(), 72 * 18);
    }

    #[test]
    fn an_oversized_file_is_refused() {
        let mut source = file(1, 1, ImageFormat::Png);
        source.resize(MAX_SOURCE_BYTES as usize + 1, 0);
        assert_eq!(prepare(source, None).unwrap_err(), "is over 20 MB");
    }

    #[test]
    fn saved_bytes_load_back_and_damage_is_noticed() {
        let root = tempfile::tempdir().unwrap();
        let store = Attachments::new(root.path());
        let image = prepare(file(2, 2, ImageFormat::Png), None).unwrap();
        let input = UserInput {
            text: "[Image #1]".to_string(),
            images: vec![image.clone()],
        };
        store.save(&input).unwrap();
        store.save(&input).unwrap();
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
    }

    #[test]
    fn a_dragged_path_is_found_however_it_is_quoted() {
        let root = tempfile::tempdir().unwrap();
        let shot = root.path().join("screen shot.png");
        std::fs::write(&shot, file(2, 2, ImageFormat::Png)).unwrap();
        let notes = root.path().join("notes.png");
        std::fs::write(&notes, "text with an image's name").unwrap();
        let split = |text: &str| crate::terminal::frontend::external_editor::split_command(text);

        let plain = shot.display().to_string();
        for pasted in [
            plain.clone(),
            format!("'{plain}' "),
            plain.replace(' ', "\\ "),
            format!("file://{}", plain.replace(' ', "%20")),
        ] {
            let found = pasted_images(&pasted, split);
            assert_eq!(found, Some(vec![shot.clone()]), "{pasted}");
        }
        let two = format!("'{plain}' '{plain}'");
        assert_eq!(pasted_images(&two, split).map(|p| p.len()), Some(2));
        for text in [
            notes.display().to_string(),
            format!("look at '{plain}'"),
            "/no/such/file.png".to_string(),
            String::new(),
        ] {
            assert_eq!(pasted_images(&text, split), None, "{text}");
        }
    }

    #[test]
    fn clipboard_data_is_read_from_applescript() {
        assert_eq!(
            from_applescript_data("«data PNGf89504E470D»\n"),
            Some(vec![0x89, 0x50, 0x4e, 0x47, 0x0d])
        );
        for other in ["", "«data PNGf895»", "some text", "«data TIFF00»"] {
            assert_eq!(from_applescript_data(other), None, "{other}");
        }
    }

    #[test]
    fn several_images_are_labelled_and_a_lost_one_is_said_to_be() {
        let image = prepare(file(2, 2, ImageFormat::Png), None).unwrap();
        let mut lost = image.clone();
        lost.data = None;
        let input = UserInput {
            text: "[Image #1] [Image #2] compare".to_string(),
            images: vec![image, lost],
        };
        let shown: Vec<String> = parts(&input)
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Image { media_type, .. } => media_type.to_string(),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "Image #1:",
                "image/png",
                "[Image #2 is no longer available]",
                "[Image #1] [Image #2] compare",
            ]
        );
    }
}
