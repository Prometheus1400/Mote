//! Images in terminal rows, with the Kitty graphics protocol's [Unicode
//! placeholders](https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders).
//!
//! An image is rows of ordinary characters, whose colour names the image. So it
//! wraps, scrolls, reaches native scrollback and is rebuilt like text, and the
//! writer's cell drawing needs to know nothing about it. The writer only sends
//! the picture itself, once, before the first row that shows it.
//!
//! Plugins get such rows from `mote.ui.image_rows`.

use std::collections::HashMap;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use anyhow::Context as _;
use base64::Engine as _;
use image::ImageFormat;
use image::imageops::FilterType;
use sha2::{Digest as _, Sha256};

/// The character a terminal replaces with a part of an image.
pub const PLACEHOLDER: char = '\u{10EEEE}';
/// Marks the row and column of a placeholder, from 0. The start of Kitty's
/// `rowcolumn-diacritics.txt`; its length is the most rows an image takes.
const DIACRITICS: [char; 30] = [
    '\u{305}', '\u{30D}', '\u{30E}', '\u{310}', '\u{312}', '\u{33D}', '\u{33E}', '\u{33F}',
    '\u{346}', '\u{34A}', '\u{34B}', '\u{34C}', '\u{350}', '\u{351}', '\u{352}', '\u{357}',
    '\u{35B}', '\u{363}', '\u{364}', '\u{365}', '\u{366}', '\u{367}', '\u{368}', '\u{369}',
    '\u{36A}', '\u{36B}', '\u{36C}', '\u{36D}', '\u{36E}', '\u{36F}',
];
pub const MAX_ROWS: u16 = DIACRITICS.len() as u16;
/// The token of a span of placeholders is this and the image's number.
const TOKEN_PREFIX: &str = "image:";
/// The largest number of an image: the 24 bits of the colour that names it.
const LAST_ID: u32 = 0x00ff_ffff;
/// Largest file read for showing.
const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// The size of one character cell, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub width: u16,
    pub height: u16,
}

impl Default for Cell {
    fn default() -> Cell {
        Cell {
            width: 8,
            height: 16,
        }
    }
}

/// Whether the terminal that the environment describes draws placeholders.
/// `MOTE_IMAGES` settles it: `kitty` or `off`. A multiplexer in between drops
/// the picture, and terminals with only other image protocols are left out.
pub fn supported(env: impl Fn(&str) -> Option<String>) -> bool {
    match env("MOTE_IMAGES").as_deref() {
        Some("off") => return false,
        Some("kitty") => return true,
        _ => {}
    }
    let term = env("TERM").unwrap_or_default();
    if env("TMUX").is_some() || term.starts_with("screen") || term.starts_with("tmux") {
        return false;
    }
    let program = env("TERM_PROGRAM").unwrap_or_default();
    matches!(program.as_str(), "rex" | "ghostty")
        || matches!(term.as_str(), "xterm-kitty" | "xterm-ghostty")
        || env("KITTY_WINDOW_ID").is_some()
}

/// The cell size the terminal reports, or a usual one.
pub fn cell_size() -> Cell {
    match crossterm::terminal::window_size() {
        Ok(size) if size.width >= size.columns && size.height >= size.rows => {
            match (
                size.width.checked_div(size.columns),
                size.height.checked_div(size.rows),
            ) {
                (Some(width), Some(height)) => Cell { width, height },
                _ => Cell::default(),
            }
        }
        _ => Cell::default(),
    }
}

/// An image laid out in cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    id: u32,
    columns: u16,
    rows: u16,
}

