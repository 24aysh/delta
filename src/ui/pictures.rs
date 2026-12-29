//! Small pictures: the file icons of icon themes and the logos of extensions.
//!
//! A worker thread reads, draws and scales them, and ends itself when it has nothing to do. All
//! file icons share one texture; a logo gets a texture of the size at which it is shown.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Cursor, Read as _};
use std::panic::catch_unwind;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use egui::epaint::Mesh;
use egui::layers::{PaintList, ShapeIdx};
use egui::{
    Color32, ColorImage, Context, LayerId, Painter, Pos2, Rect, Shape, TextureHandle, TextureId,
    TextureOptions, ViewportId, pos2, vec2,
};
use image::imageops::{self, FilterType};
use resvg::usvg::roxmltree::{Document, Node, NodeId, ParsingOptions};
use resvg::{tiny_skia, usvg};

/// Side of a file icon in points. Other sizes are possible, but stretched.
const ICON_SIZE: f32 = 16.0;
/// The atlas of the icons has a fixed width and gets more rows as needed.
const COLUMNS: usize = 16;
const FIRST_ROWS: usize = 4;
const MAX_ROWS: usize = 32;

/// While there is more to do, finished pictures are shown in steps of this length.
const STEP: Duration = Duration::from_millis(16);
const WORKER_IDLE: Duration = Duration::from_secs(1);
/// A picture that takes longer is given up. The limits below should keep it well under this.
const MAX_TIME: Duration = Duration::from_secs(3);
/// So many workers may be left behind with such pictures: a thread cannot be stopped.
const MAX_LOST_WORKERS: usize = 2;

const MAX_FILE: usize = 1 << 20;
const MAX_DECODED_SIDE: u32 = 4096;
/// In physical pixels. A larger place is not filled.
const MAX_SHOWN_SIDE: f32 = 256.0;
/// In smaller places even a good picture may have nothing to see.
const MIN_SHOWN_SIDE: f32 = 8.0;
const MAX_PICTURES: usize = 200;
/// For the files and textures of all pictures together.
const MAX_PICTURE_BYTES: usize = 16 << 20;

/// See [`Svg`].
const MAX_WEIGHT: usize = 30_000;
const MAX_NESTING: usize = 64;
/// Units of work by the number of names in a selector such as `.a g path`, times 1000. Each name
/// before the last one is looked for in all elements around.
const SELECTOR_WORK: [usize; 4] = [3, 64, 2_000, 40_000];
/// Each selector of a rule gets a copy of its declarations.
const MAX_COPIED_CSS: usize = 1 << 20;
/// Number of `&` times the length of the document type, see [`has_large_entities`].
const MAX_ENTITIES: usize = 1 << 16;

#[derive(Default)]
pub struct Pictures {
    worker: Arc<Worker>,
    lost_workers: Vec<Weak<Worker>>,
    icons: HashMap<Arc<Path>, Icon>,
    atlas: Option<Atlas>,
    batch: Option<Batch>,
    pictures: HashMap<Arc<str>, Picture>,
    egui_pass: Option<(ViewportId, u64)>,
    /// Counts the passes, to know what was painted lately.
    pass: u64,
    last_ticket: u64,
}

enum Icon {
    /// Has its slot already, so that there is a place for the result.
    Waiting {
        ticket: u64,
        slot: usize,
    },
    Ready {
        slot: usize,
        used: u64,
    },
    Broken,
}

struct Picture {
    /// The file, for the case that another size is needed. `None` if it cannot be shown.
    bytes: Option<Arc<[u8]>>,
    scaled: Vec<Scaled>,
    inserted: u64,
    used: u64,
}

struct Scaled {
    size: [usize; 2],
    ticket: u64,
    texture: Option<TextureHandle>,
    used: u64,
}

impl Picture {
    fn memory(&self) -> usize {
        let textures: usize = self.scaled.iter().map(|s| s.size[0] * s.size[1] * 4).sum();
        self.bytes.as_ref().map_or(0, |b| b.len()) + textures
    }
}

impl Pictures {
    /// Paints an icon file at `rect`. Returns false if it cannot be shown, so that the caller
    /// paints something else. For the frame or two until a new file is read, the place stays empty
    /// and the result is true: another icon for such a short time would only flicker.
    ///
    /// The background of a row has to be painted before its icon.
    pub fn icon(&mut self, painter: &Painter, path: &Arc<Path>, rect: Rect) -> bool {
        let ctx = painter.ctx();
        self.begin(ctx);
        let ppp = painter.pixels_per_point();
        let side = physical(ICON_SIZE, ppp).min(96);
        if self.atlas.as_ref().is_some_and(|atlas| atlas.side != side) {
            self.clear_icons();
        }
        match (self.icons.get_mut(path), &self.atlas) {
            (Some(Icon::Ready { slot, used }), Some(atlas)) => {
                *used = self.pass;
                let shown = physical(rect.size().min_elem(), ppp);
                let rect = whole_pixels(rect.center(), [shown, shown], ppp);
                Batch::paint(
                    &mut self.batch,
                    painter,
                    atlas.texture.id(),
                    rect,
                    atlas.uv(*slot),
                );
                true
            }
            (Some(Icon::Broken), _) => false,
            (Some(_), _) => {
                self.worker.wait(ctx);
                !self.worker.lock().is_stuck()
            }
            (None, _) => {
                let Some(slot) = self.free_slot(ctx, side) else {
                    return false;
                };
                let ticket = self.next_ticket();
                self.icons
                    .insert(path.clone(), Icon::Waiting { ticket, slot });
                let source = Source::Icon(path.clone());
                self.worker.submit(
                    ctx,
                    Job {
                        ticket,
                        source,
                        size: [side, side],
                    },
                );
                true
            }
        }
    }

    /// Hands over the file of the picture that belongs to `key`.
    pub fn insert(&mut self, key: &str, bytes: Vec<u8>) {
        let inserted = self.next_ticket();
        let picture = Picture {
            bytes: (bytes.len() <= MAX_FILE).then(|| bytes.into()),
            scaled: Vec::new(),
            inserted,
            used: self.pass,
        };
        self.pictures.insert(key.into(), picture);
        self.forget_old_pictures();
    }

    /// Whether a picture was inserted and not forgotten since, even if it cannot be shown.
    pub fn has(&self, key: &str) -> bool {
        self.pictures.contains_key(key)
    }

    /// Paints an inserted picture, as large as it fits into `rect`. Returns false while it is not
    /// ready and when it cannot be shown.
    pub fn picture(&mut self, painter: &Painter, key: &str, rect: Rect) -> bool {
        let ctx = painter.ctx();
        self.begin(ctx);
        let ppp = painter.pixels_per_point();
        if !rect.is_finite() || rect.size().min_elem() * ppp < MIN_SHOWN_SIDE {
            return false;
        }
        let size = [rect.width(), rect.height()].map(|side| physical(side, ppp));
        let Some(picture) = self.pictures.get_mut(key) else {
            return false;
        };
        picture.used = self.pass;
        match picture.scaled.iter_mut().find(|s| s.size == size) {
            Some(scaled) => {
                scaled.used = self.pass;
                if scaled.texture.is_none() {
                    self.worker.wait(ctx);
                }
            }
            None => self.request_picture(ctx, key, size),
        }
        // Until a new size is ready, another one is stretched.
        let Some(Picture { scaled, .. }) = self.pictures.get(key) else {
            return false;
        };
        let exact = scaled.iter().filter(|s| s.size == size);
        let shown = exact.chain(scaled).find_map(|s| s.texture.as_ref());
        let Some(texture) = shown else { return false };
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        painter.image(
            texture.id(),
            whole_pixels(rect.center(), size, ppp),
            uv,
            Color32::WHITE,
        );
        true
    }

    /// Forgets all icons, for example because there is another icon theme.
    pub fn clear_icons(&mut self) {
        self.icons = HashMap::new();
        self.atlas = None;
        self.batch = None;
        self.worker.forget(Source::is_icon);
    }

