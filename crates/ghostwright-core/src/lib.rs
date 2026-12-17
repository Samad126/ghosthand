//! Core types and traits for Ghostwright — an open-source computer-use agent.

pub mod a11y;
pub mod action;
pub mod api;
pub mod audio;
pub mod config;
pub mod confirm;
pub mod decide;
pub mod desktop;
pub mod error;
pub mod event;
pub mod executor;
pub mod frame;
pub mod geometry;
pub mod grammar;
pub mod mock;
pub mod model;
pub mod monitors;
pub mod overlay;
pub mod paths;
pub mod platform;
pub mod safety;
pub mod secrets;
pub mod sse;
pub mod timing;
pub mod tools;

pub use action::{Action, ActionOutcome, MouseButton};
pub use config::{Config, ProviderKind, SpeedProfile};
pub use error::{Error, Result};
pub use frame::{EncodedImage, Frame};
pub use geometry::{Point, Rect, ScreenInfo};
