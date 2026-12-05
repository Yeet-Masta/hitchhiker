//! Concrete [`VideoBackend`](crate::VideoBackend) implementations.
//!
//! Each backend lives in its own module and keeps its third-party types
//! private. Nothing outside a backend's module may name them.

#[cfg(feature = "gstreamer")]
pub mod ivp;
pub mod null;
#[cfg(feature = "oxivideo")]
pub mod oxi;
