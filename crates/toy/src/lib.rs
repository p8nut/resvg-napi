//! A tiny library for `napi-gen` to wrap. `crates/toy-napi` binds it with the
//! same generator as the root crate, so the generic half is tested on a crate
//! it was not written for.

use std::fmt;
use std::ops::Deref;
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub mod alt;
mod bag;
mod limits;

/// Generic types, read through one instantiation each by a binding.
pub use bag::{Bag, Gem, Piece, Pouch, Slot};

/// A constant of a private module, re-exported: `toy::MAX_LAYERS` to a
/// caller, `toy.MAX_LAYERS` in JS. `limits::HIDDEN` is not exported.
pub use limits::MAX_LAYERS;
/// Another crate whole, re-exported: the toy binding reaches it through this
/// (`Config::uses`), not as a dependency of its own.
pub use toy_dep;
/// Another crate's enum, re-exported: `toy::Shade` to a caller.
pub use toy_dep::Shade;
/// Effects, generic over what a step holds: `Effect` derefs to a
/// `fx::Chain<Gem>`.
pub use toy_fx as fx;

/// The library's name: a string constant, `toy.NAME`. `alt.NAME` is another.
pub const NAME: &str = "toy";
/// A number constant: `toy.SCALE`.
pub const SCALE: f64 = 0.5;
/// A boolean constant: `toy.STRICT`.
pub const STRICT: bool = true;
/// A `u64` may not fit a JS number: left out.
pub const BIG: u64 = 1 << 60;
/// A struct is no JS value of its own: left out.
pub const ORIGIN: Point = Point { x: 0.0, y: 0.0 };
/// A newtype over `f32` whose `get` is a `const fn`: `toy.HALF`, its `f32`.
pub const HALF: Ratio = Ratio(0.5);

/// A newtype over `f32`, read by its `get`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ratio(f32);

impl Ratio {
    pub const fn get(&self) -> f32 {
        self.0
    }
}

/// Which way a counter counts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Direction {
    #[default]
    Up,
    Down,
}

/// A point in the plane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    /// The two coordinates as an array: a conversion, not data. The toy
    /// binding lists it (`Config::not_data`), or `Point` would stop being a
    /// plain object over it.
    pub fn to_xy(&self) -> [f32; 2] {
        [self.x, self.y]
    }
}

/// How to build a [`Counter`].
#[derive(Clone, Debug)]
pub struct Options {
    /// What the counter is called.
    pub label: String,
    /// How far one tick moves it.
    pub step: f32,
    pub direction: Direction,
    /// How many ticks it takes, at most: a plain `u32`.
    pub limit: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            label: "counter".into(),
            step: 1.0,
            direction: Direction::Up,
            limit: 10,
        }
    }
}

/// An immutable counter, shared behind an `Arc`.
#[derive(Debug)]
pub struct Counter {
    options: Options,
    origin: Point,
    /// Ticks taken before the first: a public field of a shared class, read
    /// only.
    pub head_start: u16,
}

impl Counter {
    pub fn new(options: &Options) -> Arc<Counter> {
        Arc::new(Counter {
            options: options.clone(),
            origin: Point::default(),
            head_start: 2,
        })
    }

    pub fn label(&self) -> &str {
        &self.options.label
    }

    pub fn step(&self) -> f32 {
        match self.options.direction {
            Direction::Up => self.options.step,
            Direction::Down => -self.options.step,
        }
    }

    pub fn direction(&self) -> Direction {
        self.options.direction
    }

    pub fn limit(&self) -> u32 {
        self.options.limit
    }

    pub fn origin(&self) -> &Point {
        &self.origin
    }
}

/// Names counted so far. Unlike [`Counter`] it is `Clone` and changes in
/// place, which is the shape a binding copies on write.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    names: Vec<String>,
    origins: Vec<Origin>,
    entries: Vec<Entry>,
}

/// A kept record, as a database keeps one: plain data with every field
/// public, handed out by [`Tally::entries`] and taken back by value by
/// [`Tally::push_entry`]. Its `key` is a class, so JS reads an `Entry` as a
/// read-only class, and passes an `EntryObject` of the fields' input forms.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Replaced by `push_entry`, whatever it was.
    pub key: Key,
    /// Where its bytes come from: an input enum.
    pub origin: Origin,
    pub index: u32,
    /// Names with a direction, a list of pairs. Never empty: the toy
    /// binding says so (`Config::non_empty`).
    pub names: Vec<(String, Direction)>,
    pub label: String,
    pub direction: Direction,
    /// A number newtype.
    pub min_len: MinLen,
    pub on: bool,
}

impl Tally {
    pub fn new() -> Arc<Tally> {
        Arc::new(Tally::default())
    }

    pub fn push<S: Into<String>>(&mut self, name: S) {
        self.names.push(name.into());
    }

    /// Pushes the file name of `path`, if it has one: a bound in a `where`
    /// clause, `Path` spelled short. JS hands over a string.
    pub fn push_file<P>(&mut self, path: P)
    where
        P: AsRef<Path>,
    {
        if let Some(n) = path.as_ref().file_name() {
            self.names.push(n.to_string_lossy().into_owned());
        }
    }

