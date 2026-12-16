//! ESSENTIAL PROCESS:
//! Public facade for the microservice-toolbox Rust OpenMFE specification, Exchange
//! Contract extraction, dynamic AppConfig resolution, and web-interface publisher
//! subsystem, preserving 100% backward-compatible `microservice_toolbox::spec::*` exports.
//!
//! DATA FLOW:
//! 1. Submodules (models, contracts_extract, builder, publisher) -> Flat crate re-exports
//! 2. External services import `microservice_toolbox::spec::*` without path changes
//!
//! KEY PARAMETERS:
//! - models: ServiceSpec, ExchangeContract, ContractsEnvelope, and topology structs.
//! - contracts_extract: Protobuf and Cap'n Proto IDL operation extractors.
//! - builder: Fail-fast ServiceSpec builder and Docker MFE URL resolver.
//! - publisher: Sync, background, and LifecycleManager-wired spec registration.

pub mod builder;
pub mod contracts_extract;
pub mod models;
pub mod publisher;

//-----------------------------------------------------------------------------------------------
pub use builder::{build_spec_from_config, resolve_mfe_url};
pub use contracts_extract::{
    build_contracts_envelope, display_address, extract_capnp_operations, extract_proto_operations,
    new_contracts_envelope, new_contracts_envelope_with_options, read_schema_file,
    resolve_contract_port,
};
pub use models::{
    CanvasSpec, ContractOperation, ContractPeer, ContractsEnvelope, DependencySpec,
    ExchangeContract, HealthSpec, ProtocolSpec, ServiceSpec,
};
pub use publisher::{
    publish, publish_service_spec, publish_service_spec_sync, publish_with_lifecycle,
};
