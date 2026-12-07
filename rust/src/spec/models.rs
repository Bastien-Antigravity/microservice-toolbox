//! ESSENTIAL PROCESS:
//! Defines the declarative data models for microservice OpenMFE specifications,
//! dependency topology edges, health checks, canvas hints, and Exchange Contracts
//! serialized between Rust services and web-interface.
//!
//! DATA FLOW:
//! 1. Microservice metadata -> ServiceSpec / ExchangeContract structs
//! 2. Serde JSON serialization -> POST /api/v1/register & /api/v1/contracts
//!
//! KEY PARAMETERS:
//! - ServiceSpec: Top-level microservice descriptor published to web-interface.
//! - ExchangeContract: Typed wire-protocol contract with peers and operations.
//! - ContractsEnvelope: Reliable UTC-stamped wrapper for runtime contract feeds.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProtocolSpec {
    pub r#type: String,
    pub port: i32,
    pub framing: String,
    pub description: String,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DependencySpec {
    pub target: String,
    pub proto: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(rename = "exchangeId", default, skip_serializing_if = "String::is_empty")]
    pub exchange_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HealthSpec {
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub r#type: String,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub port: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(rename = "timeoutMs", default, skip_serializing_if = "is_zero_i32")]
    pub timeout_ms: i32,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CanvasSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(rename = "preferredSlot", default, skip_serializing_if = "String::is_empty")]
    pub preferred_slot: String,
    #[serde(rename = "preferredX", default, skip_serializing_if = "is_zero_f64")]
    pub preferred_x: f64,
    #[serde(rename = "preferredY", default, skip_serializing_if = "is_zero_f64")]
    pub preferred_y: f64,
    #[serde(rename = "particleProto", default, skip_serializing_if = "Vec::is_empty")]
    pub particle_proto: Vec<String>,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContractPeer {
    pub service: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContractOperation {
    pub name: String,
    pub kind: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ExchangeContract {
    pub id: String,
    pub r#type: String,
    #[serde(rename = "tabLabel", default, skip_serializing_if = "String::is_empty")]
    pub tab_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub direction: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub transport: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub port: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub framing: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<ContractPeer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ContractOperation>,
    #[serde(rename = "schemaFormat", default, skip_serializing_if = "String::is_empty")]
    pub schema_format: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema: String,
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContractsEnvelope {
    pub service: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    pub reliable: bool,
    pub exhaustive: bool,
    #[serde(rename = "generatedAt")]
    pub generated_at: String,
    pub source: String,
    pub contracts: Vec<ExchangeContract>,
}

//-----------------------------------------------------------------------------------------------
fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_default_health(h: &Option<HealthSpec>) -> bool {
    h.is_none()
}

fn is_empty_canvas(c: &Option<CanvasSpec>) -> bool {
    match c {
        None => true,
        Some(cv) => {
            cv.icon.is_empty()
                && cv.color.is_empty()
                && cv.preferred_slot.is_empty()
                && cv.preferred_x == 0.0
                && cv.preferred_y == 0.0
                && cv.particle_proto.is_empty()
        }
    }
}

//-----------------------------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceSpec {
    pub name: String,
    pub tag: String,
    pub url: String,
    #[serde(rename = "navTitle")]
    pub nav_title: String,
    pub layer: String,
    pub category: String,
    pub priority: i32,
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(rename = "requiresAuth")]
    pub requires_auth: bool,
    pub capability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brain_id: Option<String>,
    #[serde(rename = "desc")]
    pub description: String,
    pub protocol: String,
    pub framing: String,
    #[serde(rename = "docLink")]
    pub doc_link: String,
    #[serde(rename = "navRoute", default, skip_serializing_if = "String::is_empty")]
    pub nav_route: String,
    #[serde(default, skip_serializing_if = "is_default_health")]
    pub health: Option<HealthSpec>,
    #[serde(default, skip_serializing_if = "is_empty_canvas")]
    pub canvas: Option<CanvasSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<DependencySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<ProtocolSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<ExchangeContract>,
    #[serde(rename = "flowDiagram")]
    pub flow_diagram: Vec<String>,
    #[serde(rename = "dataStructure")]
    pub data_structure: HashMap<String, serde_json::Value>,
    #[serde(rename = "sdkLang")]
    pub sdk_lang: String,
    #[serde(rename = "sourceCode")]
    pub source_code: String,
}

impl Default for ServiceSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            tag: String::new(),
            url: String::new(),
            nav_title: String::new(),
            layer: String::new(),
            category: String::new(),
            priority: 100,
            icon: "fa-cubes".to_string(),
            color: String::new(),
            requires_auth: false,
            capability: String::new(),
            brain_id: None,
            description: String::new(),
            protocol: String::new(),
            framing: String::new(),
            doc_link: String::new(),
            nav_route: String::new(),
            health: None,
            canvas: None,
            dependencies: Vec::new(),
            protocols: Vec::new(),
            contracts: Vec::new(),
            flow_diagram: Vec::new(),
            data_structure: HashMap::new(),
            sdk_lang: "language-rust".to_string(),
            source_code: String::new(),
        }
    }
}