    fn begin(&mut self, ctx: &Context) {
        let current = Some((ctx.viewport_id(), ctx.cumulative_pass_nr()));
        if self.egui_pass == current {
            return;
        }
        self.egui_pass = current;
        self.pass += 1;
        self.batch = None;
        // Before the results, which may need the new rows, and before anything is painted, which
        // would show other parts of a larger atlas.
        if let Some(atlas) = &mut self.atlas {
            atlas.enlarge();
        }
        self.leave_stuck_worker(ctx);
        let done = std::mem::take(&mut self.worker.lock().done);
        for Done { job, image } in done {
            match job.source {
                Source::Icon(path) => self.finish_icon(&path, job.ticket, image),
                Source::Picture(key, _) => self.finish_picture(ctx, &key, job.ticket, image),
            }
        }
    }

    /// Starts another worker for the waiting jobs if a picture takes too long.
    fn leave_stuck_worker(&mut self, ctx: &Context) {
        let mut queue = self.worker.lock();
        if !queue.is_stuck() {
            return;
        }
        self.lost_workers.retain(|w| w.strong_count() > 0);
        if self.lost_workers.len() >= MAX_LOST_WORKERS {
            return;
        }
        let mut rest = Queue {
            jobs: std::mem::take(&mut queue.jobs),
            done: std::mem::take(&mut queue.done),
            repaint: Some(ctx.clone()),
            ..Default::default()
        };
        let slow = queue.current.take().map(|(_, job)| job);
        rest.done.extend(slow.map(|job| Done { job, image: None }));
        drop(queue);
        let worker = Arc::new(Worker {
            queue: Mutex::new(rest),
            ..Default::default()
        });
        if !worker.lock().jobs.is_empty() {
            worker.start(&mut worker.lock());
        }
        let lost = std::mem::replace(&mut self.worker, worker);
        self.lost_workers.push(Arc::downgrade(&lost));
    }

    fn next_ticket(&mut self) -> u64 {
        self.last_ticket += 1;
        self.last_ticket
    }

    fn free_slot(&mut self, ctx: &Context, side: usize) -> Option<usize> {
        let atlas = self.atlas.get_or_insert_with(|| Atlas::new(ctx, side));
        if atlas.free.is_empty() && atlas.rows < MAX_ROWS {
            atlas.add_rows();
        }
        if let Some(slot) = atlas.free.pop() {
            return Some(slot);
        }
        let unused = self.icons.iter().filter_map(|(path, icon)| match icon {
            Icon::Ready { slot, used } if used + 1 < self.pass => Some((*used, *slot, path)),
            _ => None,
        });
        let (_, slot, path) = unused.min_by_key(|(used, slot, _)| (*used, *slot))?;
        let path = path.clone();
        self.icons.remove(&path);
        Some(slot)
    }

    fn finish_icon(&mut self, path: &Arc<Path>, ticket: u64, image: Option<ColorImage>) {
        let (Some(icon), Some(atlas)) = (self.icons.get_mut(path), &mut self.atlas) else {
            return;
        };
        let Icon::Waiting {
            ticket: expected,
            slot,
        } = *icon
        else {
            return;
        };
        if expected != ticket {
            return;
        }
        *icon = if let Some(image) = image {
            atlas.put(slot, image);
            Icon::Ready {
                slot,
                used: self.pass,
            }
        } else {
            atlas.free.push(slot);
            Icon::Broken
        };
    }

    fn request_picture(&mut self, ctx: &Context, key: &str, size: [usize; 2]) {
        let ticket = self.next_ticket();
        let Some(picture) = self.pictures.get_mut(key) else {
            return;
        };
        let Some(bytes) = &picture.bytes else { return };
        let source = Source::Picture(key.into(), bytes.clone());
        self.worker.submit(
            ctx,
            Job {
                ticket,
                source,
                size,
            },
        );
        picture.scaled.retain(|s| s.used + 1 >= self.pass);
        picture.scaled.push(Scaled {
            size,
            ticket,
            texture: None,
            used: self.pass,
        });
        self.forget_old_pictures();
    }

    fn finish_picture(&mut self, ctx: &Context, key: &str, ticket: u64, image: Option<ColorImage>) {
        let Some(picture) = self.pictures.get_mut(key) else {
            return;
        };
        let Some(scaled) = picture.scaled.iter_mut().find(|s| s.ticket == ticket) else {
            return;
        };
        if let Some(image) = image {
            scaled.texture = Some(ctx.load_texture("picture", image, TextureOptions::LINEAR));
        } else {
            picture.bytes = None;
            picture.scaled = Vec::new();
        }
    }

    /// Keeps the pictures within their limits, without those that are visible.
    fn forget_old_pictures(&mut self) {
        loop {
            let memory: usize = self.pictures.values().map(Picture::memory).sum();
            if memory <= MAX_PICTURE_BYTES && self.pictures.len() <= MAX_PICTURES {
                return;
            }
            let hidden = self.pictures.iter().filter(|(_, picture)| {
                let visible = !picture.scaled.is_empty() && picture.used + 1 >= self.pass;
                !visible && picture.inserted != self.last_ticket
            });
            let oldest = hidden.min_by_key(|(_, picture)| (picture.used, picture.inserted));
            let Some(key) = oldest.map(|(key, _)| key.clone()) else {
                return;
            };
            self.pictures.remove(&key);
        }
    }
}

fn physical(points: f32, pixels_per_point: f32) -> usize {
    (points * pixels_per_point)
        .round()
        .clamp(1.0, MAX_SHOWN_SIDE) as usize
}

/// A rect of so many physical pixels around `center` that begins at a whole pixel.
fn whole_pixels(center: Pos2, size: [usize; 2], pixels_per_point: f32) -> Rect {
    let size = vec2(size[0] as f32, size[1] as f32);
    let min = (center.to_vec2() * pixels_per_point - size / 2.0).round();
    Rect::from_min_size((min / pixels_per_point).to_pos2(), size / pixels_per_point)
}

/// The texture that all file icons share: slots of one size with an empty pixel between them.
struct Atlas {
    side: usize,
    /// The image and the texture get new rows at the beginning of the next pass.
    rows: usize,
    free: Vec<usize>,
    /// A copy of the texture, because a larger one has to be filled again.
    image: ColorImage,
    texture: TextureHandle,
}

impl Atlas {
    fn new(ctx: &Context, side: usize) -> Self {
        let image = ColorImage::filled([COLUMNS * (side + 1), 0], Color32::TRANSPARENT);
        let mut atlas = Self {
            side,
            rows: 0,
            free: Vec::new(),
            texture: ctx.load_texture("file icons", ColorImage::default(), TextureOptions::LINEAR),
            image,
        };
        atlas.add_rows();
        atlas.enlarge();
        atlas
    }

    fn add_rows(&mut self) {
        let rows = (self.rows * 2).max(FIRST_ROWS);
        self.free
            .extend((self.rows * COLUMNS..rows * COLUMNS).rev());
        self.rows = rows;
    }

    /// Makes the image and the texture as large as the rows need.
    fn enlarge(&mut self) {
        let [width, old_height] = self.image.size;
        let height = self.rows * (self.side + 1);
        if height == old_height {
            return;
        }
        let mut pixels = std::mem::take(&mut self.image.pixels);
        pixels.resize(width * height, Color32::TRANSPARENT);
        self.image = ColorImage::new([width, height], pixels);
        self.texture.set(self.image.clone(), TextureOptions::LINEAR);
    }

    fn position(&self, slot: usize) -> [usize; 2] {
        [slot % COLUMNS, slot / COLUMNS].map(|cell| cell * (self.side + 1))
    }

    fn put(&mut self, slot: usize, icon: ColorImage) {
        let [x, y] = self.position(slot);
        for (row, line) in icon.pixels.chunks_exact(self.side).enumerate() {
            let start = (y + row) * self.image.size[0] + x;
            self.image.pixels[start..start + self.side].copy_from_slice(line);
        }
        self.texture
            .set_partial([x, y], icon, TextureOptions::LINEAR);
    }

