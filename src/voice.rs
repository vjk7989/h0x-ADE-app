//! Voice typing, the app's side: the speech models and their downloads.

// Nothing calls this until Settings -> Voice (V-4), which removes this line.
#![allow(dead_code)]

pub mod download;
pub mod models;
