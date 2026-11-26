//! A2UI v1.0 (https://a2ui.org): agents describe a UI as declarative JSON
//! messages and this renderer draws it from native components.
//!
//! What is implemented, against `specification/v1_0` of the A2UI repository:
//!
//! - **Messages** ([`message`]): `createSurface`, `updateComponents`,
//!   `updateDataModel`, `deleteSurface`, `callRendererFunction` and
//!   `agentFunctionResponse` from the agent; `action`, `error` and
//!   `rendererFunctionResponse` back. `callAgentFunction` is never sent,
//!   because every function of the declared catalog runs here.
//! - **The basic catalog** ([`catalog`]): all 18 components and 14 functions,
//!   with strict validation, `@checks`, `@accessibility`, `@metadata`,
//!   `@catalogId` resolution and no fallback when a component has no catalog.
//! - **Data model** ([`data`], [`surface`]): JSON Pointer paths, relative
//!   paths in a template's collection scope, two-way binding, `sendDataModel`.
//! - **Functions** ([`functions`], [`regex_dialect`]): `formatString`
//!   interpolation, the A2UI regex dialect with its safety check, `@index`.
//! - **Transport** ([`transport`]): how the messages travel in a conversation.
//! - **Session** ([`session`]): surfaces per conversation, rebuilt from the
//!   transcript, and the messages the renderer owes the agent.
//!
//! The GPUI view is `autopilot_chat::widgets::a2ui`; everything else here is
//! pure and unit tested.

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
pub use transport::{layout, Piece, AGENT_INSTRUCTIONS};