    pub fn clear(&mut self) {
        self.names.clear();
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn joined(&self) -> String {
        self.names.join(",")
    }

    /// Each name with its place: a list of pairs.
    pub fn pairs(&self) -> Vec<(String, u32)> {
        self.names
            .iter()
            .zip(0..)
            .map(|(n, i)| (n.clone(), i))
            .collect()
    }

    /// The key of the name at `place`: an opaque value, passed back to
    /// [`Tally::named`].
    pub fn key(&self, place: u32) -> Option<Key> {
        ((place as usize) < self.names.len()).then_some(Key(place))
    }

    pub fn named(&self, key: Key) -> Option<&str> {
        self.names.get(key.0 as usize).map(String::as_str)
    }

    /// What a tag names: its own name, or the first one here for `Any`.
    pub fn tag_name<'a>(&'a self, tag: &'a Tag) -> &'a str {
        match tag {
            Tag::Named(n) => n,
            Tag::Any => self.names.first().map_or("", String::as_str),
        }
    }

    /// The key of the first name a filter accepts: borrowed lists in, as
    /// a query is.
    pub fn find(&self, filter: &Filter) -> Option<Key> {
        let place = self.names.iter().position(|n| {
            n.len() >= filter.min_len.0 as usize
                && filter
                    .tags
                    .iter()
                    .any(|t| matches!(t, Tag::Any) || *t == Tag::Named(n))
        })?;
        Some(Key(place as u32))
    }

    /// Keeps where some bytes come from, under a key of its own (keys of
    /// origins count apart from names'): a few keys, held inline.
    pub fn stamp(&mut self, origin: Origin) -> ArrayVec<[Key; 4]> {
        self.origins.push(origin);
        let key = Key(self.origins.len() as u32 - 1);
        ArrayVec {
            items: [key; 4],
            len: 1,
        }
    }

    /// Keeps `bytes` pinned to `path`: the origin no JS value builds, on
    /// the targets that have it.
    #[cfg(unix)]
    pub fn pin(&mut self, path: &str, bytes: &[u8]) -> Key {
        self.origins
            .push(Origin::Pinned(path.into(), Arc::new(bytes.to_vec())));
        Key(self.origins.len() as u32 - 1)
    }

    /// The origin under `key` and how many bytes it holds, if any.
    pub fn origin(&self, key: Key) -> Option<(Origin, u32)> {
        let o = self.origins.get(key.0 as usize)?.clone();
        let len = match &o {
            Origin::Inline(b) => b.as_ref().as_ref().len(),
            Origin::Path(_) => 0,
            #[cfg(unix)]
            Origin::Pinned(_, b) => b.as_ref().as_ref().len(),
        };
        Some((o, len as u32))
    }

    /// The first two keys, in a `Cell`: an array in a generic that is no
    /// inline vector, which no binding lists.
    pub fn first_keys(&self) -> std::cell::Cell<[Key; 2]> {
        std::cell::Cell::new([Key(0), Key(1)])
    }

    /// What a hue names: its own name, or the first one here for `Any`.
    /// The hue is the `alt` module's, which takes it nowhere itself.
    pub fn hue_name(&self, hue: &alt::Hue) -> String {
        match hue {
            alt::Hue::Named(n) => n.clone(),
            alt::Hue::Any => self.names.first().cloned().unwrap_or_default(),
        }
    }

    /// The origins kept, in order.
    pub fn origins(&self) -> &[Origin] {
        &self.origins
    }

    /// Keeps `entry` under a key of its own, which replaces its `key`: a
    /// data type taken by value.
    pub fn push_entry(&mut self, mut entry: Entry) -> Key {
        entry.key = Key(self.entries.len() as u32);
        self.entries.push(entry);
        Key(self.entries.len() as u32 - 1)
    }

    /// The entries kept, in order.
    pub fn entries(&self) -> Vec<Entry> {
        self.entries.clone()
    }

    /// Runs `p` with the joined names' bytes and how many there are: the
    /// data is lent, not returned.
    pub fn with_joined<P, T>(&self, p: P) -> T
    where
        P: FnOnce(&[u8], u32) -> T,
    {
        p(self.joined().as_bytes(), self.names.len() as u32)
    }
}

/// Where some bytes come from: shared bytes, a path, or both. The last is
/// built on some targets only, as a crate gates a variant on a feature.
#[derive(Clone)]
pub enum Origin {
    Inline(Arc<dyn AsRef<[u8]> + Send + Sync>),
    Path(std::path::PathBuf),
    #[cfg(unix)]
    Pinned(std::path::PathBuf, Arc<dyn AsRef<[u8]> + Send + Sync>),
}

impl fmt::Debug for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Inline(_) => f.write_str("Inline"),
            Origin::Path(p) => write!(f, "Path({p:?})"),
            #[cfg(unix)]
            Origin::Pinned(p, _) => write!(f, "Pinned({p:?})"),
        }
    }
}