    fn uv(&self, slot: usize) -> Rect {
        let [x, y] = self.position(slot).map(|v| v as f32);
        let side = self.side as f32;
        let atlas = self.image.size.map(|v| v as f32);
        Rect::from_min_max(
            pos2(x / atlas[0], y / atlas[1]),
            pos2((x + side) / atlas[0], (y + side) / atlas[1]),
        )
    }
}

/// Icons that are painted together. In a list texts lie between the icons, and egui would need a
/// draw call for every icon and every text. So an icon joins the mesh of the ones before it, unless
/// something that was painted in between would cover it.
struct Batch {
    layer: LayerId,
    clip: Rect,
    mesh: ShapeIdx,
    /// Number of shapes that are part of `covered`, the area that was painted since.
    seen: usize,
    covered: Rect,
}

impl Batch {
    fn paint(
        batch: &mut Option<Self>,
        painter: &Painter,
        texture: TextureId,
        rect: Rect,
        uv: Rect,
    ) {
        let mut mesh = Mesh::with_texture(texture);
        mesh.add_rect_with_uv(rect, uv, Color32::WHITE);
        // The painter may have to fade it, so it is painted first and moved then.
        let icon = painter.add(mesh);
        let (layer, clip) = (painter.layer_id(), painter.clip_rect());
        painter.ctx().graphics_mut(|graphics| {
            let list = graphics.entry(layer);
            // An invisible painter adds an empty shape, which nothing can join.
            if !is_mesh(list, icon) {
                return;
            }
            let current = batch
                .as_mut()
                .filter(|b| b.layer == layer && b.clip == clip);
            if !current.is_some_and(|b| b.join(list, icon, rect)) {
                *batch = Some(Self {
                    layer,
                    clip,
                    mesh: icon,
                    seen: icon.0 + 1,
                    covered: Rect::NOTHING,
                });
            }
        });
    }

    fn join(&mut self, list: &mut PaintList, icon: ShapeIdx, rect: Rect) -> bool {
        // The shapes since the last icon are looked at one by one: they are parts of the same row.
        let mut hidden = self.covered.intersects(rect);
        for entry in list.all_entries().take(icon.0).skip(self.seen) {
            let bounds = entry.shape.visual_bounding_rect();
            // An empty shape keeps the place for a background that is painted later.
            hidden |= bounds.intersects(rect) || matches!(entry.shape, Shape::Noop);
            self.covered |= bounds;
        }
        self.seen = icon.0 + 1;
        if hidden || !is_mesh(list, self.mesh) {
            return false;
        }
        let mut moved = Shape::Noop;
        list.mutate_shape(icon, |entry| std::mem::swap(&mut entry.shape, &mut moved));
        list.mutate_shape(self.mesh, |entry| {
            if let (Shape::Mesh(all), Shape::Mesh(icon)) = (&mut entry.shape, &moved) {
                Arc::make_mut(all).append_ref(icon);
            }
        });
        true
    }
}

fn is_mesh(list: &PaintList, index: ShapeIdx) -> bool {
    let mut entries = list.all_entries();
    entries
        .nth(index.0)
        .is_some_and(|entry| matches!(entry.shape, Shape::Mesh(_)))
}

#[derive(Default)]
struct Worker {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    running: bool,
    /// What the worker does right now, and since when.
    current: Option<(Instant, Job)>,
    jobs: VecDeque<Job>,
    done: Vec<Done>,
    /// Something was painted without its picture and needs another frame.
    repaint: Option<Context>,
}

impl Queue {
    fn is_stuck(&self) -> bool {
        let current = self.current.as_ref();
        current.is_some_and(|(started, _)| started.elapsed() > MAX_TIME)
    }
}

#[derive(Clone)]
struct Job {
    ticket: u64,
    source: Source,
    size: [usize; 2],
}

#[derive(Clone)]
enum Source {
    Icon(Arc<Path>),
    Picture(Arc<str>, Arc<[u8]>),
}

impl Source {
    fn is_icon(&self) -> bool {
        matches!(self, Self::Icon(_))
    }
}

struct Done {
    job: Job,
    image: Option<ColorImage>,
}

impl Worker {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit(self: &Arc<Self>, ctx: &Context, job: Job) {
        let mut queue = self.lock();
        queue.jobs.push_back(job);
        queue.repaint = Some(ctx.clone());
        if !queue.running {
            self.start(&mut queue);
        }
        drop(queue);
        self.changed.notify_one();
        ctx.request_repaint_after(MAX_TIME);
    }

    fn start(self: &Arc<Self>, queue: &mut Queue) {
        let worker = self.clone();
        let thread = std::thread::Builder::new().name("pictures".into());
        queue.running = thread.spawn(move || worker.run()).is_ok();
    }

    /// Asks for another frame when more is finished.
    fn wait(&self, ctx: &Context) {
        let mut queue = self.lock();
        if queue.current.is_some() || !queue.jobs.is_empty() {
            queue.repaint = Some(ctx.clone());
            drop(queue);
            // To notice when it takes too long.
            ctx.request_repaint_after(MAX_TIME);
        } else {
            // It got ready since the beginning of this pass.
            drop(queue);
            ctx.request_repaint();
        }
    }

    fn run(&self) {
        let mut shown = Instant::now();
        let mut queue = self.lock();
        loop {
            // A large logo must not delay the icons that wait behind it.
            let next = queue
                .jobs
                .iter()
                .position(|job| job.source.is_icon())
                .unwrap_or(0);
            if let Some(job) = queue.jobs.remove(next) {
                queue.current = Some((Instant::now(), job.clone()));
                drop(queue);
                let image = job.run();
                queue = self.lock();
                if queue.current.take().is_none() {
                    // It took too long and another worker does the rest.
                    return;
                }
                queue.done.push(Done { job, image });
                if (queue.jobs.is_empty() || shown.elapsed() >= STEP)
                    && let Some(ctx) = queue.repaint.take()
                {
                    drop(queue);
                    ctx.request_repaint();
                    shown = Instant::now();
                    queue = self.lock();
                }
                continue;
            }
            let waited = self.changed.wait_timeout(queue, WORKER_IDLE);
            let (guard, timeout) = waited.unwrap_or_else(PoisonError::into_inner);
            queue = guard;
            shown = Instant::now();
            if timeout.timed_out() && queue.jobs.is_empty() {
                queue.running = false;
                return;
            }
        }
    }

    fn forget(&self, which: impl Fn(&Source) -> bool) {
        let mut queue = self.lock();
        queue.jobs.retain(|job| !which(&job.source));
        queue.done.retain(|done| !which(&done.job.source));
    }
}

impl Job {
    fn run(&self) -> Option<ColorImage> {
        match &self.source {
            Source::Icon(path) => decode(&read(path)?, self.size),
            // An SVG around an image that is not supported would leave an empty place.
            Source::Picture(_, bytes) => decode(bytes, self.size)
                .filter(|image| image.pixels.iter().any(|p| *p != Color32::TRANSPARENT)),
        }
    }
}

fn read(path: &Path) -> Option<Vec<u8>> {
    // Opening a pipe or a device could take forever.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut file = File::open(path).ok()?.take(MAX_FILE as u64 + 1);
    file.read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_FILE).then_some(bytes)
}

/// Draws a PNG or SVG file into the middle of an image of `size` physical pixels.
fn decode(bytes: &[u8], size: [usize; 2]) -> Option<ColorImage> {
    // Files come from anywhere, and a panic of a decoder should only cost the picture.
    catch_unwind(|| {
        if bytes.starts_with(b"\x89PNG") {
            decode_png(bytes, size)
        } else {
            draw_svg(std::str::from_utf8(bytes).ok()?, size)
        }
    })
    .ok()
    .flatten()
}

/// Factor that makes a picture of `width` x `height` fit into `size`.
fn fit(width: f32, height: f32, size: [usize; 2]) -> f32 {
    (size[0] as f32 / width).min(size[1] as f32 / height)
}

