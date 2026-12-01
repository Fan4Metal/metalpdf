//! What the UI knows of an open document: the engine's answers, kept as
//! plain data (page count and sizes, labels, bookmarks, the text and links
//! of the pages asked for), and which answers are still awaited, so that
//! nothing is asked twice.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::engine::{DocId, DocInfo, Engine, Event, Request, SIZE_BATCH};
use crate::pdfium::{Link, OpenError, OutlineItem, PageObjects, TextLayout};

/// A page's text with the transform that puts it on the page as shown.
#[derive(Debug)]
pub struct PageText {
    pub layout: Arc<TextLayout>,
    /// `pdfium::Page::page_to_view`: page space to the unrotated page's
    /// points from its top left corner.
    pub to_view: [f32; 6],
    /// Every character's box on the unrotated page (`[x, y, w, h]` in
    /// points from its top left), for the selection; made once.
    boxes: std::sync::OnceLock<Vec<[f32; 4]>>,
}

impl PageText {
    pub fn new(layout: Arc<TextLayout>, to_view: [f32; 6]) -> PageText {
        PageText { layout, to_view, boxes: std::sync::OnceLock::new() }
    }

    /// The characters' boxes on the unrotated page.
    pub fn boxes(&self) -> &[[f32; 4]] {
        self.boxes.get_or_init(|| self.layout.chars.iter().map(|c| self.rect_to_page(c.rect)).collect())
    }

