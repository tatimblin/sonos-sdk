//! The HTTP server that receives UPnP NOTIFY requests, and the router that hands each one
//! to the subscription it belongs to.

mod router;
mod server;

pub(crate) use router::{EventRouter, NotificationPayload};
pub(crate) use server::CallbackServer;

#[cfg(test)]
mod end_to_end_tests;