/// A canvas with a weight: a class beside a number, which no union holds
/// (a variant with several values is an object, whose fields must be
/// `Clone`, and a class is not).
#[derive(Clone, Debug)]
pub enum Weighted {
    Nothing,
    Held(Canvas, u32),
}

/// A few values held inline, up to the array's length, as a small-vector
/// crate holds them: a list to JS. Named as tinyvec's, the generator knowing
/// inline vectors by name.
pub struct ArrayVec<A> {
    items: A,
    len: usize,
}

impl<T, const N: usize> IntoIterator for ArrayVec<[T; N]> {
    type Item = T;
    type IntoIter = std::iter::Take<std::array::IntoIter<T, N>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter().take(self.len)
    }
}

/// A label a step may be checked against: an input enum's shape, but taken
/// only by a method of an enum, which no binding emits.
#[derive(Clone, Debug, PartialEq)]
pub enum Label {
    Unnamed,
    Text(String),
}

/// An opaque key: no public field, `Copy`, printed as a number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key(u32);

impl Key {
    /// The last key: an associated constant of type `Self`, `toy.Key.LAST`.
    pub const LAST: Key = Key(u32::MAX);

    pub fn first() -> Self {
        Key(0)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A tag a filter matches on: a name it borrows, or any.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tag<'a> {
    Named(&'a str),
    Any,
}

/// A shortest length, as a number newtype.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MinLen(pub u16);

impl MinLen {
    /// No shortest length: a number newtype's constant, `toy.MinLen.NONE`.
    pub const NONE: MinLen = MinLen(0);
    /// The type by `Self`.
    pub const WORD: Self = MinLen(4);
    /// A number of its own.
    pub const MAX: u16 = 64;
    /// No JS value.
    pub const HUGE: u64 = 1 << 40;
}

/// What [`Tally::find`] looks for: a list it borrows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Filter<'a> {
    pub tags: &'a [Tag<'a>],
    pub min_len: MinLen,
}

/// The styles a report can take, indexed by [`ReportOptions::style_index`].
pub static STYLES: &[&str] = &["plain", "loud", "quiet"];

/// How wide a report line is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Width {
    /// As long as it needs.
    #[default]
    Auto,
    /// Padded with dots to this many characters.
    Fixed(u8),
}

/// How [`report`] writes its line.
#[derive(Clone, Debug)]
pub struct ReportOptions {
    /// What the line starts with.
    ///
    /// Default: `tally`
    pub title: String,
    /// Which of [`STYLES`] to use. Indexed without a bounds check.
    ///
    /// Default: 0
    pub style_index: u8,
    /// Names counted before the tally's own.
    ///
    /// Default: none
    pub base: Arc<Tally>,
    /// Default: [`Width::Auto`]
    pub width: Width,
    /// The first of the tally's own names written: an opaque key.
    ///
    /// Default: the first
    pub from: Key,
    /// Written after the line as ` xN` unless 1. An `f64`, which JS hands
    /// over as it is: `0.1` stays `0.1`.
    ///
    /// Default: 1
    pub ratio: f64,
    /// Applied to the finished line.
    ///
    /// Default: unchanged
    pub finish: fn(String) -> String,
}

impl Default for ReportOptions {
    fn default() -> Self {
        ReportOptions {
            title: "tally".into(),
            style_index: 0,
            base: Arc::new(Tally::default()),
            width: Width::Auto,
            from: Key::first(),
            ratio: 1.0,
            finish: |s| s,
        }
    }
}

/// One line about `tally`: `title[style]: base names,tally names`.
pub fn report(tally: &Tally, options: &ReportOptions) -> String {
    let names: Vec<&str> = options
        .base
        .names
        .iter()
        .chain(tally.names.iter().skip(options.from.0 as usize))
        .map(String::as_str)
        .collect();
    let style = STYLES[usize::from(options.style_index)];
    let mut line = format!("{}[{style}]: {}", options.title, names.join(","));
    if let Width::Fixed(n) = options.width {
        while line.len() < usize::from(n) {
            line.push('.');
        }
    }
    if options.ratio != 1.0 {
        line.push_str(&format!(" x{}", options.ratio));
    }
    (options.finish)(line)
}

/// Why a [`Vec2`], a [`Canvas`] or an [`alt::Color`] did not parse.
#[derive(Clone, Debug, PartialEq)]
pub enum ParseError {
    /// Nothing to parse.
    Empty,
    /// A part that is not a number.
    BadNumber(String),
    /// A part that is missing.
    Missing { part: &'static str },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Empty => write!(f, "nothing to parse"),
            ParseError::BadNumber(s) => write!(f, "not a number: {s:?}"),
            ParseError::Missing { part } => write!(f, "missing {part}"),
        }
    }
}

/// One number of a separated list.
fn number<T: FromStr>(part: Option<&str>, name: &'static str) -> Result<T, ParseError> {
    let part = part.ok_or(ParseError::Missing { part: name })?.trim();
    part.parse()
        .map_err(|_| ParseError::BadNumber(part.to_string()))
}

