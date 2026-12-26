//! Port of FFDec 26.5.0's AS3 decompiler pipeline, written from the Java
//! sources in `jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/src`:
//!
//! * `AVM2Code.toGraphTargetItems` — instructions → item tree (`translate`)
//! * `Graph.printGraph` — item tree → structured statements (`graph`)
//! * `ActionScript3Parser` — statements → declarations / source (`parse`)
//!
//! Each module names the Java class it mirrors. The pre-existing
//! `fold`/`structure` pipeline stays the default until this one matches it on
//! the reference corpus.

pub mod behav;
pub mod deltas;
pub mod ecma;
pub mod equal;
pub mod graph;
pub mod item;
pub mod loops;
pub mod names;
pub mod part;
pub mod render;
pub mod stack;
pub mod throwstates;
pub mod translate;
pub mod value;
pub mod writer;
