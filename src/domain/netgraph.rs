//! Electrical node graph over a netlist.
//!
//! Two pins are on the same electrical node when a wire joins them **or** when a
//! breadboard joins them internally. Both features (redundant-wire suppression
//! and the linter) need exactly this notion of connectivity, so it lives here
//! once, as a union-find over `(component, pin)` pairs.

use std::collections::HashMap;

use crate::domain::breadboard::{bus_for_pin, BreadboardSize, Bus};
use crate::domain::circuit::Netlist;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NodeKey {
    pub component: String,
    pub pin: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub component_index: usize,
    pub pin_index: usize,
    pub component: String,
    pub pin: String,
}

/// Split `"R1.a"` into `("R1", "a")` using the last dot, because component ids
/// may themselves contain dots.
pub fn split_endpoint(spec: &str) -> Option<(&str, &str)> {
    let spec = spec.trim();
    let (component, pin) = spec.rsplit_once('.')?;
    if component.is_empty() || pin.is_empty() {
        return None;
    }
    Some((component, pin))
}

/// Resolve a `"component.pin"` reference against the netlist.
pub fn resolve_endpoint(netlist: &Netlist, spec: &str) -> Result<Endpoint, String> {
    let (component_ref, pin_ref) = split_endpoint(spec)
        .ok_or_else(|| format!("endpoint '{spec}' is not 'component.pin'"))?;
    let lower_component = component_ref.to_lowercase();
    let lower_pin = pin_ref.to_lowercase();

    let component_index = netlist
        .components
        .iter()
        .position(|c| c.id == component_ref)
        .or_else(|| {
            netlist
                .components
                .iter()
                .position(|c| c.id.to_lowercase() == lower_component)
        })
        .or_else(|| {
            netlist
                .components
                .iter()
                .position(|c| c.id.to_lowercase().ends_with(&lower_component))
        })
        .ok_or_else(|| format!("no component matches '{component_ref}'"))?;

    let component = &netlist.components[component_index];
    let pin_index = component
        .pins
        .iter()
        .position(|p| p.name == pin_ref)
        .or_else(|| {
            component
                .pins
                .iter()
                .position(|p| p.name.to_lowercase() == lower_pin)
        })
        .or_else(|| {
            component
                .pins
                .iter()
                .position(|p| p.id.as_deref() == Some(pin_ref))
        })
        .or(if component.pins.len() == 1 { Some(0) } else { None })
        .ok_or_else(|| {
            format!(
                "component '{}' has no pin '{pin_ref}' (pins: {})",
                component.id,
                component
                    .pins
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;

    Ok(Endpoint {
        component_index,
        pin_index,
        component: component.id.clone(),
        pin: component.pins[pin_index].name.clone(),
    })
}

pub struct NetGraph {
    nodes: Vec<NodeKey>,
    index: HashMap<(String, String), usize>,
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl NetGraph {
    pub fn build(netlist: &Netlist) -> Self {
        let mut nodes = Vec::new();
        let mut index: HashMap<(String, String), usize> = HashMap::new();
        for component in &netlist.components {
            for pin in &component.pins {
                let key = (
                    component.id.clone(),
                    pin.name.to_lowercase(),
                );
                if index.contains_key(&key) {
                    continue;
                }
                index.insert(key, nodes.len());
                nodes.push(NodeKey {
                    component: component.id.clone(),
                    pin: pin.name.clone(),
                });
            }
        }
        let count = nodes.len();
        let mut graph = Self {
            nodes,
            index,
            parent: (0..count).collect(),
            rank: vec![0; count],
        };

        // Internal breadboard buses: every hole sharing a bus is one node.
        for component in &netlist.components {
            let size = match BreadboardSize::from_name(&component.component_type) {
                Some(size) => size,
                None => continue,
            };
            let mut first_of_bus: HashMap<Bus, usize> = HashMap::new();
            for pin in &component.pins {
                let bus = match bus_for_pin(&pin.name, size) {
                    Some(bus) => bus,
                    None => continue,
                };
                let node = match graph.find_key(&component.id, &pin.name) {
                    Some(node) => node,
                    None => continue,
                };
                match first_of_bus.get(&bus) {
                    Some(&first) => graph.union(first, node),
                    None => {
                        first_of_bus.insert(bus, node);
                    }
                }
            }
        }

        // Wires join whatever they touch.
        for wire in &netlist.wires {
            let from = resolve_endpoint(netlist, &wire.from)
                .ok()
                .and_then(|endpoint| graph.find_key(&endpoint.component, &endpoint.pin));
            let to = resolve_endpoint(netlist, &wire.to)
                .ok()
                .and_then(|endpoint| graph.find_key(&endpoint.component, &endpoint.pin));
            if let (Some(from), Some(to)) = (from, to) {
                graph.union(from, to);
            }
        }
        graph
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node(&self, index: usize) -> &NodeKey {
        &self.nodes[index]
    }

    pub fn find_key(&self, component: &str, pin: &str) -> Option<usize> {
        self.index
            .get(&(component.to_string(), pin.to_lowercase()))
            .copied()
    }

    /// Union by rank keeps the tree shallow, so plain traversal is enough and
    /// every read-only method can stay `&self`.
    pub fn find(&self, mut index: usize) -> usize {
        while self.parent[index] != index {
            index = self.parent[index];
        }
        index
    }

    fn union(&mut self, a: usize, b: usize) {
        let root_a = self.find(a);
        let root_b = self.find(b);
        if root_a == root_b {
            return;
        }
        match self.rank[root_a].cmp(&self.rank[root_b]) {
            std::cmp::Ordering::Less => self.parent[root_a] = root_b,
            std::cmp::Ordering::Greater => self.parent[root_b] = root_a,
            std::cmp::Ordering::Equal => {
                self.parent[root_b] = root_a;
                self.rank[root_a] = self.rank[root_a].saturating_add(1);
            }
        }
    }

    pub fn same(&self, a: usize, b: usize) -> bool {
        self.find(a) == self.find(b)
    }

    /// All nodes grouped by electrical node, each group ordered by first
    /// appearance so results are deterministic.
    pub fn groups(&self) -> Vec<Vec<usize>> {
        let mut by_root: HashMap<usize, Vec<usize>> = HashMap::new();
        for index in 0..self.nodes.len() {
            by_root.entry(self.find(index)).or_default().push(index);
        }
        let mut groups: Vec<Vec<usize>> = by_root.into_values().collect();
        for group in &mut groups {
            group.sort_unstable();
        }
        groups.sort_by_key(|group| group.first().copied().unwrap_or(usize::MAX));
        groups
    }

    /// Group size of the node at `(component, pin)`, or `None` if absent.
    pub fn group_size(&self, component: &str, pin: &str) -> Option<usize> {
        let node = self.find_key(component, pin)?;
        let root = self.find(node);
        Some(
            (0..self.nodes.len())
                .filter(|&index| self.find(index) == root)
                .count(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::circuit::parse_netlist;

    fn netlist(json: &str) -> Netlist {
        parse_netlist(json).expect("fixture parses")
    }

    const BREADBOARD_FIXTURE: &str = r#"{
      "components": [
        {"id":"bb1","type":"Breadboard Small","pins":[
          {"name":"a1"},{"name":"c1"},{"name":"f1"},{"name":"a2"},
          {"name":"+"},{"name":"+"},{"name":"-"}
        ]}
      ],
      "wires": []
    }"#;

    #[test]
    fn breadboard_columns_are_one_electrical_node() {
        let parsed = netlist(BREADBOARD_FIXTURE);
        let graph = NetGraph::build(&parsed);
        let a1 = graph.find_key("bb1", "a1").unwrap();
        let c1 = graph.find_key("bb1", "c1").unwrap();
        let f1 = graph.find_key("bb1", "f1").unwrap();
        assert!(graph.same(a1, c1));
        assert!(!graph.same(a1, f1));
    }

    #[test]
    fn rails_are_their_own_nodes_and_stay_separate() {
        let parsed = netlist(BREADBOARD_FIXTURE);
        let graph = NetGraph::build(&parsed);
        let plus = graph.find_key("bb1", "+").unwrap();
        let minus = graph.find_key("bb1", "-").unwrap();
        let a1 = graph.find_key("bb1", "a1").unwrap();
        assert!(!graph.same(plus, minus));
        assert!(!graph.same(plus, a1));
        // The rail is one node, so a single wire to `+` powers the whole rail.
        assert_eq!(graph.group_size("bb1", "+"), Some(1));
    }

    #[test]
    fn wires_join_components_transitively() {
        let parsed = netlist(
            r#"{
              "components":[
                {"id":"r1","type":"Resistor","pins":[{"name":"1"},{"name":"2"}]},
                {"id":"led1","type":"LED","pins":[{"name":"a"},{"name":"k"}]},
                {"id":"u1","type":"Arduino Uno R3","pins":[{"name":"D13"}]}
              ],
              "wires":[
                {"from":"u1.D13","to":"r1.1"},
                {"from":"r1.2","to":"led1.a"}
              ]
            }"#,
        );
        let graph = NetGraph::build(&parsed);
        let d13 = graph.find_key("u1", "D13").unwrap();
        let anode = graph.find_key("led1", "a").unwrap();
        let cathode = graph.find_key("led1", "k").unwrap();
        let left = graph.find_key("r1", "1").unwrap();
        let right = graph.find_key("r1", "2").unwrap();
        // Wires join pins; the resistor itself is not a wire, so the two sides
        // stay on separate nodes until a real connection exists.
        assert!(graph.same(d13, left));
        assert!(graph.same(right, anode));
        assert!(!graph.same(d13, anode));
        assert!(!graph.same(anode, cathode));
        assert_eq!(graph.group_size("u1", "D13"), Some(2));
    }

    #[test]
    fn wire_endpoint_resolution_reports_actionable_errors() {
        let parsed = netlist(
            r#"{"components":[{"id":"r1","type":"Resistor","pins":[{"name":"1"},{"name":"2"}]}],"wires":[]}"#,
        );
        assert_eq!(resolve_endpoint(&parsed, "r1.2").unwrap().pin, "2");
        assert!(resolve_endpoint(&parsed, "r1").unwrap_err().contains("component.pin"));
        assert!(resolve_endpoint(&parsed, "r1.9").unwrap_err().contains("no pin"));
        assert!(resolve_endpoint(&parsed, "zz.1").unwrap_err().contains("no component"));
    }

    #[test]
    fn unresolved_wire_endpoints_do_not_break_the_graph() {
        let parsed = netlist(
            r#"{"components":[{"id":"r1","type":"Resistor","pins":[{"name":"1"},{"name":"2"}]}],
                "wires":[{"from":"?.x","to":"r1.1"}]}"#,
        );
        let graph = NetGraph::build(&parsed);
        assert_eq!(graph.len(), 2);
        assert_eq!(graph.groups().len(), 2);
    }

    #[test]
    fn single_pin_components_resolve_by_name_only() {
        let parsed = netlist(
            r#"{"components":[{"id":"bat1","type":"Battery","pins":[{"name":"+"}]}],"wires":[]}"#,
        );
        assert_eq!(resolve_endpoint(&parsed, "bat1.+").unwrap().pin, "+");
    }
}