/// A vector in the plane: plain data, `Copy`, parsed from `"x,y"` and
/// printed back the same way.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub fn new(x: f32, y: f32) -> Self {
        Vec2 { x, y }
    }

    pub fn zero() -> Self {
        Vec2::default()
    }

    pub fn length(&self) -> f32 {
        self.x.hypot(self.y)
    }

    pub fn scaled(&self, k: f32) -> Self {
        Vec2::new(self.x * k, self.y * k)
    }

    pub fn plus(&self, other: Vec2) -> Self {
        Vec2::new(self.x + other.x, self.y + other.y)
    }

    /// `None` for the zero vector, which has no direction.
    pub fn normalized(&self) -> Option<Self> {
        let l = self.length();
        (l > 0.0).then(|| self.scaled(1.0 / l))
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
    }

    /// `(x, y)`, a pair.
    pub fn parts(&self) -> (f32, f32) {
        (self.x, self.y)
    }

    /// The sum of a slice of vectors: a slice of a plain-data class.
    pub fn sum(all: &[Vec2]) -> Self {
        all.iter().fold(Vec2::zero(), |acc, v| acc.plus(*v))
    }

    /// Adds this vector to each of `all`, in place: a `&mut` slice of a
    /// plain-data class.
    pub fn shift_all(&self, all: &mut [Vec2]) {
        for v in all {
            *v = v.plus(*self);
        }
    }

    /// From another representation of the same data, which nothing maps.
    pub fn from_array(a: [f32; 2]) -> Self {
        Vec2::new(a[0], a[1])
    }

    /// To another representation of the same data, which nothing maps.
    pub fn to_array(&self) -> [f32; 2] {
        [self.x, self.y]
    }
}

impl FromStr for Vec2 {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        if s.trim().is_empty() {
            return Err(ParseError::Empty);
        }
        let mut parts = s.split(',');
        Ok(Vec2::new(
            number(parts.next(), "x")?,
            number(parts.next(), "y")?,
        ))
    }
}

impl fmt::Display for Vec2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{}", self.x, self.y)
    }
}

/// A colour whose channels are private: a class with accessors, not plain
/// data. [`alt::Color`] has its name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    r: u8,
    g: u8,
    b: u8,
}

impl Color {
    /// Black: a fresh `toy.Color` on each read, `toy.Color.BLACK`.
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0 };
    /// How many channels: a number, `toy.Color.CHANNELS`.
    pub const CHANNELS: u8 = 3;
    /// Its name, a string.
    pub const KIND: &str = "rgb";
    /// No JS value.
    pub const BITS: u64 = 24;

    pub fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b }
    }

    /// `None` when a channel is over 255.
    pub fn checked(r: u32, g: u32, b: u32) -> Option<Self> {
        Some(Color::from_rgb(
            r.try_into().ok()?,
            g.try_into().ok()?,
            b.try_into().ok()?,
        ))
    }

    pub fn red(&self) -> u8 {
        self.r
    }

    pub fn set_red(&mut self, r: u8) {
        self.r = r;
    }

    pub fn is_gray(&self) -> bool {
        self.r == self.g && self.g == self.b
    }
}

/// A grid of bytes, owned and written in place.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    width: u32,
    data: Vec<u8>,
}

impl Canvas {
    /// Not held by value: no copy per read, so left out.
    pub const EMPTY: Canvas = Canvas {
        width: 0,
        data: Vec::new(),
    };