impl Placed {
    /// The token that gives a span of [`Placed::row`] its image.
    pub fn token(&self) -> String {
        format!("{TOKEN_PREFIX}{:06x}", self.id)
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    /// The text of one row. The first cell says where it is, and the terminal
    /// counts on from it.
    pub fn row(&self, row: u16) -> String {
        let mut text = String::new();
        text.push(PLACEHOLDER);
        text.push(DIACRITICS[usize::from(row.min(MAX_ROWS - 1))]);
        text.push(DIACRITICS[0]);
        text.extend(std::iter::repeat_n(
            PLACEHOLDER,
            usize::from(self.columns.saturating_sub(1)),
        ));
        text
    }
}

/// The colour that names the image of a placeholder span, which no theme and no
/// colour adaptation may change.
pub fn color_of(token: &str) -> Option<(u8, u8, u8)> {
    let id = u32::from_str_radix(token.strip_prefix(TOKEN_PREFIX)?, 16).ok()?;
    let [_, r, g, b] = id.to_be_bytes();
    Some((r, g, b))
}

type Key = (PathBuf, u64, Option<SystemTime>, u16, u16, u16, u16);

/// What was placed so far. It is content, so every session of the process can
/// share it.
#[derive(Default)]
struct Images {
    placed: HashMap<Key, Placed>,
    /// What each number stands for. A number never moves to another picture
    /// while the process runs, because rows that show it may be anywhere in
    /// scrollback.
    transfers: HashMap<u32, Transfer>,
}

struct Transfer {
    /// The SHA-256 of the picture and its size, which tells apart two
    /// pictures that would take the same number.
    digest: [u8; 32],
    /// The bytes that give the terminal the picture.
    command: Arc<[u8]>,
}

impl Images {
    /// The number of the picture with this digest, whose `command` is kept
    /// the first time. It starts from the content, so that another run in the
    /// same terminal gives old scrollback no other picture. A number that
    /// another picture holds is passed over for the next free one.
    fn number(
        &mut self,
        digest: [u8; 32],
        command: impl FnOnce(u32) -> Vec<u8>,
    ) -> anyhow::Result<u32> {
        let preferred = u32::from_be_bytes([0, digest[0], digest[1], digest[2]]).max(1);
        let id = std::iter::successors(Some(preferred), |id| Some(id % LAST_ID + 1))
            .take(LAST_ID as usize)
            .find(|id| {
                let held = self.transfers.get(id);
                held.is_none_or(|held| held.digest == digest)
            })
            .context("no image number is free")?;
        self.transfers.entry(id).or_insert_with(|| Transfer {
            digest,
            command: command(id).into(),
        });
        Ok(id)
    }
}

fn images() -> std::sync::MutexGuard<'static, Images> {
    static IMAGES: OnceLock<Mutex<Images>> = OnceLock::new();
    let images = IMAGES.get_or_init(Mutex::default);
    images.lock().unwrap_or_else(|held| held.into_inner())
}

/// What to write so that the terminal can draw the placeholders of `id`.
pub fn transfer(id: u32) -> Option<Arc<[u8]>> {
    images()
        .transfers
        .get(&id)
        .map(|held| Arc::clone(&held.command))
}

/// A placed picture with a chosen digest, so that a test can make two of them
/// want the same number. `png` stands for the picture.
#[cfg(test)]
pub(crate) fn placed_with_digest(digest: [u8; 32], png: &[u8]) -> Placed {
    let (columns, rows) = (1, 1);
    let id = images().number(digest, |id| command(id, columns, rows, png));
    Placed {
        id: id.expect("a number is free"),
        columns,
        rows,
    }
}

/// Cells for an image of `width` by `height` pixels, within `columns` and
/// `rows`, keeping its shape and never larger than it is.
fn fit(width: u32, height: u32, cell: Cell, columns: u16, rows: u16) -> (u16, u16) {
    let columns = columns.max(1);
    let rows = rows.clamp(1, MAX_ROWS);
    let cell = (f64::from(cell.width.max(1)), f64::from(cell.height.max(1)));
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (f64::from(columns) * cell.0 / width)
        .min(f64::from(rows) * cell.1 / height)
        .min(1.0);
    let cells =
        |pixels: f64, size: f64, most: u16| ((pixels * scale / size).ceil() as u16).clamp(1, most);
    (cells(width, cell.0, columns), cells(height, cell.1, rows))
}

