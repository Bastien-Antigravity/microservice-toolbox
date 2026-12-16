// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Core microservice-toolbox module: lib.rs.
//
// DATA FLOW:
// Callers -> lib.rs -> Processed Output
//
// KEY PARAMETERS:
// - Standard module parameters.
// -----------------------------------------------------------------------------

#[cfg(feature = "business")]
pub mod business;
pub mod config;
#[cfg(feature = "transport")]
pub mod conn_manager;
pub mod connectivity;
pub mod lifecycle;
#[cfg(feature = "transport")]
pub mod network;
pub mod serializers;
pub mod utils;
#[cfg(feature = "messaging")]
pub mod messaging;
#[cfg(feature = "teleremote")]
pub mod teleremote;
#[cfg(feature = "notification")]
pub mod notification;
pub mod version;
#[cfg(feature = "observability")]
pub mod contracts;
#[cfg(feature = "observability")]
pub mod spec;
#[cfg(feature = "observability")]
pub mod trace;
#[cfg(feature = "observability")]
pub mod wiretap;

// Re-export logger at crate root for 100% parity with Go and Python
pub use utils::logger;


