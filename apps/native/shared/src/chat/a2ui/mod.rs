//! A2UI v1.0 (https://a2ui.org), against `specification/v1_0` of the A2UI repository.

pub mod catalog;
pub mod data;
pub mod functions;
pub mod inputs;
pub mod media;
pub mod message;
pub mod regex_dialect;
pub mod session;
pub mod surface;
pub mod transport;

pub use catalog::BASIC_CATALOG_ID;
pub use message::VERSION;
pub use session::{Entry, Session};
pub use surface::{Kind, Node, Surface};
pub use transport::{layout, Piece};