    /// `None` when a side is zero.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let len = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        Some(Canvas {
            width,
            data: vec![0; len],
        })
    }

    /// From `"<width>x<height>"`.
    pub fn from_text(text: &str) -> Result<Self, ParseError> {
        if text.trim().is_empty() {
            return Err(ParseError::Empty);
        }
        let mut parts = text.split('x');
        let (w, h) = (
            number(parts.next(), "width")?,
            number(parts.next(), "height")?,
        );
        Canvas::new(w, h).ok_or(ParseError::BadNumber(text.to_string()))
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        u32::try_from(self.data.len()).unwrap_or(u32::MAX) / self.width
    }

    /// Sets every byte to the colour's red channel.
    pub fn fill(&mut self, color: Color) {
        self.data.fill(color.r);
    }

    /// Panics with `why` after writing the first byte: a bug the binding must
    /// turn into a JS error, its `&mut` receiver usable afterwards.
    pub fn smash(&mut self, why: &str) {
        if let Some(b) = self.data.first_mut() {
            *b = b.wrapping_add(1);
        }
        panic!("{why}");
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The byte count. Named like the free [`boom`], and a method all the
    /// same: it keeps its own name in JS, async twin included.
    pub fn boom(&self) -> u32 {
        u32::try_from(self.data.len()).unwrap_or(u32::MAX)
    }

    /// An ink stamped with a fresh `Stamp` named `id`, as wide as the canvas.
    pub fn inked(&self, id: &str) -> Ink {
        Ink::Stamped(Arc::new(Stamp {
            id: id.to_string(),
            size: self.width as f32,
        }))
    }

    /// A copy of the canvas in a frame of its own: a union made, not
    /// borrowed from anything.
    pub fn framed(&self) -> Content {
        Content::Frame(Frame {
            layer: Layer::new("canvas", Vec::new()),
            shades: Vec::new(),
            content: Box::new(Content::Canvas(self.clone())),
            backdrop: None,
            zoom: 1.0,
            weights: Vec::new(),
            tilt: 0,
            serial: 0,
            code: *b"CANV",
        })
    }

    /// A writable view of the bytes, for [`paint`].
    pub fn as_view(&mut self) -> CanvasView<'_> {
        CanvasView {
            width: self.width,
            data: &mut self.data,
        }
    }

    /// A writable view of the last row alone. A second method returning a
    /// `CanvasView`: which one [`paint`] borrows is no longer derived, and
    /// the toy binding names it (`Config::views`).
    pub fn last_row(&mut self) -> CanvasView<'_> {
        let start = self.data.len() - self.width as usize;
        CanvasView {
            width: self.width,
            data: &mut self.data[start..],
        }
    }

    /// The byte count, as `width * height`: behind the `extra` feature,
    /// which the toy binding turns on.
    #[cfg(feature = "extra")]
    pub fn area(&self) -> u32 {
        self.width * self.height()
    }

    /// Behind the `gpu` feature, which the toy binding turns on on wasm
    /// alone: elsewhere, its method is kept and throws.
    #[cfg(feature = "gpu")]
    pub fn glow(&self) -> u32 {
        self.width
    }

    /// The bytes, the canvas consumed.
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }
}

/// A canvas borrowed for writing.
pub struct CanvasView<'a> {
    width: u32,
    data: &'a mut [u8],
}

/// Why [`paint`] refused.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintError {
    /// The point is off the canvas.
    OutOfBounds(f32, f32),
}

impl fmt::Display for PaintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let PaintError::OutOfBounds(x, y) = self;
        write!(f, "{x},{y} is off the canvas")
    }
}

/// Paints the byte at `at` with the colour's red channel, and returns its
/// index.
pub fn paint(view: &mut CanvasView<'_>, at: Vec2, color: Color) -> Result<u32, PaintError> {
    let off = PaintError::OutOfBounds(at.x, at.y);
    if !(at.x >= 0.0 && at.y >= 0.0) {
        return Err(off);
    }
    let width = f64::from(view.width);
    let (x, y) = (f64::from(at.x).floor(), f64::from(at.y).floor());
    let i = y * width + x;
    if x >= width || i >= view.data.len() as f64 {
        return Err(off);
    }
    let i = i as usize;
    view.data[i] = color.r;
    u32::try_from(i).map_err(|_| off)
}

/// A tree of layers and dots, shared behind an `Arc`: its nodes are only
/// ever borrowed from it, the shape a binding projects.
#[derive(Debug)]
pub struct Scene {
    root: Layer,
    /// Dots shared by name, a table of `Arc`s beside the tree.
    marks: Vec<Arc<Dot>>,
    trail: Trail,
    contents: Vec<Content>,
    frames: Vec<Frame>,
    album: Arc<Album>,
    pouch: Arc<Pouch>,
    effect: Arc<Effect>,
    ledgers: Vec<Tally>,
}

impl Scene {
    /// `root` holding the dot `a`, the layer `inner` (dots `b` and `c`, and
    /// the empty layer `empty`), and the dot `d`; and the mark `x`.
    pub fn demo() -> Arc<Scene> {
        let dot = |name: &str, x: f32| {
            Item::Dot(Dot {
                name: name.into(),
                at: Vec2::new(x, 0.0),
            })
        };
        let layer = |name: &str, items| Item::Layer(Box::new(Layer::new(name, items)));
        let frame = Frame {
            layer: Layer::new("framed", vec![dot("f", 5.0)]),
            shades: vec![Shade::Plain, Shade::Named("teal".into())],
            content: Box::new(Content::Layer(Layer::new("inset", vec![dot("i", 7.0)]))),
            backdrop: Some(Box::new(Frame {
                layer: Layer::new("behind", Vec::new()),
                shades: Vec::new(),
                content: Box::new(Content::Empty),
                backdrop: None,
                zoom: 1.0,
                weights: Vec::new(),
                tilt: 0,
                serial: 0,
                code: *b"BACK",
            })),
            zoom: 0.1,
            weights: vec![0.1, 0.2],
            tilt: -3,
            serial: 1 << 60,
            code: *b"wght",
        };
        Arc::new(Scene {
            root: Layer {
                name: "root".into(),
                copies: Copies,
                items: vec![
                    dot("a", 1.0),
                    layer(
                        "inner",
                        vec![dot("b", 2.0), dot("c", 3.0), layer("empty", vec![])],
                    ),
                    dot("d", 4.0),
                ],
            },
            marks: vec![Arc::new(Dot {
                name: "x".into(),
                at: Vec2::new(9.0, 9.0),
            })],
            trail: Trail {
                steps: vec![
                    Step::Jump(Vec2::new(1.0, 0.0)),
                    Step::Line(Vec2::new(1.0, 0.0), Vec2::new(4.0, 0.0)),
                    Step::Stop,
                ],
            },
            contents: vec![
                Content::Empty,
                Content::Canvas(Canvas::new(2, 1).expect("a 2x1 canvas")),
                Content::Frame(frame.clone()),
                Content::Layer(Layer::new("held", vec![dot("h", 6.0)])),
            ],
            frames: vec![frame.clone()],
            album: Arc::new(Album {
                frames: vec![frame],
            }),
            pouch: Arc::new(Pouch::demo("ana")),
            effect: Arc::new(Effect::demo("glow")),
            ledgers: vec![{
                let mut t = Tally::default();
                t.push("kept");
                t
            }],
        })
    }