fn decode_png(bytes: &[u8], size: [usize; 2]) -> Option<ColorImage> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODED_SIDE);
    limits.max_image_height = Some(MAX_DECODED_SIDE);
    limits.max_alloc = Some(96 << 20);
    reader.limits(limits);
    let mut picture = reader.decode().ok()?.into_rgba8();
    // Transparent pixels have a color too, which must not get into the edges.
    for pixel in picture.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        pixel.0 = Color32::from_rgba_unmultiplied(r, g, b, a).to_array();
    }
    let scale = fit(picture.width() as f32, picture.height() as f32, size);
    let scaled = |side: u32, max: usize| ((side as f32 * scale).round() as usize).clamp(1, max);
    let (width, height) = (
        scaled(picture.width(), size[0]),
        scaled(picture.height(), size[1]),
    );
    let picture = imageops::resize(
        &picture,
        width as u32,
        height as u32,
        FilterType::CatmullRom,
    );
    let mut image = ColorImage::filled(size, Color32::TRANSPARENT);
    let (left, top) = ((size[0] - width) / 2, (size[1] - height) / 2);
    for (x, y, pixel) in picture.enumerate_pixels() {
        let [r, g, b, a] = pixel.0;
        // This filter makes edges a little sharper than they are, also beyond what alpha allows.
        let [r, g, b] = [r, g, b].map(|c| c.min(a));
        image[(left + x as usize, top + y as usize)] = Color32::from_rgba_premultiplied(r, g, b, a);
    }
    Some(image)
}

fn draw_svg(text: &str, size: [usize; 2]) -> Option<ColorImage> {
    if has_large_entities(text) {
        return None;
    }
    let options = ParsingOptions {
        allow_dtd: true,
        nodes_limit: MAX_WEIGHT as u32,
        ..Default::default()
    };
    let document = Document::parse_with_options(text, options).ok()?;
    if !Svg::is_light(&document) {
        return None;
    }
    let options = usvg::Options {
        max_depth: 4 * MAX_NESTING as u32,
        ..Default::default()
    };
    // Nothing is loaded from files or from embedded images. Text is not supported either: resvg is
    // built without it.
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
    };
    let tree = usvg::Tree::from_xmltree(&document, &options, &resolvers).ok()?;
    let (width, height) = (tree.size().width(), tree.size().height());
    let scale = fit(width, height, size);
    let left = (size[0] as f32 - width * scale) / 2.0;
    let top = (size[1] as f32 - height * scale) / 2.0;
    let mut pixels = tiny_skia::Pixmap::new(size[0] as u32, size[1] as u32)?;
    let transform = tiny_skia::Transform::from_translate(left, top).pre_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixels.as_mut());
    Some(ColorImage::from_rgba_premultiplied(size, pixels.data()))
}

/// Whether the entities of a document type could fill the memory: each use of one is a copy.
fn has_large_entities(text: &str) -> bool {
    let start = text.rfind("<svg").unwrap_or(text.len());
    text.contains("<!ENTITY") && text.matches('&').count() * start > MAX_ENTITIES
}

/// Tells how much work an SVG file is, with everything it refers to counted as often as it is used.
///
/// usvg and resvg follow nested references without such a limit: a file of a few lines could keep
/// them busy for hours, or overflow the stack, which would end the whole program.
struct Svg<'a, 'input> {
    ids: HashMap<&'a str, Vec<Node<'a, 'input>>>,
    /// The rules of the style sheets by the words of their selectors.
    rules: HashMap<&'a str, Vec<Rc<Rule<'a>>>>,
    /// Work to look for the rules of an element, times 1000.
    selector_work: usize,
    copied_css: usize,
    parsing: usize,
}

struct Rule<'a> {
    links: Vec<&'a str>,
    work: usize,
    is_dashed: bool,
}

#[derive(Clone, Copy)]
struct Weight {
    /// A unit is about 0.05 ms.
    work: usize,
    nesting: usize,
    elements: usize,
}

impl<'a, 'input> Svg<'a, 'input> {
    fn is_light(document: &'a Document<'input>) -> bool {
        let styles = document
            .descendants()
            .filter(|n| n.tag_name().name() == "style");
        let sheets = styles.map(|n| {
            let text: String = n.children().filter_map(|n| n.text()).collect();
            without_comments(&text)
        });
        let Some(sheets) = sheets.collect::<Option<Vec<String>>>() else {
            return false;
        };
        let mut svg = Svg {
            ids: HashMap::new(),
            rules: HashMap::new(),
            selector_work: 0,
            copied_css: 0,
            parsing: 0,
        };
        if !sheets.iter().all(|css| svg.add_rules(css).is_some()) {
            return false;
        }
        for node in document.descendants() {
            let Some(id) = node.attribute("id") else {
                continue;
            };
            if id.contains([')', '\'', '"', '#']) {
                return false;
            }
            svg.ids.entry(id).or_default().push(node);
        }
        svg.weigh(document.root_element(), 0, &mut HashMap::new())
            .is_some()
    }

    /// Reads a style sheet. `None` means that it is too much work, or so unusual that usvg could
    /// read it in another way.
    fn add_rules(&mut self, css: &'a str) -> Option<()> {
        self.parsing += parsing_work(css);
        if self.parsing > MAX_WEIGHT {
            return None;
        }
        let mut rest = css.trim_start();
        while !rest.is_empty() {
            if let Some(at_rule) = rest.strip_prefix('@') {
                rest = after_at_rule(at_rule)?.trim_start();
                continue;
            }
            let (rule, after) = rest.split_once('}').unwrap_or((rest, ""));
            rest = after.trim_start();
            let (selectors, declarations) = rule.split_once('{')?;
            if declarations.contains('{') || !has_closed_strings(declarations) {
                return None;
            }
            self.add_rule(selectors, declarations)?;
        }
        Some(())
    }

    fn add_rule(&mut self, selectors: &'a str, declarations: &'a str) -> Option<()> {
        let known = |c: char| c.is_alphanumeric() || c.is_whitespace() || ".#,>+~*:-_".contains(c);
        if !selectors.chars().all(known) || has_inherited_layer(declarations) {
            return None;
        }
        for selector in selectors.split(',') {
            let names = selector.split(|c: char| c.is_whitespace() || c == '>' || c == '+');
            let count = names.filter(|name| !name.is_empty()).count();
            self.selector_work += SELECTOR_WORK.get(count.saturating_sub(1))?;
            self.copied_css += declarations.len();
        }
        if self.copied_css > MAX_COPIED_CSS {
            return None;
        }
        let rule = Rc::new(Rule {
            links: links(declarations).collect(),
            work: declarations.len() / 64 + extra_work(declarations),
            is_dashed: has_dashes(declarations),
        });
        if rule.links.is_empty() && rule.work == 0 && !rule.is_dashed {
            return Some(());
        }
        if selectors.contains(['*', ':', '+']) {
            self.rules.entry("*").or_default().push(rule);
            return Some(());
        }
        let words = selectors.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        for word in words.filter(|w| !w.is_empty()) {
            self.rules.entry(word).or_default().push(rule.clone());
        }
        Some(())
    }