/// The bytes of a Kitty "transmit and make a virtual placement" command.
fn command(id: u32, columns: u16, rows: u16, png: &[u8]) -> Vec<u8> {
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let mut out = Vec::with_capacity(data.len() + data.len() / 256 + 64);
    let mut chunks = data.as_bytes().chunks(4096).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        out.extend_from_slice(b"\x1b_G");
        if first {
            let keys = format!("a=T,U=1,f=100,q=2,i={id},c={columns},r={rows},");
            out.extend_from_slice(keys.as_bytes());
            first = false;
        }
        let more = u8::from(chunks.peek().is_some());
        out.extend_from_slice(format!("m={more};").as_bytes());
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

/// Lay out the image file at `path` in at most `columns` by `rows` cells.
pub fn place(path: &Path, cell: Cell, columns: u16, rows: u16) -> anyhow::Result<Placed> {
    let file = std::fs::File::open(path)?;
    let found = file.metadata()?;
    anyhow::ensure!(found.is_file(), "not a file");
    anyhow::ensure!(found.len() <= MAX_FILE_BYTES, "too large to show");
    let key = (
        path.to_path_buf(),
        found.len(),
        found.modified().ok(),
        cell.width,
        cell.height,
        columns,
        rows,
    );
    if let Some(placed) = images().placed.get(&key) {
        return Ok(placed.clone());
    }
    let mut source = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut source)?;
    // This checks the format and size, and turns a photo the right way up.
    let (prepared, pixels) = crate::images::prepare_with_pixels(source)?;
    let mut decoded = match pixels {
        Some(pixels) => pixels,
        None => {
            let data = prepared.image.data.unwrap_or_default();
            image::load_from_memory(&data)
                .map_err(|error| anyhow::anyhow!("cannot be read: {error}"))?
        }
    };
    let (columns, rows) = fit(decoded.width(), decoded.height(), cell, columns, rows);
    // Twice the cells' size stays sharp on a dense screen.
    let most = |cells: u16, size: u16| u32::from(cells) * u32::from(size) * 2;
    let (width, height) = (most(columns, cell.width), most(rows, cell.height));
    if decoded.width() > width || decoded.height() > height {
        decoded = decoded.resize(width, height, FilterType::Triangle);
    }
    let mut png = Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|error| anyhow::anyhow!("cannot be encoded: {error}"))?;
    let png = png.into_inner();
    let mut hash = Sha256::new();
    hash.update(&png);
    hash.update(columns.to_be_bytes());
    hash.update(rows.to_be_bytes());
    let mut images = images();
    let id = images.number(hash.finalize().into(), |id| {
        command(id, columns, rows, &png)
    })?;
    let placed = Placed { id, columns, rows };
    images.placed.insert(key, placed.clone());
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(set: &[(&str, &str)]) -> bool {
        supported(|name| {
            let found = set.iter().find(|(known, _)| *known == name);
            found.map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn only_terminals_that_draw_placeholders_get_images() {
        assert!(env(&[("TERM_PROGRAM", "rex")]));
        assert!(env(&[("TERM", "xterm-kitty")]));
        assert!(!env(&[("TERM", "xterm-256color")]));
        assert!(!env(&[("TERM_PROGRAM", "iTerm.app")]));
        assert!(!env(&[("TERM_PROGRAM", "rex"), ("TMUX", "/tmp/s,1,0")]));
        assert!(!env(&[("TERM_PROGRAM", "rex"), ("MOTE_IMAGES", "off")]));
        assert!(env(&[("MOTE_IMAGES", "kitty")]));
    }

    #[test]
    fn an_image_keeps_its_shape_and_is_not_scaled_up() {
        let cell = Cell::default();
        assert_eq!(fit(240, 128, cell, 60, 12), (30, 8));
        assert_eq!(fit(1600, 800, cell, 60, 30), (60, 15));
        assert_eq!(fit(800, 1600, cell, 60, 10), (10, 10));
        assert_eq!(fit(1, 1, cell, 60, 12), (1, 1));
    }

    #[test]
    fn pictures_that_would_share_a_number_each_keep_their_own() {
        // Pictures whose digests start alike, which would all take `first`.
        let digest = |first: u8, last: u8| {
            let mut digest = [first; 32];
            digest[31] = last;
            digest
        };
        let mut images = Images::default();
        let mut number = |first, last| {
            let id = images.number(digest(first, last), |_| vec![first, last]);
            let id = id.unwrap();
            (id, images.transfers[&id].command.to_vec())
        };
        // The highest number is followed by the lowest.
        assert_eq!(number(0xff, 1), (LAST_ID, vec![0xff, 1]));
        assert_eq!(number(0xff, 2), (1, vec![0xff, 2]));
        // 0 is no number, and the 1 it would become is taken by now.
        assert_eq!(number(0, 3), (2, vec![0, 3]));
        // A picture seen again keeps its number and its transfer.
        assert_eq!(number(0xff, 1), (LAST_ID, vec![0xff, 1]));
        assert_eq!(number(0xff, 2), (1, vec![0xff, 2]));
        assert_eq!(number(0, 3), (2, vec![0, 3]));
        assert_eq!(images.transfers.len(), 3);
    }

    #[test]
    fn a_placed_image_is_rows_of_placeholders_and_one_command() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("dot.png");
        image::RgbImage::from_pixel(32, 32, image::Rgb([255, 0, 0]))
            .save(&path)
            .unwrap();
        let placed = place(&path, Cell::default(), 60, 12).unwrap();
        assert_eq!(placed.rows(), 2);
        assert_eq!(
            placed.row(1),
            "\u{10EEEE}\u{30D}\u{305}\u{10EEEE}\u{10EEEE}\u{10EEEE}"
        );
        let (r, g, b) = color_of(&placed.token()).unwrap();
        let id = u32::from_be_bytes([0, r, g, b]);
        let sent = transfer(id).expect("the command is kept");
        let sent = String::from_utf8_lossy(&sent);
        assert!(sent.starts_with(&format!("\x1b_Ga=T,U=1,f=100,q=2,i={id},c=4,r=2,m=0;")));
        assert!(sent.ends_with("\x1b\\"));
        assert_eq!(color_of("text.primary"), None);
        assert!(place(folder.path(), Cell::default(), 60, 12).is_err());
    }
}