    pub fn root(&self) -> &Layer {
        &self.root
    }

    /// The shared dots: the mark `x`.
    pub fn marks(&self) -> &[Arc<Dot>] {
        &self.marks
    }

    /// The first item called `name`, depth first.
    pub fn find(&self, name: &str) -> Option<&Item> {
        self.root.find(name)
    }

    /// The way through the scene: a jump to `a`, a line to `d`, a stop.
    pub fn trail(&self) -> &Trail {
        &self.trail
    }

    /// What the scene's slots hold: nothing, a 2x1 canvas, a frame around
    /// the layer `framed` (the dot `f`), and the layer `held` (the dot `h`).
    pub fn contents(&self) -> &[Content] {
        &self.contents
    }

    /// The frames, as a table of values: the one around `framed`.
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// The same frames, behind an `Arc` of their own.
    pub fn album(&self) -> &Arc<Album> {
        &self.album
    }

    /// Ana's pouch, behind an `Arc`: a read-only handle whose members are
    /// its own and its `Bag<Gem>`'s, through `Deref`.
    pub fn pouch(&self) -> &Arc<Pouch> {
        &self.pouch
    }

    /// The glow effect, behind an `Arc`: a read-only handle whose members
    /// are its own and its chain's, a type of another crate, through
    /// `Deref`.
    pub fn effect(&self) -> &Arc<Effect> {
        &self.effect
    }

    /// The ledger at `index`, if there is one: a borrow of a class
    /// (`Tally`), which a binding hands out copied.
    pub fn ledger(&self, index: u32) -> Option<&Tally> {
        self.ledgers.get(index as usize)
    }
}

/// A named chain of effects over gems: no generic of its own, its chain's
/// members reached through `Deref` into `toy_fx`.
#[derive(Debug)]
pub struct Effect {
    name: String,
    chain: fx::Chain<Gem>,
}

