//! The HTTP server that receives UPnP NOTIFY requests, and the router that hands each one
//! to the subscription it belongs to.

mod router;
mod server;

pub use router::{EventRouter, NotificationPayload};
pub use server::CallbackServer;
