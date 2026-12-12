//! Small, serde-only netlist contract shared by the bridge and MCP tools.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Point { pub x: f64, pub y: f64 }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoundingBox { pub x: f64, pub y: f64, pub width: f64, pub height: f64 }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pin {
    pub id: Option<String>,
    pub name: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub net: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Component {
    pub id: String,
    #[serde(rename = "type")]
    pub component_type: String,
    pub value: Option<Value>,
    #[serde(default)]
    pub properties: serde_json::Map<String, Value>,
    pub rotation: Option<f64>,
    pub origin: Option<Point>,
    pub bounding_box: Option<BoundingBox>,
    #[serde(default)]
    pub pins: Vec<Pin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Wire {
    pub from: String,
    pub to: String,
    pub color: Option<String>,
    #[serde(default)]
    pub path: Vec<Point>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Netlist {
    #[serde(default)]
    pub components: Vec<Component>,
    #[serde(default)]
    pub wires: Vec<Wire>,
    pub viewport: Option<BoundingBox>,
    pub viewport_changed: Option<bool>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

pub fn parse_netlist(text: &str) -> Result<Netlist, serde_json::Error> {
    serde_json::from_str(text)
}

#[cfg(test)]
mod tests {
    use super::parse_netlist;

    #[test]
    fn parses_components_pins_screen_coordinates_and_wires() {
        let input = r#"{
          "components":[{"id":"r1","type":"Resistor","value":220,"rotation":90,
            "properties":{"resistance":220,"tolerance":5},
            "origin":{"x":120.5,"y":80.0},"bounding_box":{"x":100,"y":60,"width":40,"height":20},
            "pins":[{"id":"p1","name":"1","x":100.5,"y":70,"net":"n1"}]}],
          "wires":[{"from":"r1.1","to":"led.a","color":"red","path":[{"x":100.5,"y":70}]}],
          "viewport":{"x":10,"y":20,"width":400,"height":300},"viewport_changed":false
        }"#;
        let parsed = parse_netlist(input).unwrap();
        assert_eq!(parsed.components.len(), 1);
        assert_eq!(parsed.components[0].component_type, "Resistor");
        assert_eq!(parsed.components[0].properties["resistance"], 220);
        assert_eq!(parsed.components[0].pins[0].x, Some(100.5));
        assert_eq!(parsed.wires[0].from, "r1.1");
        assert_eq!(parsed.wires[0].path[0].y, 70.0);
    }

    #[test]
    fn rejects_malformed_netlist_json() {
        assert!(parse_netlist("{not json}").is_err());
    }
}
