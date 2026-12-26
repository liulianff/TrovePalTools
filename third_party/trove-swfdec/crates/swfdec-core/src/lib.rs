//! `swfdec-core` — byte-faithful SWF container parsing in Rust.
//!
//! The model is "raw bytes + on-demand decoding": opening a file only
//! splits it into header and tags, keeping every tag body verbatim.
//! Field-level decoders (images, shapes, scripts, ...) are pure functions
//! over those bodies, added incrementally in later milestones.

pub mod bitio;
pub mod buttons;
pub mod container;
pub mod error;
pub mod filters;
pub mod fonts;
pub mod gfx;
pub mod harman;
pub mod images;
pub mod placeobject;
pub mod shapes;
pub mod swf;
pub mod tags;
pub mod texts;
pub mod types;

pub use container::{Compression, Header};
pub use error::{Error, Result};
pub use swf::Swf;
pub use tags::{Tag, Timeline};
pub use types::Rect;
