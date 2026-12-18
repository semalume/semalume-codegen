//! Semalume code generator: compiles sealed PARG/classification artifacts into
//! standalone Rust source for tokenization and semantic classification.
//!
//! The generated module has no dependencies beyond `std` and emits explicit
//! `Unsupported { construct, .. }` errors for constructs outside the accepted
//! subset (both at generation time and for runtime parser recovery).

pub mod artifact;
pub mod canonical;
pub mod codegen;
pub mod error;
pub mod regex_subset;

pub use codegen::{generate, load_request, CodegenRequest, LanguageSource};
pub use error::CodegenError;