    /// A point of page space on the page as shown, in points from the top
    /// left corner of the unrotated page.
    pub fn to_page_points(&self, x: f32, y: f32) -> [f32; 2] {
        let m = self.to_view;
        [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
    }

    /// A rectangle `[x, y, w, h]` on the unrotated page back to page space
    /// (left, bottom, right, top): the inverse of `rect_to_page`.
    pub fn rect_to_page_space(&self, r: [f32; 4]) -> [f32; 4] {
        let m = self.to_view;
        let det = m[0] * m[3] - m[1] * m[2];
        if det.abs() < 1e-9 {
            return [r[0], r[1], r[0] + r[2], r[1] + r[3]];
        }
        let back = |x: f32, y: f32| {
            let (dx, dy) = (x - m[4], y - m[5]);
            [(m[3] * dx - m[2] * dy) / det, (-m[1] * dx + m[0] * dy) / det]
        };
        let a = back(r[0], r[1]);
        let b = back(r[0] + r[2], r[1] + r[3]);
        [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
    }

    /// A page-space rectangle (left, bottom, right, top) as a rectangle on
    /// the unrotated page, `[x, y, w, h]` in points from its top left.
    pub fn rect_to_page(&self, r: [f32; 4]) -> [f32; 4] {
        let a = self.to_page_points(r[0], r[1]);
        let b = self.to_page_points(r[2], r[3]);
        let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
        let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
        [x0, y0, x1 - x0, y1 - y0]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Asked of the engine, no answer yet.
    Loading,
    Ready,
    /// Encrypted: the password field is shown; `wrong` after a refused one.
    NeedsPassword { wrong: bool },
    Failed(OpenError),
}

pub struct DocState {
    pub id: DocId,
    pub status: Status,
    pub page_count: usize,
    /// Page sizes in PDF points, `None` until the engine sent them.
    pub sizes: Vec<Option<[f32; 2]>>,
    pub labels: Vec<Option<String>>,
    /// The file's page numbers less the printed ones (the file's page
    /// `shift + 1` is page 1); 0 shows the labels or the file's numbers.
    pub page_shift: i32,
    /// The first page's size: what unknown pages are laid out as.
    pub fallback: [f32; 2],
    pub title: Option<String>,
    /// The document lets a printer scale its pages (`/PrintScaling`).
    pub print_scaling: bool,
    /// The next size batch to ask for; past `page_count` when all are there.
    sizes_next: usize,
    /// A page whose sizes were wanted while a batch was on its way (a
    /// position restored deep in the file, a jump): its batch comes next.
    sizes_near: Option<usize>,
    sizes_waiting: bool,
    pub outline: Option<Vec<OutlineItem>>,
    outline_asked: bool,
    pub text: HashMap<usize, Arc<PageText>>,
    text_asked: HashSet<usize>,
    pub links: HashMap<usize, Arc<Vec<Link>>>,
    links_asked: HashSet<usize>,
    /// The text and image objects of the pages asked for (the editing).
    pub objects: HashMap<usize, Arc<PageObjects>>,
    objects_asked: HashSet<usize>,
    /// How many edits the document carries; saved ones are kept.
    pub edits: usize,
    /// Edits made since the last save.
    pub modified: bool,
    /// The 3D artworks of the file (`pdf3d::find`, on a thread of its
    /// own), `None` until they are known; left `None` after a page edit
    /// restructured the document, as they are the file's pages'.
    pub artworks: Option<Arc<Vec<crate::pdf3d::Artwork>>>,
    /// They were asked for.
    pub artworks_asked: bool,
}

/// A page size to lay a document out with before its first page is known
/// (A4, 595 × 842 pt).
pub const DEFAULT_PAGE: [f32; 2] = [595.0, 842.0];

impl DocState {
    pub fn new(id: DocId) -> DocState {
        DocState {
            id,
            status: Status::Loading,
            page_count: 0,
            sizes: Vec::new(),
            labels: Vec::new(),
            page_shift: 0,
            fallback: DEFAULT_PAGE,
            title: None,
            print_scaling: true,
            sizes_next: 0,
            sizes_near: None,
            sizes_waiting: false,
            outline: None,
            outline_asked: false,
            text: HashMap::new(),
            text_asked: HashSet::new(),
            links: HashMap::new(),
            links_asked: HashSet::new(),
            objects: HashMap::new(),
            objects_asked: HashSet::new(),
            edits: 0,
            modified: false,
            artworks: None,
            artworks_asked: false,
        }
    }

    pub fn ready(&self) -> bool {
        self.status == Status::Ready
    }

    /// Take an answer meant for this document; `true` if it was.
    pub fn take(&mut self, event: &Event, engine: &Engine) -> bool {
        match event {
            Event::Opened { id, result } if *id == self.id => {
                match result {
                    Ok(DocInfo { page_count, first_size, title, print_scaling }) => {
                        self.status = Status::Ready;
                        self.page_count = *page_count;
                        self.sizes = vec![None; *page_count];
                        self.labels = vec![None; *page_count];
                        if let Some(size) = first_size {
                            self.fallback = *size;
                            if !self.sizes.is_empty() {
                                self.sizes[0] = Some(*size);
                            }
                        }
                        self.title = title.clone();
                        self.print_scaling = *print_scaling;
                        self.ask_sizes(engine, 0);
                    }
                    Err(OpenError::Password) => {
                        let wrong = matches!(self.status, Status::NeedsPassword { .. });
                        self.status = Status::NeedsPassword { wrong };
                    }
                    Err(e) => self.status = Status::Failed(e.clone()),
                }
                true
            }
            Event::Sizes { id, start, sizes, labels } if *id == self.id => {
                for (i, size) in sizes.iter().enumerate() {
                    if let Some(slot) = self.sizes.get_mut(start + i) {
                        *slot = *size;
                    }
                }
                for (i, label) in labels.iter().enumerate() {
                    if let Some(slot) = self.labels.get_mut(start + i) {
                        *slot = label.clone();
                    }
                }
                self.sizes_waiting = false;
                // The next batch, until every size is known: the one round
                // a page wanted meanwhile first.
                let near = self.sizes_near.take().filter(|&p| self.sizes.get(p).is_some_and(Option::is_none)).map(|p| p / SIZE_BATCH * SIZE_BATCH);
                if let Some(next) = near.or_else(|| (0..self.page_count).step_by(SIZE_BATCH).find(|&s| self.sizes[s].is_none())) {
                    self.ask_sizes(engine, next);
                }
                true
            }
            Event::Outline { id, items } if *id == self.id => {
                self.outline = Some(items.clone());
                true
            }
            Event::TextLayout { id, page, layout, to_view } if *id == self.id => {
                self.text.insert(*page, Arc::new(PageText::new(Arc::clone(layout), *to_view)));
                true
            }
            Event::Links { id, page, links } if *id == self.id => {
                self.links.insert(*page, Arc::clone(links));
                true
            }
            Event::Objects { id, page, objects } if *id == self.id => {
                self.objects.insert(*page, Arc::clone(objects));
                true
            }
            Event::Edited { id, page, edits } if *id == self.id => {
                // The page's text, links and objects describe the old content.
                self.forget_page(*page);
                if *edits == 0 {
                    // Everything taken back: every edited page is as it was.
                    let pages: Vec<usize> = self.objects.keys().copied().collect();
                    for p in pages {
                        self.forget_page(p);
                    }
                }
                self.edits = *edits;
                self.modified = *edits > 0;
                true
            }
            _ => false,
        }
    }

    fn ask_sizes(&mut self, engine: &Engine, start: usize) {
        if self.sizes_waiting || start >= self.page_count {
            return;
        }
        self.sizes_waiting = true;
        self.sizes_next = start;
        engine.request(Request::Sizes { id: self.id, start });
    }

    /// Make sure the sizes round `page` are asked for first (a jump far
    /// into the document).
    pub fn need_sizes_near(&mut self, engine: &Engine, page: usize) {
        if page < self.page_count && self.sizes.get(page).is_some_and(Option::is_none) {
            if self.sizes_waiting {
                self.sizes_near = Some(page);
            } else {
                self.ask_sizes(engine, page / SIZE_BATCH * SIZE_BATCH);
            }
        }
    }

    /// Ask for the bookmarks once.
    pub fn need_outline(&mut self, engine: &Engine) {
        if !self.outline_asked && self.ready() {
            self.outline_asked = true;
            engine.request(Request::Outline(self.id));
        }
    }

    /// Ask for the text of `page` once.
    pub fn need_text(&mut self, engine: &Engine, page: usize) {
        if self.ready() && page < self.page_count && !self.text.contains_key(&page) && self.text_asked.insert(page) {
            engine.request(Request::TextLayout { id: self.id, page });
        }
    }

    /// The pages changed (put in, removed, replaced): everything read of
    /// them is read again.
    pub fn restructure(&mut self, engine: &Engine, page_count: usize) {
        self.page_count = page_count;
        self.sizes = vec![None; page_count];
        self.labels = vec![None; page_count];
        self.sizes_next = 0;
        self.sizes_near = None;
        self.sizes_waiting = false;
        self.outline = None;
        self.outline_asked = false;
        self.text.clear();
        self.text_asked.clear();
        self.links.clear();
        self.links_asked.clear();
        self.objects.clear();
        self.objects_asked.clear();
        // The 3D artworks were found on the file's pages, which have moved.
        self.artworks = None;
        self.artworks_asked = true;
        self.ask_sizes(engine, 0);
    }

    /// Ask for the text objects of `page` once.
    pub fn need_objects(&mut self, engine: &Engine, page: usize) {
        if self.ready() && page < self.page_count && !self.objects.contains_key(&page) && self.objects_asked.insert(page) {
            engine.request(Request::Objects { id: self.id, page });
        }
    }

    /// Forget what was read of `page`: asked again when needed.
    pub fn forget_page(&mut self, page: usize) {
        self.text.remove(&page);
        self.text_asked.remove(&page);
        self.links.remove(&page);
        self.links_asked.remove(&page);
        self.objects.remove(&page);
        self.objects_asked.remove(&page);
    }

    /// Ask for the links of `page` once.
    pub fn need_links(&mut self, engine: &Engine, page: usize) {
        if self.ready() && page < self.page_count && !self.links.contains_key(&page) && self.links_asked.insert(page) {
            engine.request(Request::Links { id: self.id, page });
        }
    }

    /// The size of `page`, or the fallback.
    pub fn size_of(&self, page: usize) -> [f32; 2] {
        self.sizes.get(page).copied().flatten().unwrap_or(self.fallback)
    }

    /// The page's label if the document names it, else its number.
    pub fn label(&self, page: usize) -> String {
        if self.page_shift != 0 {
            let number = page as i64 + 1 - i64::from(self.page_shift);
            // The pages before the printed page 1 (the front matter): their
            // place in the file in roman numerals, as books number them.
            return if number >= 1 { number.to_string() } else { roman(page as u32 + 1) };
        }
        self.labels.get(page).cloned().flatten().unwrap_or_else(|| (page + 1).to_string())
    }

    /// The page with `label` (a document's own numbering), or a number.
    #[cfg(test)]
    pub fn page_by_label(&self, text: &str) -> Option<usize> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if let Some(i) = self.labels.iter().position(|l| l.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(text))) {
            return Some(i);
        }
        let n: usize = text.parse().ok()?;
        (1..=self.page_count).contains(&n).then(|| n - 1)
    }
}

/// `n` (1 and up) in lower-case roman numerals.
pub fn roman(mut n: u32) -> String {
    const DIGITS: [(u32, &str); 13] =
        [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut out = String::new();
    for (value, digits) in DIGITS {
        while n >= value {
            out.push_str(digits);
            n -= value;
        }
    }
    out
}

/// A roman numeral (either case), if `text` is a well-formed one.
pub fn parse_roman(text: &str) -> Option<u32> {
    let text = text.trim().to_ascii_lowercase();
    if text.is_empty() || !text.chars().all(|c| "ivxlcdm".contains(c)) {
        return None;
    }
    let value = |c: char| match c {
        'i' => 1,
        'v' => 5,
        'x' => 10,
        'l' => 50,
        'c' => 100,
        'd' => 500,
        _ => 1000,
    };
    let chars: Vec<i64> = text.chars().map(value).collect();
    let mut n = 0i64;
    for (i, &v) in chars.iter().enumerate() {
        if chars.get(i + 1).is_some_and(|&next| next > v) { n -= v } else { n += v }
    }
    // Only the numeral's own spelling (no "iiii", "vx").
    let n = u32::try_from(n).ok()?;
    (n > 0 && roman(n) == text).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page wanted while a batch is on its way (a position restored deep
    /// in a book) has its batch asked for next, not after every one before.
    #[test]
    fn the_sizes_round_a_wanted_page_come_next() {
        let engine = Engine::start(None);
        let mut doc = DocState::new(1);
        doc.page_count = 1000;
        doc.sizes = vec![None; 1000];
        doc.labels = vec![None; 1000];
        doc.ask_sizes(&engine, 0);
        doc.need_sizes_near(&engine, 700);
        let batch = |start: usize| Event::Sizes { id: 1, start, sizes: vec![Some([600.0, 800.0]); SIZE_BATCH], labels: vec![None; SIZE_BATCH] };
        doc.take(&batch(0), &engine);
        assert_eq!(doc.sizes_next, 640);
        // Then the rest in order.
        doc.take(&batch(640), &engine);
        assert_eq!(doc.sizes_next, 128);
    }

    #[test]
    fn front_matter_is_numbered_in_roman_numerals() {
        assert_eq!(roman(1), "i");
        assert_eq!(roman(4), "iv");
        assert_eq!(roman(16), "xvi");
        assert_eq!(roman(1994), "mcmxciv");
        assert_eq!(parse_roman("XVI"), Some(16));
        assert_eq!(parse_roman("iv"), Some(4));
        assert_eq!(parse_roman("iiii"), None);
        assert_eq!(parse_roman("12"), None);
        let mut doc = DocState::new(1);
        doc.page_count = 40;
        doc.page_shift = 16;
        assert_eq!(doc.label(0), "i");
        assert_eq!(doc.label(15), "xvi");
        assert_eq!(doc.label(16), "1");
        assert_eq!(doc.label(39), "24");
    }

    #[test]
    fn page_text_maps_rectangles_through_the_affine() {
        // An unrotated A4 page: y flipped.
        let text = PageText::new(Arc::new(TextLayout::default()), [1.0, 0.0, 0.0, -1.0, 0.0, 842.0]);
        assert_eq!(text.rect_to_page([72.0, 770.0, 172.0, 794.0]), [72.0, 48.0, 100.0, 24.0]);
        assert_eq!(text.rect_to_page_space([72.0, 48.0, 100.0, 24.0]), [72.0, 770.0, 172.0, 794.0]);
        // Turned 90° clockwise (page x runs down the view).
        let turned = PageText::new(Arc::new(TextLayout::default()), [0.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
        assert_eq!(turned.rect_to_page([10.0, 20.0, 30.0, 50.0]), [20.0, 10.0, 30.0, 20.0]);
        assert_eq!(turned.rect_to_page_space([20.0, 10.0, 30.0, 20.0]), [10.0, 20.0, 30.0, 50.0]);
    }

    #[test]
    fn labels_and_numbers_find_pages() {
        let mut doc = DocState::new(1);
        doc.page_count = 5;
        doc.labels = vec![Some("i".into()), Some("ii".into()), Some("1".into()), None, None];
        assert_eq!(doc.page_by_label("ii"), Some(1));
        assert_eq!(doc.page_by_label("1"), Some(2));
        assert_eq!(doc.page_by_label("5"), Some(4));
        assert_eq!(doc.page_by_label("6"), None);
        assert_eq!(doc.page_by_label(""), None);
        assert_eq!(doc.label(3), "4");
        assert_eq!(doc.label(0), "i");
    }
}
