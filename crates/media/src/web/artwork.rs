//! Bounded album artwork preparation outside the render and audio-pump threads.

use super::SharedBudget;
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Cursor, Read},
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use wallpaperengine_resources::Reservation;

const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const WORK_BYTES: usize = 64 * 1024 * 1024;
const OUTPUT_BYTES: usize = 256 * 1024;
pub(super) const MAX_URL_BYTES: usize = 4096;

pub(super) struct Thumbnail {
    value: Value,
    _reservation: Option<Reservation>,
}
pub(super) fn empty_notification() -> Value {
    Thumbnail::empty().value
}
impl Thumbnail {
    fn empty() -> Self {
        Self {
            value: json!({"thumbnail":"", "primaryColor":"#000000", "secondaryColor":"#000000", "tertiaryColor":"#000000", "textColor":"#ffffff", "highContrastColor":"#ffffff"}),
            _reservation: None,
        }
    }
}

struct Job {
    generation: u64,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<io::Result<Thumbnail>>,
}

/// One job and one prepared image per Web owner. A new request invalidates old work.
pub(super) struct Artwork {
    budget: SharedBudget,
    desired: u64,
    completed: u64,
    url: String,
    job: Option<Job>,
    current: Thumbnail,
    pending: bool,
    retry_at: Option<Instant>,
}
impl Artwork {
    pub fn new(budget: SharedBudget) -> Self {
        Self {
            budget,
            desired: 0,
            completed: 0,
            url: String::new(),
            job: None,
            current: Thumbnail::empty(),
            pending: false,
            retry_at: None,
        }
    }
    pub fn update(&mut self, generation: u64, url: Option<String>) {
        if let Some(url) = url {
            self.cancel();
            self.desired = generation;
            self.url = url;
            self.current = Thumbnail::empty();
            self.pending = true;
            self.retry_at = None;
        }
        if self
            .job
            .as_ref()
            .is_some_and(|job| job.worker.is_finished())
        {
            let job = self.job.take().unwrap();
            let generation = job.generation;
            match job.worker.join() {
                Ok(Ok(thumbnail)) if generation == self.desired => {
                    self.current = thumbnail;
                    self.pending = true;
                    self.completed = generation;
                }
                Ok(Err(error)) if generation == self.desired => {
                    if error.kind() == io::ErrorKind::WouldBlock {
                        self.retry_at = Some(Instant::now() + Duration::from_secs(1));
                    } else {
                        crate::log_diagnostic(format_args!("Web album artwork: {error}"));
                        self.completed = generation;
                    }
                }
                Err(_) if generation == self.desired => {
                    self.completed = generation;
                    crate::log_diagnostic(format_args!("Web album artwork worker failed"));
                }
                _ => {}
            }
        }
        if self.job.is_some()
            || self.completed == self.desired
            || self.retry_at.is_some_and(|at| Instant::now() < at)
        {
            return;
        }
        if self.url.is_empty() {
            self.completed = self.desired;
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let url = self.url.clone();
        let budget = self.budget.clone();
        match thread::Builder::new()
            .name("web-artwork".into())
            .spawn(move || load(&url, &worker_cancel, &budget))
        {
            Ok(worker) => {
                self.job = Some(Job {
                    generation: self.desired,
                    cancel,
                    worker,
                })
            }
            Err(error) => {
                crate::log_diagnostic(format_args!("Web album artwork: {error}"));
                self.completed = self.desired;
            }
        }
    }
    pub fn notification(&self) -> Option<Value> {
        self.pending
            .then(|| json!({"media":{"thumbnail":self.current.value}}))
    }
    pub fn retry_after(&self) -> Option<Duration> {
        if self.job.is_some() {
            Some(Duration::from_millis(2))
        } else if self.completed != self.desired {
            self.retry_at
                .map(|retry| retry.saturating_duration_since(Instant::now()))
        } else {
            None
        }
    }
    pub fn submitted(&mut self) {
        self.pending = false;
    }
    pub fn cancel(&self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
    }
    /// Called only on the playback owner thread after it requests session shutdown.
    pub fn finish(&mut self) -> bool {
        self.cancel();
        self.job.take().is_none_or(|job| job.worker.join().is_ok())
    }
}
impl Drop for Artwork {
    fn drop(&mut self) {
        self.finish();
    }
}

fn checkpoint(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "artwork request cancelled",
        ))
    } else {
        Ok(())
    }
}
fn bounded_read(mut input: impl Read, cancel: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        checkpoint(cancel)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len() + count > MAX_SOURCE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "album artwork exceeds 4 MiB",
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}
fn load(raw: &str, cancel: &AtomicBool, budget: &SharedBudget) -> io::Result<Thumbnail> {
    checkpoint(cancel)?;
    if raw.len() > MAX_URL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "artwork URL exceeds 4096 bytes",
        ));
    }
    let _source = budget
        .reserve_artwork(MAX_SOURCE_BYTES)
        .map_err(|error| io::Error::new(io::ErrorKind::WouldBlock, error))?;
    let mut url = url::Url::parse(raw).map_err(io::Error::other)?;
    url.set_fragment(None);
    let bytes = match url.scheme() {
        "file" => {
            let path = url.to_file_path().map_err(|()| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid local artwork URL")
            })?;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(path)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "album artwork must be a regular file",
                ));
            }
            bounded_read(file, cancel)?
        }
        "http" | "https" => {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(3)))
                .max_redirects(3)
                .build()
                .into();
            let response = agent.get(url.as_str()).call().map_err(io::Error::other)?;
            bounded_read(response.into_body().into_reader(), cancel)?
        }
        "data" => {
            let (header, data) = url.as_str().split_once(',').ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid image data URL")
            })?;
            if !header.starts_with("data:image/") || !header.ends_with(";base64") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsupported artwork data URL",
                ));
            }
            STANDARD.decode(data).map_err(io::Error::other)?
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported artwork URL scheme",
            ));
        }
    };
    checkpoint(cancel)?;
    decode(&bytes, budget)
}
fn decode(bytes: &[u8], budget: &SharedBudget) -> io::Result<Thumbnail> {
    let _work = budget
        .reserve_artwork(WORK_BYTES)
        .map_err(|error| io::Error::new(io::ErrorKind::WouldBlock, error))?;
    let reservation = budget
        .reserve_artwork(OUTPUT_BYTES)
        .map_err(|error| io::Error::new(io::ErrorKind::WouldBlock, error))?;
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif)
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported album artwork image format",
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(io::Error::other)?;
    let image = decoded
        .thumbnail(decoded.width().min(64), decoded.height().min(64))
        .to_rgba8();
    let colors = palette(&image);
    let high_contrast = if luminance(colors[0]) > 0.179 {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    };
    let text = [colors[1], colors[2]]
        .into_iter()
        .find(|color| contrast(colors[0], *color) >= 4.5)
        .unwrap_or(high_contrast);
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(io::Error::other)?;
    let css = |color: [u8; 3]| format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]);
    Ok(Thumbnail {
        value: json!({
            "thumbnail": format!("data:image/png;base64,{}",STANDARD.encode(png.into_inner())),
            "primaryColor":css(colors[0]), "secondaryColor":css(colors[1]), "tertiaryColor":css(colors[2]),
            "textColor":css(text), "highContrastColor":css(high_contrast),
        }),
        _reservation: Some(reservation),
    })
}
fn palette(image: &image::RgbaImage) -> [[u8; 3]; 3] {
    let mut histogram: BTreeMap<u16, (u64, [u64; 3])> = BTreeMap::new();
    for pixel in image.pixels().filter(|pixel| pixel[3] > 0) {
        let key = (u16::from(pixel[0] >> 4) << 8)
            | (u16::from(pixel[1] >> 4) << 4)
            | u16::from(pixel[2] >> 4);
        let (weight, sum) = histogram.entry(key).or_default();
        let alpha = u64::from(pixel[3]);
        *weight += alpha;
        for (sum, value) in sum.iter_mut().zip(pixel.0) {
            *sum += u64::from(value) * alpha;
        }
    }
    let mut colors: Vec<_> = histogram
        .into_values()
        .map(|(weight, sum)| (weight, sum.map(|value| (value / weight) as u8)))
        .collect();
    colors.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let primary = colors.first().map_or([0, 0, 0], |entry| entry.1);
    let secondary = colors
        .iter()
        .map(|entry| entry.1)
        .find(|color| distance(primary, *color) >= 4096)
        .unwrap_or(primary);
    let tertiary = colors
        .iter()
        .map(|entry| entry.1)
        .find(|color| distance(primary, *color) >= 4096 && distance(secondary, *color) >= 4096)
        .unwrap_or(secondary);
    [primary, secondary, tertiary]
}
fn distance(a: [u8; 3], b: [u8; 3]) -> i32 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| (i32::from(a) - i32::from(b)).pow(2))
        .sum()
}
fn luminance(color: [u8; 3]) -> f64 {
    let channels = color.map(|value| {
        let channel = f64::from(value) / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    });
    channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722
}
fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::io::Cursor;

    fn red_png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn thumbnail_is_a_png_data_uri_with_extracted_css_colors_and_readable_text() {
        let budget = super::super::SharedBudget::default();
        let thumbnail = decode(&red_png(), &budget).unwrap();
        let uri = thumbnail.value["thumbnail"].as_str().unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(uri.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (2, 2));
        assert_eq!(thumbnail.value["primaryColor"], "#ff0000");
        assert_eq!(thumbnail.value["textColor"], "#000000");
        assert_eq!(thumbnail.value["highContrastColor"], "#000000");
        assert!(budget.cpu_used() > 0);
        drop(thumbnail);
        assert_eq!(budget.cpu_used(), 0);
    }

    #[test]
    fn decoding_obeys_budget_and_image_dimensions() {
        let budget = super::super::SharedBudget::with_cpu_budget(
            wallpaperengine_resources::Budget::new(1).unwrap(),
            1,
            std::num::NonZeroUsize::new(1).unwrap(),
        );
        assert!(decode(&red_png(), &budget).is_err());
        let image = image::RgbaImage::new(2049, 1);
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        assert!(decode(bytes.get_ref(), &super::super::SharedBudget::default()).is_err());
    }
    #[test]
    fn file_urls_decode_percent_escaped_paths_and_release_the_work_budget() {
        let directory = std::env::temp_dir().join(format!("lwe-artwork-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("album cover.png");
        std::fs::write(&path, red_png()).unwrap();
        let url = url::Url::from_file_path(&path).unwrap();
        let budget = super::super::SharedBudget::default();
        let thumbnail = load(url.as_str(), &AtomicBool::new(false), &budget).unwrap();
        assert_eq!(thumbnail.value["primaryColor"], "#ff0000");
        assert_eq!(budget.cpu_used(), OUTPUT_BYTES);
        drop(thumbnail);
        assert_eq!(budget.cpu_used(), 0);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn http_artwork_uses_the_bounded_image_loader() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = [0; 4096];
            let count = stream.read(&mut request).unwrap();
            assert!(
                std::str::from_utf8(&request[..count])
                    .unwrap()
                    .starts_with("GET /cover.png ")
            );
            let png = red_png();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png.len()
            )
            .unwrap();
            stream.write_all(&png).unwrap();
        });
        let thumbnail = load(
            &format!("http://{address}/cover.png#ignored"),
            &AtomicBool::new(false),
            &super::super::SharedBudget::default(),
        )
        .unwrap();
        assert_eq!(thumbnail.value["primaryColor"], "#ff0000");
        worker.join().unwrap();
        assert!(
            bounded_read(
                Cursor::new(vec![0; MAX_SOURCE_BYTES + 1]),
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert!(
            load(
                "file:///unused",
                &AtomicBool::new(true),
                &super::super::SharedBudget::default()
            )
            .is_err()
        );
    }
}
