//! Effects over a toy scene's pieces, generic over what an act holds: a
//! crate `toy` re-exports as `toy::fx`, the shape of a crate re-exporting
//! another whose names clash with its own. Its `Color` is not the toy's,
//! and its `Grid` is not `toy_dep`'s: a binding keys them by the module
//! (`fx::Color`), the rest by name.

#![forbid(unsafe_code)]

/// A colour of fx's own, in floats: `toy::Color` is another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

/// The area an effect draws over: `toy_dep::Grid` is another.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grid {
    pub width: f32,
    pub height: f32,
}

/// How often an act runs: a name of fx's own that starts with the
/// namespace's (`fx.FxRate`, not `fx.Rate`). Not `Copy`: an optional
/// field of a `Copy` object type is cloned, which clippy refuses.
#[derive(Clone, Debug, PartialEq)]
pub struct FxRate {
    pub hz: f32,
}

/// How an act tones what it reads: four weights (a fixed-size array), or
/// gray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Weights([f32; 4]),
    Gray,
}

/// What a link reads: the source, or an earlier link's result, by index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Source,
    Result(usize),
}

/// One act: a tint, a tone (itself a union), a held `I`, or nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Act<I> {
    Tint(Color),
    Tone(Tone),
    Hold(I),
    Blank,
}

/// An act and the inputs it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Link<I> {
    pub act: Act<I>,
    pub inputs: Vec<Input>,
    /// Where the act centres, or the middle: an optional integer.
    pub target: Option<i32>,
    /// How many times it repeats, or once.
    pub repeat: Option<u8>,
    /// Whether it keeps alpha, or as the act decides.
    pub keep_alpha: Option<bool>,
    /// Its unit, or the grid's: an optional pair.
    pub unit: Option<(f32, f32)>,
    /// How often it runs, or once.
    pub rate: Option<FxRate>,
}

/// Links over a grid, each reading earlier ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Chain<I> {
    pub grid: Grid,
    links: Vec<Link<I>>,
}

impl<I> Chain<I> {
    /// No links, over `grid`.
    pub fn new(grid: Grid) -> Self {
        Self {
            grid,
            links: Vec::new(),
        }
    }

    /// Adds `link`, returning the input that reads its result.
    pub fn push(&mut self, link: Link<I>) -> Input {
        self.links.push(link);
        Input::Result(self.links.len() - 1)
    }

    pub fn links(&self) -> &[Link<I>] {
        &self.links
    }

    /// How many links.
    pub fn len(&self) -> u32 {
        self.links.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }
}