impl Effect {
    /// `name`: a tint, a toned tint reading it, a held gem, a blank.
    pub fn demo(name: &str) -> Effect {
        let mut chain = fx::Chain::new(fx::Grid {
            width: 4.0,
            height: 2.0,
        });
        let tint = chain.push(fx::Link {
            act: fx::Act::Tint(fx::Color {
                r: 1.0,
                g: 0.5,
                b: 0.0,
            }),
            inputs: vec![fx::Input::Source],
            target: Some(-1),
            repeat: Some(3),
            keep_alpha: Some(true),
            unit: Some((0.5, 2.0)),
            rate: Some(fx::FxRate { hz: 60.0 }),
        });
        chain.push(fx::Link {
            act: fx::Act::Tone(fx::Tone::Weights([0.25, 0.5, 0.75, 1.0])),
            inputs: vec![tint, fx::Input::Source],
            target: None,
            repeat: None,
            keep_alpha: None,
            unit: None,
            rate: None,
        });
        chain.push(fx::Link {
            act: fx::Act::Hold(Gem { carats: 5 }),
            inputs: Vec::new(),
            target: None,
            repeat: None,
            keep_alpha: None,
            unit: None,
            rate: None,
        });
        chain.push(fx::Link {
            act: fx::Act::Blank,
            inputs: Vec::new(),
            target: None,
            repeat: None,
            keep_alpha: None,
            unit: None,
            rate: None,
        });
        Effect {
            name: name.into(),
            chain,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Deref for Effect {
    type Target = fx::Chain<Gem>;

    fn deref(&self) -> &fx::Chain<Gem> {
        &self.chain
    }
}

/// Frames shared behind an `Arc`: a type no binding lists, handed out as
/// the read-only handle its `Arc` makes it.
#[derive(Debug)]
pub struct Album {
    frames: Vec<Frame>,
}

impl Album {
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// The first frame.
    pub fn cover(&self) -> &Frame {
        &self.frames[0]
    }

    /// Whether `path` names an album file: `AsRef<Path>` spelled short,
    /// which JS hands over as a string.
    pub fn is_album<P: AsRef<Path>>(&self, path: P) -> bool {
        path.as_ref().extension().is_some_and(|e| e == "album")
    }
}

/// A slot's content: a variant may carry a class JS can write (`Canvas`),
/// a value that only partly maps (`Frame`), or a projected class (`Layer`).
#[derive(Clone, Debug)]
pub enum Content {
    Empty,
    Canvas(Canvas),
    Frame(Frame),
    Layer(Layer),
}

/// A layer, framed: its members borrow a projected class, a re-exported
/// enum, and a union.
#[derive(Clone, Debug)]
pub struct Frame {
    layer: Layer,
    shades: Vec<Shade>,
    content: Box<Content>,
    /// Boxed, as a crate keeps a rare member small.
    backdrop: Option<Box<Frame>>,
    zoom: f64,
    weights: Vec<f64>,
    tilt: i16,
    serial: u64,
    code: [u8; 4],
}

impl Frame {
    pub fn layer(&self) -> &Layer {
        &self.layer
    }

    pub fn shades(&self) -> &[Shade] {
        &self.shades
    }

    /// What the frame holds: the layer `inset` (the dot `i`).
    pub fn content(&self) -> &Content {
        &self.content
    }

    /// The frame behind this one, if any.
    pub fn backdrop(&self) -> Option<Box<Frame>> {
        self.backdrop.clone()
    }

    /// An `f64`, read as it is: `0.1`, not the `f32` nearest it.
    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    /// A list of `f64`, read as they are.
    pub fn weights(&self) -> &[f64] {
        &self.weights
    }

    /// An `i16`, widened to a JS number.
    pub fn tilt(&self) -> i16 {
        self.tilt
    }

    /// A `u64` may not fit a JS number: left out, as `BIG` is.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// Four ASCII bytes, an OpenType-like tag: a string in JS once the toy
    /// binding lists `[u8; 4]` (`Config::tag4_types`).
    pub fn code(&self) -> [u8; 4] {
        self.code
    }
}

/// One move of a [`Trail`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Jump(Vec2),
    Line(Vec2, Vec2),
    Stop,
}

impl Step {
    /// Whether this step is the one `label` names: only `Stop` is labelled.
    pub fn labelled(&self, label: &Label) -> bool {
        matches!((self, label), (Step::Stop, Label::Unnamed))
    }
}

/// Steps held as a stream, not a list: its content is what
/// [`Trail::steps`] iterates, the shape a binding hands out as an array.
#[derive(Clone, Debug)]
pub struct Trail {
    steps: Vec<Step>,
}

impl Trail {
    pub fn steps(&self) -> impl Iterator<Item = Step> + '_ {
        self.steps.iter().copied()
    }
}

/// One node of a [`Scene`].
#[derive(Clone, Debug)]
pub enum Item {
    Layer(Box<Layer>),
    Dot(Dot),
}

impl Item {
    pub fn name(&self) -> &str {
        match self {
            Item::Layer(l) => &l.name,
            Item::Dot(d) => &d.name,
        }
    }
}

/// A named list of items.
#[derive(Clone, Debug)]
pub struct Layer {
    name: String,
    items: Vec<Item>,
    // Never read: copying it is what counts.
    #[allow(dead_code)]
    copies: Copies,
}

impl Layer {
    fn new(name: &str, items: Vec<Item>) -> Self {
        Layer {
            name: name.into(),
            items,
            copies: Copies,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The first item, if any.
    pub fn first(&self) -> Option<&Item> {
        self.items.first()
    }

    fn find(&self, name: &str) -> Option<&Item> {
        self.items.iter().find_map(|i| match i {
            _ if i.name() == name => Some(i),
            Item::Layer(l) => l.find(name),
            Item::Dot(_) => None,
        })
    }
}

/// Counts the copies of what holds it, process-wide: [`copies`] reads the
/// count. A binding that borrows a value from its owner makes none.
#[derive(Debug)]
struct Copies;

static COPIES: AtomicU32 = AtomicU32::new(0);

impl Clone for Copies {
    fn clone(&self) -> Self {
        COPIES.fetch_add(1, Ordering::Relaxed);
        Copies
    }
}

/// How many times a [`Layer`] was copied so far.
pub fn copies() -> u32 {
    COPIES.load(Ordering::Relaxed)
}

/// A named point.
#[derive(Clone, Debug)]
pub struct Dot {
    name: String,
    at: Vec2,
}

impl Dot {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn at(&self) -> Vec2 {
        self.at
    }
}

/// How many dots `item` holds, itself included.
pub fn count(item: &Item) -> u32 {
    match item {
        Item::Dot(_) => 1,
        Item::Layer(l) => l.items.iter().map(count).sum(),
    }
}

/// `None` for an empty layer: nothing to visit.
pub fn visit(item: &Item) -> Option<()> {
    match item {
        Item::Layer(l) if l.items.is_empty() => None,
        _ => Some(()),
    }
}

/// Mixes `rounds` times: a call slow enough to keep a worker thread busy
/// while another waits behind it.
pub fn spin(rounds: u32) -> u32 {
    let mut x: u32 = 0x9e37_79b9;
    for i in 0..rounds {
        x = std::hint::black_box(x.rotate_left(5) ^ i).wrapping_mul(0x0100_0193);
    }
    x
}

/// Panics with `why`: a bug the binding must turn into a JS error.
pub fn boom(why: &str) -> u32 {
    panic!("{why}");
}

/// A definition named by its id and shared by whatever uses it, which no
/// method returns: a union carries it, and that is the only way to it.
#[derive(Debug)]
pub struct Stamp {
    id: String,
    size: f32,
}

impl Stamp {
    /// The name a use refers to it by.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn size(&self) -> f32 {
        self.size
    }
}

/// What a mark is inked with: plain, or a stamp it shares.
#[derive(Debug)]
pub enum Ink {
    Plain,
    Stamped(Arc<Stamp>),
}

/// Respells a word: what a [`Lookup`] borrows, as a trait object. `Send +
/// Sync`, so a lookup crosses to another thread.
pub trait Speller: Send + Sync {
    /// `word` respelled, or `None` to keep it.
    fn spell(&self, word: &str) -> Option<String>;
}

/// Keeps every word: the speller a [`Lookup`] borrows by default.
struct Keep;

impl Speller for Keep {
    fn spell(&self, _: &str) -> Option<String> {
        None
    }
}

/// Writes every word in capitals, after a prefix: a speller shared behind
/// an `Arc`.
#[derive(Debug, Default)]
pub struct Upper {
    prefix: String,
}

impl Upper {
    pub fn new() -> Arc<Upper> {
        Arc::default()
    }

