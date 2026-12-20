use serde::{Deserialize, Serialize};

use crate::models::region::RegionCoordinate;

#[derive(Debug, Serialize, Deserialize)]
pub struct Coordinate {
    pub query_id: String,
    pub query_name: String,
    pub query_type: String,
    pub rcv: Vec<RegionCoordinate>,
    #[serde(default = "default_strand")]
    pub strand: String,
    #[serde(default, skip_serializing_if = "crate::read::is_zero")]
    pub offset: i64,
}

fn default_strand() -> String {
    "pos".to_string()
}
