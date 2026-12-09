//! Generic types, and a plain one that derefs to an instantiation of them:
//! the shape of a crate generic over what one variant holds. A binding reads
//! each as the one instantiation it names (`Config::instantiate`).

use std::ops::Deref;

/// A gem: what a [`Pouch`]'s bag holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gem {
    pub carats: u32,
}

/// Pieces, each with a weight, generic over what a held piece is.
#[derive(Clone, Debug, PartialEq)]
pub struct Bag<T> {
    label: String,
    slots: Vec<Slot<T>>,
}

/// One slot of a bag: its piece and its weight.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot<T> {
    pub piece: Piece<T>,
    pub weight: f64,
}

/// A piece: a pebble, or one of the bag's `T`.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece<T> {
    Pebble(u32),
    Held(T),
}

impl<T> Bag<T> {
    /// An empty bag called `label`.
    pub fn new(label: &str) -> Self {
        Self {
            label: label.into(),
            slots: Vec::new(),
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Adds a piece of `weight`, returning how many the bag holds.
    pub fn push(&mut self, piece: Piece<T>, weight: f64) -> u32 {
        self.slots.push(Slot { piece, weight });
        self.len()
    }

    pub fn slots(&self) -> &[Slot<T>] {
        &self.slots
    }

    pub fn len(&self) -> u32 {
        self.slots.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The same bag holding something else: another instantiation, which
    /// a binding of one leaves out.
    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> Bag<U> {
        let slots = self.slots.into_iter().map(|s| Slot {
            piece: match s.piece {
                Piece::Pebble(n) => Piece::Pebble(n),
                Piece::Held(t) => Piece::Held(f(t)),
            },
            weight: s.weight,
        });
        Bag {
            label: self.label,
            slots: slots.collect(),
        }
    }
}

impl Bag<Gem> {
    /// The carats of every gem held.
    pub fn carats(&self) -> u32 {
        self.slots
            .iter()
            .map(|s| match s.piece {
                Piece::Held(g) => g.carats,
                Piece::Pebble(_) => 0,
            })
            .sum()
    }
}

impl Bag<u8> {
    /// Another instantiation's method: not on a `Bag<Gem>`.
    pub fn bytes(&self) -> u32 {
        self.len()
    }
}

/// A bag of gems with an owner: no generic of its own, its bag's members
/// reached through `Deref`.
#[derive(Debug)]
pub struct Pouch {
    owner: String,
    bag: Bag<Gem>,
}

impl Pouch {
    /// `owner`'s pouch: a gem of 3 carats, a pebble, a gem of 2.
    pub fn demo(owner: &str) -> Pouch {
        let mut bag = Bag::new("gems");
        bag.push(Piece::Held(Gem { carats: 3 }), 0.5);
        bag.push(Piece::Pebble(7), 2.0);
        bag.push(Piece::Held(Gem { carats: 2 }), 0.25);
        Pouch {
            owner: owner.into(),
            bag,
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }
}

impl Deref for Pouch {
    type Target = Bag<Gem>;

    fn deref(&self) -> &Bag<Gem> {
        &self.bag
    }
}
