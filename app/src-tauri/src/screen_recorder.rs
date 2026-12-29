//! What is recorded of the screen, in the terms that its file needs (film.rs).

use std::sync::Arc;

/// Of a picture, in pixels. Both are even, as the encoder wants them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

/// Where the picture is now, in ms from the beginning of its part. None when its meeting is over.
pub type Clock = Arc<dyn Fn() -> Option<u64> + Send + Sync>;