    /// `None` means too much, or that something refers to itself.
    fn weigh(
        &self,
        node: Node<'a, 'input>,
        depth: usize,
        known: &mut HashMap<NodeId, Option<Weight>>,
    ) -> Option<Weight> {
        if let Some(weight) = known.get(&node.id()) {
            return *weight;
        }
        if depth > MAX_NESTING {
            return None;
        }
        known.insert(node.id(), None);

        let tag = node.tag_name().name();
        let mut length = 0;
        let mut is_dashed = false;
        let mut weight = Weight {
            work: if tag.starts_with("fe") { 100 } else { 0 },
            nesting: 0,
            elements: 1,
        };
        for attribute in node.attributes() {
            let (name, value) = (attribute.name(), attribute.value());
            let is_refused = match name {
                "d" => has_huge_numbers(value),
                "mask" | "filter" | "clip-path" => value.trim() == "inherit",
                "style" => value.contains("/*") || has_inherited_layer(value),
                _ => false,
            };
            if is_refused {
                return None;
            }
            is_dashed |= match name {
                "stroke-dasharray" => has_length(value),
                "style" => has_dashes(value),
                _ => false,
            };
            length += value.len();
            weight.work += extra_work(name) + extra_work(value);
            weight.work += match name {
                "style" => parsing_work(value),
                "d" => value.len() / 16,
                // All of it is used for each pixel.
                "kernelMatrix" => value.len() / 4,
                _ => 0,
            };
        }
        weight.work += (1 + length / 64) * (1 + self.selector_work / 1000);

        let names = [Some("*"), Some(tag), node.attribute("id")];
        let classes = node.attribute("class").unwrap_or_default();
        let words = names
            .into_iter()
            .flatten()
            .chain(classes.split_whitespace());
        let mut linked: Vec<&str> = Vec::new();
        for rule in words.filter_map(|word| self.rules.get(word)).flatten() {
            weight.work += 1 + rule.work;
            is_dashed |= rule.is_dashed;
            if weight.work > MAX_WEIGHT {
                return None;
            }
            // A gradient is not painted itself, so a rule for everything does not matter to it.
            if !matches!(tag, "linearGradient" | "radialGradient" | "stop") {
                linked.extend(&rule.links);
            }
        }
        let inside = node.children().filter(Node::is_element).map(|n| (n, false));
        let linked = node
            .attributes()
            .flat_map(|a| links(a.value()))
            .chain(linked)
            .filter_map(|id| self.ids.get(id))
            .flatten();
        for (part, is_linked) in inside.chain(linked.map(|n| (*n, true))) {
            // These are drawn again for each point of a path, or in a size of their own.
            if is_linked && matches!(part.tag_name().name(), "marker" | "pattern") {
                return None;
            }
            let part = self.weigh(part, depth + 1, known)?;
            weight.work += part.work;
            weight.elements += part.elements;
            weight.nesting = weight.nesting.max(part.nesting + 1);
            if weight.work > MAX_WEIGHT || weight.nesting > MAX_NESTING {
                return None;
            }
        }
        if is_dashed {
            // Everything inside inherits the dashes.
            weight.work += 1000 * weight.elements;
        }
        if weight.work > MAX_WEIGHT {
            return None;
        }
        known.insert(node.id(), Some(weight));
        Some(weight)
    }
}

/// For numbers and at the ends of values the parser of usvg goes back to the start of the text.
fn parsing_work(css: &str) -> usize {
    let stops = css.bytes().filter(|b| !b.is_ascii_alphabetic());
    stops.count() * css.len() / 125_000
}

/// `None` if a comment has something inside that could also end a string, a value or a rule: usvg
/// does not know comments everywhere.
fn without_comments(css: &str) -> Option<String> {
    if css.contains('\\') {
        return None;
    }
    let mut parts = css.split("/*");
    let mut text = parts.next()?.to_owned();
    for part in parts {
        let (comment, after) = part.split_once("*/")?;
        if comment.contains(['{', '}', '(', ')', ';', '"', '\'']) {
            return None;
        }
        text.push(' ');
        text.push_str(after);
    }
    Some(text)
}

/// usvg skips rules such as `@media` with everything inside.
fn after_at_rule(css: &str) -> Option<&str> {
    let name = css.strip_prefix('-').unwrap_or(css);
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let start = css.find([';', '{'])?;
    let mut open = 0;
    for (i, c) in css[start..].char_indices() {
        match c {
            '{' => open += 1,
            '}' => open -= 1,
            _ => {}
        }
        if open == 0 {
            return css.get(start + i + 1..);
        }
    }
    Some("")
}

/// Whether the end of these declarations cannot be a part of a string or of a value in parentheses.
fn has_closed_strings(declarations: &str) -> bool {
    let mut rest = declarations;
    while let Some(start) = rest.find(['"', '\'']) {
        let (quote, inside) = rest[start..].split_at(1);
        let Some((text, after)) = inside.split_once(quote) else {
            return false;
        };
        if text.contains(['(', ')', '"', '\'']) {
            return false;
        }
        rest = after;
    }
    declarations.matches('(').count() == declarations.matches(')').count()
}

/// Whether a mask, filter or clip path could be taken over from the element around, where only one
/// use of it is counted. No picture needs that.
fn has_inherited_layer(declarations: &str) -> bool {
    let has = |word| declarations.contains(word);
    has("inherit") && (has("mask") || has("filter") || has("clip-path"))
}

fn has_dashes(declarations: &str) -> bool {
    let values = declarations.split("dasharray").skip(1);
    values
        .filter_map(|value| value.split(';').next())
        .any(has_length)
}

fn has_length(value: &str) -> bool {
    value.contains(|c: char| matches!(c, '1'..='9'))
}

/// The ids in values such as `#id` and `url(#id)`.
fn links(value: &str) -> impl Iterator<Item = &str> {
    let parts = value.split('#').skip(1);
    parts.filter_map(|part| part.split([')', '\'', '"', ' ']).next())
}

/// Whether a path has coordinates that no picture needs. usvg would replace an arc of such a size by
/// millions of curves.
fn has_huge_numbers(path: &str) -> bool {
    let mut exponents = path.split(['e', 'E']).skip(1);
    let numbers = path.split(|c: char| !c.is_ascii_digit() && c != '.');
    let mut whole_parts = numbers.filter_map(|number| number.split('.').next());
    exponents.any(|exponent| !exponent.starts_with('-'))
        || whole_parts.any(|digits| digits.len() > 9)
}