    /// The prefix made only once it is needed: a zero-input closure, which
    /// JS hands its result instead.
    pub fn prefixed(prefix: impl FnOnce() -> String) -> Arc<Upper> {
        Arc::new(Upper { prefix: prefix() })
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }
}

impl Speller for Upper {
    fn spell(&self, word: &str) -> Option<String> {
        Some(format!("{}{}", self.prefix, word.to_uppercase()))
    }
}

/// The words a [`Dictionary`] respells, as `from=to` pairs.
#[derive(Debug, Default)]
pub struct Words {
    pairs: Vec<(String, String)>,
}

impl Words {
    /// The `from=to` pairs of `text`, separated by spaces: anything else is
    /// skipped.
    pub fn new(text: &str) -> Arc<Words> {
        let pairs = text
            .split_whitespace()
            .filter_map(|p| p.split_once('='))
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        Arc::new(Words { pairs })
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

type Load = Box<dyn FnOnce() -> Arc<Words> + Send>;

/// Respells the words it knows, loaded the first time it spells: a speller
/// over data loaded lazily, shared behind an `Arc`.
pub struct Dictionary {
    words: OnceLock<Arc<Words>>,
    load: Mutex<Option<Load>>,
}

impl Dictionary {
    /// Loads its words with `load`, once, the first time it spells.
    pub fn new<W: Into<Arc<Words>>>(load: impl FnOnce() -> W + Send + 'static) -> Arc<Dictionary> {
        Arc::new(Dictionary {
            words: OnceLock::new(),
            load: Mutex::new(Some(Box::new(move || load().into()))),
        })
    }

    /// Over words loaded already, shared rather than copied.
    pub fn of(words: Arc<Words>) -> Arc<Dictionary> {
        Arc::new(Dictionary {
            words: OnceLock::from(words),
            load: Mutex::new(None),
        })
    }

    /// Whether its words are loaded.
    pub fn loaded(&self) -> bool {
        self.words.get().is_some()
    }

    fn words(&self) -> &Words {
        self.words.get_or_init(|| {
            let load = self.load.lock().unwrap_or_else(|e| e.into_inner()).take();
            load.map_or_else(Arc::default, |l| l())
        })
    }
}

impl Speller for Dictionary {
    fn spell(&self, word: &str) -> Option<String> {
        let pairs = &self.words().pairs;
        pairs
            .iter()
            .find(|(a, _)| a == word)
            .map(|(_, b)| b.clone())
    }
}

/// How [`respell`] goes: an option struct borrowing a trait object, as a
/// resolver is borrowed for one parse.
pub struct Lookup<'a> {
    /// The speller each word goes through.
    ///
    /// Default: keeps every word
    pub speller: &'a dyn Speller,
    /// Words shorter than this are kept.
    ///
    /// Default: 0
    pub min_len: u32,
}

impl Default for Lookup<'_> {
    fn default() -> Self {
        Lookup {
            speller: &Keep,
            min_len: 0,
        }
    }
}

/// `text`, each word respelled by `lookup`'s speller.
pub fn respell(text: &str, lookup: &Lookup) -> String {
    text.split_whitespace()
        .map(|w| match w.len() < lookup.min_len as usize {
            true => w.to_string(),
            false => lookup.speller.spell(w).unwrap_or_else(|| w.to_string()),
        })
        .collect::<Vec<_>>()
        .join(" ")
}
