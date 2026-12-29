// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Core microservice-toolbox module: mod.rs.
//
// DATA FLOW:
// Callers -> mod.rs -> Processed Output
//
// KEY PARAMETERS:
// - Standard module parameters.
// -----------------------------------------------------------------------------

pub mod errors;
pub mod manager;
pub mod connection;
pub mod safesock_ffi;

pub use manager::{ConnectionMode, NetworkManager, ReconnectMode, new_network_manager};
pub use connection::{ManagedConnection, TransportConn, TransportWriteError};
pub use errors::Error;