/// Work for properties that are slow to draw: filters and everything that needs a layer.
fn extra_work(text: &str) -> usize {
    const SLOW: [(&str, usize); 8] = [
        ("blur(", 100),
        ("shadow(", 100),
        // Any other filter function.
        ("(", 3),
        ("filter", 4),
        ("opacity", 4),
        ("mask", 4),
        ("clip-path", 4),
        ("blend", 4),
    ];
    SLOW.iter()
        .map(|(word, work)| text.matches(word).count() * work)
        .sum()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use egui::epaint::Primitive;
    use egui::{Align2, FontId, RawInput, Ui};

    use super::*;

    const SQUARE: &str = "<rect width='8' height='8' fill='red'/>";

    fn svg(body: &str) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' \
             viewBox='0 0 16 16'>{body}</svg>"
        )
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let picture = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 255, 128]));
        let mut bytes = Cursor::new(Vec::new());
        picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn files(folder: &tempfile::TempDir, count: usize) -> Vec<Arc<Path>> {
        let file = |i: usize| {
            let path = folder.path().join(format!("{i}.svg"));
            std::fs::write(&path, svg(SQUARE)).unwrap();
            path.into()
        };
        (0..count).map(file).collect()
    }

    fn place(row: usize) -> Rect {
        Rect::from_min_size(pos2(10.0, 3.0 + 22.0 * row as f32), vec2(16.0, 16.0))
    }

    /// Runs one pass and returns the number of draw calls and how many of them are for pictures.
    fn frame(ctx: &Context, scale: f32, mut paint: impl FnMut(&mut Ui)) -> (usize, usize) {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 3000.0))),
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        viewport.native_pixels_per_point = Some(scale);
        let output = ctx.run_ui(input, |ui| paint(ui));
        assert_eq!(output.pixels_per_point, scale);
        let calls = ctx.tessellate(output.shapes, scale);
        let pictures = calls.iter().filter(|call| match &call.primitive {
            Primitive::Mesh(mesh) => mesh.texture_id != TextureId::default(),
            Primitive::Callback(_) => false,
        });
        (calls.len(), pictures.count())
    }

    /// Repeats a frame until nothing is waited for anymore.
    fn settle(
        ctx: &Context,
        pictures: &mut Pictures,
        scale: f32,
        paint: impl Fn(&mut Pictures, &Painter),
    ) {
        for _ in 0..500 {
            frame(ctx, scale, |ui| paint(pictures, ui.painter()));
            let waiting = |icon: &Icon| matches!(icon, Icon::Waiting { .. });
            let scaled = || pictures.pictures.values().flat_map(|p| &p.scaled);
            if !pictures.icons.values().any(waiting) && scaled().all(|s| s.texture.is_some()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the pictures did not get ready");
    }

    #[test]
    fn icons_of_a_list_need_one_draw_call() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 20);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let mut shown = Vec::new();
        let mut list = |ui: &mut Ui, hovered: Option<usize>| {
            shown.clear();
            for (row, path) in paths.iter().enumerate() {
                if hovered == Some(row) {
                    let whole = place(row).expand2(vec2(9.0, 3.0));
                    ui.painter().rect_filled(whole, 0.0, Color32::GRAY);
                }
                shown.push(pictures.icon(ui.painter(), path, place(row)));
                let start = place(row).right_center();
                let color = Color32::WHITE;
                ui.painter().text(
                    start,
                    Align2::LEFT_CENTER,
                    "name.rs",
                    FontId::default(),
                    color,
                );
            }
        };
        for _ in 0..200 {
            frame(&ctx, 1.0, |ui| list(ui, None));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(frame(&ctx, 1.0, |ui| list(ui, None)), (2, 1));
        // The background of a row must not cover its icon.
        assert_eq!(frame(&ctx, 1.0, |ui| list(ui, Some(7))), (4, 2));
        assert!(shown.iter().all(|&s| s));
    }

    #[test]
    fn another_frame_is_requested_when_pictures_are_ready() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 40);
        let ctx = Context::default();
        let (sender, requests) = std::sync::mpsc::channel();
        ctx.set_request_repaint_callback(move |info| {
            // The later ones are for pictures that take too long.
            if info.delay.is_zero() {
                sender.send(()).unwrap_or_default();
            }
        });
        let mut pictures = Pictures::default();
        pictures.insert("logo", png(300, 300));
        let started = Instant::now();
        let mut frames = 0;
        loop {
            while requests.try_recv().is_ok() {}
            let mut ready = false;
            frame(&ctx, 1.0, |ui| {
                for (row, path) in paths.iter().enumerate() {
                    pictures.icon(ui.painter(), path, place(row));
                }
                ready = pictures.picture(ui.painter(), "logo", place(41));
            });
            frames += 1;
            if ready {
                break;
            }
            // Without a request the window would stay as it is.
            requests.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        assert!(
            pictures
                .icons
                .values()
                .all(|icon| matches!(icon, Icon::Ready { .. }))
        );
        // One frame to ask, one for the result, and more only if it takes long. A busy computer does
        // not keep the time exactly, but asking in every frame would be far above this.
        let steps = started.elapsed().as_millis() / STEP.as_millis();
        assert!(frames <= 3 + 3 * steps, "{frames} frames in {steps} steps");
    }

    #[test]
    fn atlas_grows_and_forgets_what_was_not_used() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 700);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        for page in paths.chunks(100) {
            settle(&ctx, &mut pictures, 1.0, |pictures, painter| {
                for (row, path) in page.iter().chain(&paths[..1]).enumerate() {
                    assert!(pictures.icon(painter, path, place(row)));
                }
            });
        }
        let atlas = pictures.atlas.as_ref().unwrap();
        assert_eq!(atlas.rows, MAX_ROWS);
        assert_eq!(atlas.texture.size(), [16 * 17, 32 * 17]);
        assert_eq!(pictures.icons.len(), COLUMNS * MAX_ROWS);
        assert!(pictures.icons.contains_key(&paths[0]) && pictures.icons.contains_key(&paths[699]));
        assert!(!pictures.icons.contains_key(&paths[1]));
        let mut slots: Vec<usize> = Vec::new();
        for icon in pictures.icons.values() {
            let Icon::Ready { slot, .. } = icon else {
                panic!("not ready")
            };
            let [x, y] = atlas.position(*slot);
            assert_eq!(atlas.image[(x + 3, y + 3)], Color32::RED);
            assert_eq!(atlas.image[(x + 12, y + 3)], Color32::TRANSPARENT);
            slots.push(*slot);
        }
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), COLUMNS * MAX_ROWS);
    }

    #[test]
    fn many_new_icons_appear_together() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 100);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let mut paint = |count: usize| {
            frame(&ctx, 1.0, |ui| {
                for (row, path) in paths[..count].iter().enumerate() {
                    assert!(pictures.icon(ui.painter(), path, place(row)));
                }
            });
            let queue = pictures.worker.lock();
            let done = queue.current.is_none() && queue.jobs.is_empty();
            let ready = pictures.icons.values();
            let ready = ready.filter(|icon| matches!(icon, Icon::Ready { .. }));
            (done, ready.count())
        };
        while paint(40).1 < 40 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // More than the atlas has slots for.
        while !paint(100).0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(paint(100).1, 100);
    }

    /// The icons of each mesh among the painted shapes, and `None` for everything else.
    fn shapes(ctx: &Context, paint: impl FnMut(&mut Ui)) -> Vec<Option<usize>> {
        let shapes = ctx.run_ui(RawInput::default(), paint).shapes;
        let kinds = shapes.iter().map(|clipped| match &clipped.shape {
            Shape::Mesh(mesh) => Some(mesh.vertices.len() / 4),
            _ => None,
        });
        kinds.collect()
    }

    #[test]
    fn invisible_icons_do_not_hide_others() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 5);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        settle(&ctx, &mut pictures, 1.0, |pictures, painter| {
            for (row, path) in paths.iter().enumerate() {
                pictures.icon(painter, path, place(row));
            }
        });
        for invisible in [0, 2] {
            let shapes = shapes(&ctx, |ui| {
                for (row, path) in paths.iter().enumerate() {
                    let mut painter = ui.painter().clone();
                    if row == invisible {
                        painter.set_opacity(0.0);
                    }
                    assert!(pictures.icon(&painter, path, place(row)));
                }
            });
            assert_eq!(shapes.iter().flatten().sum::<usize>(), 4);
        }
    }

    #[test]
    fn background_that_is_painted_later_does_not_cover_icons() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 3);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let mut list = |ui: &mut Ui| {
            for path in &paths {
                egui::Frame::new().fill(Color32::GREEN).show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
                    pictures.icon(ui.painter(), path, rect);
                });
            }
        };
        for _ in 0..200 {
            shapes(&ctx, &mut list);
            std::thread::sleep(Duration::from_millis(1));
        }
        let row = [None, Some(1)];
        assert!(shapes(&ctx, &mut list).ends_with(&[row, row, row].concat()));
    }

    #[test]
    fn slow_picture_is_given_up() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 10);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let started = Instant::now().checked_sub(MAX_TIME * 2).unwrap();
        // Workers that never finish their picture.
        let mut stuck = Vec::new();
        for round in 0..=MAX_LOST_WORKERS {
            pictures.worker.lock().running = true;
            stuck.push(pictures.worker.clone());
            let icons = &paths[round * 3..][..3];
            let mut shown = Vec::new();
            let mut paint = |pictures: &mut Pictures| {
                frame(&ctx, 1.0, |ui| {
                    let icons = icons.iter().enumerate();
                    shown = icons
                        .map(|(row, path)| pictures.icon(ui.painter(), path, place(row)))
                        .collect();
                });
                shown.clone()
            };
            assert_eq!(paint(&mut pictures), [true; 3]);
            {
                let mut queue = pictures.worker.lock();
                let job = queue.jobs.pop_front().unwrap();
                queue.current = Some((started, job));
            }
            if round == MAX_LOST_WORKERS {
                assert_eq!(paint(&mut pictures), [false; 3]);
                break;
            }
            for _ in 0..500 {
                paint(&mut pictures);
                if matches!(pictures.icons[&icons[2]], Icon::Ready { .. }) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(paint(&mut pictures), [false, true, true]);
            // The new worker has to end before the next one can be replaced by this test.
            std::thread::sleep(WORKER_IDLE + Duration::from_millis(300));
        }
        // When one of them ends after all, there may be another one.
        stuck.remove(0);
        frame(&ctx, 1.0, |ui| {
            pictures.icon(ui.painter(), &paths[9], place(0));
        });
        assert!(!pictures.worker.lock().is_stuck());
    }

    #[test]
    fn another_scale_draws_the_icons_again() {
        let folder = tempfile::tempdir().unwrap();
        let paths = files(&folder, 3);
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        for (scale, side) in [(1.0, 16), (1.25, 20), (2.0, 32), (1.0, 16)] {
            settle(&ctx, &mut pictures, scale, |pictures, painter| {
                for (row, path) in paths.iter().enumerate() {
                    assert!(pictures.icon(painter, path, place(row)));
                }
            });
            let atlas = pictures.atlas.as_ref().unwrap();
            assert_eq!((atlas.side, pictures.icons.len()), (side, 3));
            assert_eq!(atlas.free.len(), FIRST_ROWS * COLUMNS - 3);
        }
    }

    #[test]
    fn broken_files_are_tried_once() {
        let folder = tempfile::tempdir().unwrap();
        let path: Arc<Path> = folder.path().join("icon.svg").into();
        std::fs::write(&path, "<svg").unwrap();
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let missing: Arc<Path> = folder.path().join("missing.svg").into();
        let wrong = [
            path.clone(),
            missing,
            folder.path().into(),
            Path::new("/dev/zero").into(),
        ];
        let paint = |pictures: &mut Pictures, painter: &Painter| {
            for (row, path) in wrong.iter().enumerate() {
                pictures.icon(painter, path, place(row));
            }
        };
        settle(&ctx, &mut pictures, 1.0, paint);
        assert!(
            pictures
                .icons
                .values()
                .all(|icon| matches!(icon, Icon::Broken))
        );
        assert_eq!(
            pictures.atlas.as_ref().unwrap().free.len(),
            FIRST_ROWS * COLUMNS
        );

        std::fs::write(&path, svg(SQUARE)).unwrap();
        let ticket = pictures.last_ticket;
        frame(&ctx, 1.0, |ui| {
            assert!(!pictures.icon(ui.painter(), &path, place(0)))
        });
        assert_eq!(pictures.last_ticket, ticket);
        pictures.clear_icons();
        settle(&ctx, &mut pictures, 1.0, |pictures, painter| {
            assert!(pictures.icon(painter, &path, place(0)));
        });
        assert!(matches!(pictures.icons[&path], Icon::Ready { .. }));
    }

    #[test]
    fn pictures_are_scaled_and_freed() {
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        pictures.insert("wide", png(600, 300));
        pictures.insert("empty", svg("").into_bytes());
        pictures.insert("large file", vec![0; MAX_FILE + 1]);
        assert!(pictures.has("wide") && pictures.has("large file") && !pictures.has("other"));
        assert!(ctx.tex_manager().read().num_allocated() <= 1);

        let rect = Rect::from_min_size(pos2(5.0, 5.0), vec2(40.0, 40.0));
        settle(&ctx, &mut pictures, 1.25, |pictures, painter| {
            for key in ["wide", "empty", "large file", "other"] {
                pictures.picture(painter, key, rect);
            }
        });
        let calls = frame(&ctx, 1.25, |ui| {
            assert!(pictures.picture(ui.painter(), "wide", rect));
            for key in ["empty", "large file", "other"] {
                assert!(!pictures.picture(ui.painter(), key, rect));
            }
        });
        assert_eq!(calls, (1, 1));
        let texture = pictures.pictures["wide"].scaled[0]
            .texture
            .as_ref()
            .unwrap();
        assert_eq!(texture.size(), [50, 50]);

        // A new size shows the old one until it is ready.
        let larger = rect.expand(20.0);
        frame(&ctx, 1.25, |ui| {
            assert!(pictures.picture(ui.painter(), "wide", larger))
        });
    }

    #[test]
    fn unsuitable_places_do_not_break_a_picture() {
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        pictures.insert("logo", png(64, 64));
        let empty = Rect::from_min_size(pos2(5.0, 5.0), vec2(0.0, 0.0));
        frame(&ctx, 1.0, |ui| {
            for rect in [empty, Rect::NAN, Rect::NOTHING, Rect::EVERYTHING] {
                assert!(!pictures.picture(ui.painter(), "logo", rect));
            }
        });
        assert_eq!(pictures.last_ticket, 1);
        settle(&ctx, &mut pictures, 1.0, |pictures, painter| {
            pictures.picture(painter, "logo", place(0));
        });
        assert!(pictures.pictures["logo"].scaled[0].texture.is_some());
    }

    #[test]
    fn old_pictures_are_forgotten() {
        let mut pictures = Pictures::default();
        for i in 0..40 {
            pictures.insert(&format!("{i}"), vec![b' '; MAX_FILE]);
        }
        assert_eq!(pictures.pictures.len(), 16);
        assert!(pictures.has("39") && pictures.has("24") && !pictures.has("23"));
        for i in 0..MAX_PICTURES * 2 {
            pictures.insert(&format!("small {i}"), Vec::new());
        }
        assert_eq!(pictures.pictures.len(), MAX_PICTURES);
    }

    #[test]
    fn worker_ends_and_starts_again() {
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let paint = |pictures: &mut Pictures, painter: &Painter| {
            pictures.picture(painter, "logo", place(0));
        };
        pictures.insert("logo", png(128, 128));
        settle(&ctx, &mut pictures, 1.0, paint);
        assert!(pictures.worker.lock().running);
        std::thread::sleep(WORKER_IDLE + Duration::from_millis(300));
        assert!(!pictures.worker.lock().running);
        assert_eq!(Arc::strong_count(&pictures.worker), 1);
        pictures.insert("logo", png(64, 64));
        settle(&ctx, &mut pictures, 1.0, paint);
    }

    /// Levels of elements that each use the next level `count` times.
    fn levels(tag: &str, levels: usize, count: usize, link: impl Fn(usize) -> String) -> String {
        let mut body = String::from("<defs>");
        for level in 0..levels {
            write!(body, "<{tag} id='l{level}'>").unwrap();
            for _ in 0..count {
                body += &link(level + 1);
            }
            write!(body, "</{tag}>").unwrap();
        }
        write!(body, "<g id='l{levels}'>{SQUARE}</g></defs>").unwrap();
        body + &link(0)
    }

    #[test]
    fn odd_drawings_are_refused() {
        let side = [64, 64];
        let property = |name: &'static str| {
            move |level: usize| format!("<rect width='9' height='9' {name}='url(#l{level})'/>")
        };
        let used = |level: usize| format!("<use xlink:href='#l{level}'/>");
        let classes = |level: usize| {
            format!(
                "<style>.c{level}{{mask:url(#l{level})}}</style>\
                 <rect class='x c{level}' width='9' height='9'/>"
            )
        };
        let entities = "<!DOCTYPE svg [<!ENTITY a '<g/><g/><g/><g/><g/><g/><g/><g/>'>\
            <!ENTITY b '&a;&a;&a;&a;&a;&a;&a;&a;'><!ENTITY c '&b;&b;&b;&b;&b;&b;&b;&b;'>\
            <!ENTITY d '&c;&c;&c;&c;&c;&c;&c;&c;'><!ENTITY e '&d;&d;&d;&d;&d;&d;&d;&d;'>]>";
        let long = "h1v1".repeat(20_000);
        let dashes = "<path stroke='red' stroke-dasharray='.0001' d='M0 0h16'/>".repeat(500);
        let bodies = [
            levels("g", 20, 10, used),
            levels("g", 9_000, 1, used),
            levels("mask", 12, 10, property("mask")),
            levels("mask", 9_000, 1, property("mask")),
            levels("clipPath", 12, 10, property("clip-path")),
            levels("clipPath", 9_000, 1, property("clip-path")),
            levels("pattern", 9_000, 1, property("fill")),
            levels("filter", 5, 5, |level| {
                format!("<feImage xlink:href='#l{level}'/>")
            }),
            levels("mask", 12, 10, classes),
            "<g>".repeat(5_000) + &"</g>".repeat(5_000),
            "<g id='a'><g><use xlink:href='#a'/></g></g>".to_owned(),
            "<mask id='a'><rect width='9' height='9' mask='url(#a)'/></mask>\
             <rect width='9' height='9' mask='url(#a)'/>"
                .to_owned(),
            "<pattern id='p' width='1e9' height='1e9' patternUnits='userSpaceOnUse'/>\
             <rect width='9' height='9' fill='url(#p)'/>"
                .to_owned(),
            format!("<marker id='m'>{SQUARE}</marker><path marker-mid='url(#m)' d='M0 0{long}'/>"),
            dashes,
            "<path d='M0 0A9 9 0 0 1 3e34 5'/>".to_owned(),
            "<path d='M0 0A9 9 0 0 1 30000000000.5 5'/>".to_owned(),
            "&e;".to_owned(),
        ];
        let inherited = |how: &'static str| {
            move |level: usize| {
                format!(
                    "<g mask='url(#l{level})'>{}</g>",
                    format!("<rect width='9' height='9' {how}/>").repeat(10)
                )
            }
        };
        let style = |css: &str| {
            let css = css.to_owned();
            move |level: usize| {
                let rule = css.replace('N', &level.to_string());
                format!("<style>{rule}</style><rect class='c{level}' width='9' height='9'/>")
            }
        };
        let groups = "<g class='a'/>".repeat(29_000);
        let chain = "<g>".repeat(50) + SQUARE + &"</g>".repeat(50);
        let more = [
            levels("mask", 8, 1, inherited("mask='inherit'")),
            levels("mask", 8, 1, inherited("style='mask: inherit'")),
            levels("mask", 8, 1, inherited("style='mask:/*;*/inherit'")),
            "<style>rect{mask:inherit}</style>".to_owned() + &levels("mask", 8, 1, inherited("")),
            levels("mask", 7, 8, style(".cN{/*}*/mask:url(#lN)}")),
            levels("mask", 7, 8, style(".cN{x:'}';mask:url(#lN)}")),
            levels("mask", 7, 8, style(".cN{x:url(');y:'}b{';mask:url(#lN)}")),
            levels("mask", 7, 8, style(".cN{x:url(}b{);mask:url(#lN)}")),
            levels("mask", 7, 8, style(".cN !}{mask:url(#lN)}")),
            levels("mask", 7, 8, style("@x/*;.cN,*/{mask:url(#lN)}")),
            levels("mask", 7, 8, style("@media x{b{}}.cN{mask:url(#lN)}")),
            levels("mask", 7, 8, style("[class=cN]{mask:url(#lN)}")),
            levels("mask", 7, 8, style("rect:first-child,.cN{mask:url(#lN)")),
            format!(
                "<style>{}.a{{fill:red}}</style>{groups}",
                ".a,".repeat(150_000)
            ),
            format!("<style>.a{{fill:{}}}</style>{groups}", "x".repeat(450_000)),
            format!(
                "<style>{}.a{{{}}}</style>",
                ".a,".repeat(40_000),
                "x:y;".repeat(32_000)
            ),
            format!("<style>.q {}{{fill:red}}</style>{chain}", "g ".repeat(12)),
            format!(
                "<style>.q {}{{fill:red}}</style>{}",
                "g ".repeat(3),
                chain.repeat(100)
            ),
            format!("<g style='{}'/>", "x:1;".repeat(100_000)),
            format!("<style>.a{{x:{}}}</style>", "1 ".repeat(200_000)),
            format!("<g filter='{}'>{SQUARE}</g>", "sepia() ".repeat(100_000)),
            format!(
                "<filter id='f'><feConvolveMatrix order='300' kernelMatrix='{}'/></filter>\
                 <g filter='url(#f)'>{SQUARE}</g>",
                "1 ".repeat(90_000)
            ),
            format!(
                "<g stroke='red' stroke-dasharray='.0001'>{}</g>",
                "<path d='M0 0h16'/>".repeat(500)
            ),
        ];
        let wide = format!("<!DOCTYPE svg [<!ENTITY a '{}'>]>", "x".repeat(400_000));
        let wide = wide + &svg(&"<g class='&a;'/>".repeat(20_000));
        let started = Instant::now();
        assert!(decode(wide.as_bytes(), side).is_none());
        for (i, body) in more.iter().enumerate() {
            assert!(decode(svg(body).as_bytes(), side).is_none(), "more {i}");
        }
        for (i, body) in bodies.iter().enumerate() {
            assert!(decode(svg(body).as_bytes(), side).is_none(), "{i}");
            assert!(
                decode((entities.to_owned() + &svg(body)).as_bytes(), side).is_none(),
                "{i}"
            );
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn deepest_nesting_fits_on_the_stack() {
        for (tag, property) in [
            ("mask", "mask"),
            ("clipPath", "clip-path"),
            ("g", "clip-path"),
        ] {
            let link = |level: usize| {
                format!(
                    "<g opacity='.9'><rect width='9' height='9' {property}='url(#l{level})'/></g>"
                )
            };
            let body = levels(tag, MAX_NESTING / 3 - 1, 1, link);
            assert!(decode(svg(&body).as_bytes(), [64, 64]).is_some(), "{tag}");
        }
        let body = "<g opacity='.9' style='filter:blur(1px)'>".repeat(MAX_NESTING - 2)
            + SQUARE
            + &"</g>".repeat(MAX_NESTING - 2);
        assert!(decode(svg(&body).as_bytes(), [64, 64]).is_some());
    }

    #[test]
    fn normal_drawings_are_shown() {
        let bodies = [
            SQUARE.to_owned(),
            "<path fill='red' d='M0 1.5e-9a8 8 0 0 0 .12345678901234 8h7.9V0z'/>".to_owned(),
            format!("<defs><g id='a'>{SQUARE}</g></defs><use href='#a'/>"),
            "<style>.cls-1{fill:url(#a)}.b{fill:none}</style><defs><linearGradient id='a'>\
             <stop stop-color='red'/></linearGradient><clipPath id='c'><path class='b' \
             d='M0 0h8v8H0z'/></clipPath></defs><g clip-path='url(#c)'>\
             <path class='cls-1' d='M0 0h16v16H0z'/></g>"
                .to_owned(),
            "<style>@media print{.a{fill:blue}} /* red: */ .a, g > .b{fill:url(\"#g\");\
             font-family:'Some Font'} *{opacity:1}</style><linearGradient id='g'>\
             <stop stop-color='red'/></linearGradient><path class='a' stroke-dasharray='none' \
             d='M0 0h8v8H0z'/>"
                .to_owned(),
        ];
        for body in bodies {
            let image = decode(svg(&body).as_bytes(), [32, 32]).unwrap();
            assert_eq!(image[(8, 8)], Color32::RED, "{body}");
            assert_eq!(image[(24, 8)], Color32::TRANSPARENT, "{body}");
        }
    }

    #[test]
    fn nothing_is_loaded_from_inside_a_drawing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("inside.svg");
        std::fs::write(&file, svg("<rect width='16' height='16'/>")).unwrap();
        for link in [
            file.to_str().unwrap(),
            "data:image/svg+xml;base64,PHN2Zy8+",
            "http://localhost",
        ] {
            let body = format!("<image width='16' height='16' xlink:href='{link}'/>");
            let image = decode(svg(&body).as_bytes(), [16, 16]).unwrap();
            assert!(image.pixels.iter().all(|p| *p == Color32::TRANSPARENT));
        }
    }

    #[test]
    fn odd_pictures_are_refused() {
        let good = png(64, 32);
        let image = decode(&good, [16, 16]).unwrap();
        assert_eq!(
            image[(8, 8)],
            Color32::from_rgba_unmultiplied(0, 0, 255, 128)
        );
        assert_eq!(
            (image[(8, 3)], image[(8, 12)]),
            (Color32::TRANSPARENT, Color32::TRANSPARENT)
        );

        assert!(decode(&png(1, 100_000), [16, 16]).is_none());
        assert!(decode(&png(5_000, 5_000), [16, 16]).is_none());
        for length in 0..good.len() - 12 {
            assert!(decode(&good[..length], [16, 16]).is_none(), "{length}");
        }
        for i in 8..good.len() {
            let mut bytes = good.clone();
            bytes[i] ^= 0x55;
            drop(decode(&bytes, [16, 16]));
        }
        assert!(decode(b"\xFF\xD8\xFF\xE0 a JPEG", [16, 16]).is_none());
        for size in ["width='0' height='0'", "width='-1' height='5'"] {
            let text = format!("<svg xmlns='http://www.w3.org/2000/svg' {size}>{SQUARE}</svg>");
            assert!(decode(text.as_bytes(), [16, 16]).is_none(), "{size}");
        }
    }
}
