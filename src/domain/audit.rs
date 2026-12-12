//! Static electrical linter — pure Rust, no browser required.
//!
//! Four rules, all evaluated on the netlist graph:
//!
//! 1. `short_vcc_gnd` — one electrical node carries both a supply and a ground.
//! 2. `led_without_resistor` / `led_overcurrent` — the LED sits across the
//!    supply with no series resistance, or Ohm's law puts it past the limit.
//! 3. `led_reversed_polarity`, `capacitor_reversed_polarity` — the anode (or
//!    `+` plate) is tied to ground while the other terminal sees the supply.
//! 4. `floating_input`, `logic_level_mismatch` — an unused input pin, or 5 V and
//!    3.3 V devices sharing a node.
//!
//! The rules are deliberately conservative: an unknown component type never
//! produces a finding, so the linter cannot invent errors on parts it does not
//! model.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::domain::circuit::{Component, Netlist};
use crate::domain::netgraph::NetGraph;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub rule: String,
    pub component_ids: Vec<String>,
    pub message: String,
    pub fix_hint: String,
}

impl Finding {
    fn new(
        severity: Severity,
        rule: &str,
        component_ids: Vec<String>,
        message: String,
        fix_hint: &str,
    ) -> Self {
        Self {
            severity,
            rule: rule.to_string(),
            component_ids,
            message,
            fix_hint: fix_hint.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AuditOptions {
    pub supply_voltage: f64,
    pub max_current_ma: f64,
    pub led_forward_voltage: f64,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            supply_voltage: 5.0,
            max_current_ma: 25.0,
            led_forward_voltage: 2.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Led,
    Diode,
    Resistor,
    Capacitor,
    Board,
    Breadboard,
    Power,
    Other,
}

fn classify(component_type: &str) -> Kind {
    let lower = component_type.to_lowercase();
    if lower.contains("breadboard") {
        Kind::Breadboard
    } else if lower.contains("arduino")
        || lower.contains("uno")
        || lower.contains("nano")
        || lower.contains("micro:bit")
        || lower.contains("raspberry")
        || lower.contains("pico")
    {
        Kind::Board
    } else if lower.contains("led") {
        Kind::Led
    } else if lower.contains("diode") {
        Kind::Diode
    } else if lower.contains("resistor") {
        Kind::Resistor
    } else if lower.contains("capacitor") {
        Kind::Capacitor
    } else if lower.contains("battery") || lower.contains("supply") || lower.contains("power") {
        Kind::Power
    } else {
        Kind::Other
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Vcc,
    Gnd,
    Anode,
    Cathode,
    Plus,
    Minus,
    Signal,
}

fn pin_role(kind: Kind, name: &str) -> Role {
    let lower = name.trim().to_lowercase();
    match kind {
        Kind::Led | Kind::Diode => match lower.as_str() {
            "a" | "anode" | "+" | "1" | "p" => Role::Anode,
            "k" | "c" | "cathode" | "-" | "2" | "n" => Role::Cathode,
            _ => Role::Signal,
        },
        Kind::Capacitor => match lower.as_str() {
            "+" | "1" | "pos" | "positive" => Role::Plus,
            "-" | "2" | "neg" | "negative" => Role::Minus,
            _ => Role::Signal,
        },
        _ => match lower.as_str() {
            "+" | "vcc" | "vdd" | "5v" | "+5v" | "5.0v" | "3v3" | "3.3v" | "vin" => Role::Vcc,
            "-" | "gnd" | "ground" | "vss" | "0v" => Role::Gnd,
            _ => Role::Signal,
        },
    }
}

fn numeric_property(properties: &Map<String, Value>, needles: &[&str]) -> Option<f64> {
    for (key, value) in properties {
        let lower = key.to_lowercase();
        if needles.iter().any(|needle| lower.contains(needle)) {
            if let Some(number) = as_f64(value) {
                return Some(number);
            }
        }
    }
    None
}

fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn component_ohms(component: &Component) -> Option<f64> {
    numeric_property(&component.properties, &["resist", "ohm"])
        .or_else(|| numeric_property(&component.properties, &["value"]))
        .or_else(|| component.value.as_ref().and_then(as_f64))
}

fn forward_voltage(component: &Component, fallback: f64) -> f64 {
    let mut name = String::new();
    for (key, value) in &component.properties {
        if key.to_lowercase().contains("color") {
            if let Value::String(text) = value {
                name = text.to_lowercase();
            }
        }
    }
    if name.is_empty() {
        for word in ["red", "green", "blue", "white", "yellow", "orange"] {
            if component.component_type.to_lowercase().contains(word) {
                name = word.to_string();
                break;
            }
        }
    }
    match name.as_str() {
        "red" => 2.0,
        "orange" => 2.0,
        "yellow" => 2.1,
        "green" => 3.0,
        "blue" => 3.2,
        "white" => 3.2,
        _ => fallback,
    }
}

fn is_likely_input_pin(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    lower.contains("input")
        || lower.starts_with("in_")
        || lower.starts_with("in-")
        || lower.starts_with("rx")
        // Arduino analog pins are conventionally inputs; digital pins may be
        // configured either way, so do not flag D0..D13 without direction data.
        || matches!(lower.as_str(), "a0" | "a1" | "a2" | "a3" | "a4" | "a5")
}

fn is_electrolytic(component: &Component) -> bool {
    let lower = component.component_type.to_lowercase();
    if lower.contains("electrolytic") || lower.contains("polar") {
        return true;
    }
    component.properties.keys().any(|key| {
        let lower = key.to_lowercase();
        lower.contains("electrolytic") || lower.contains("polar")
    })
}

#[derive(Debug, Clone)]
struct ResistorEdge {
    a: usize,
    b: usize,
    ohms: f64,
}

/// Cheapest series resistance between two nodes, following resistor edges only.
fn resistance_between(edges: &[ResistorEdge], from: usize, to: usize) -> Option<f64> {
    if from == to {
        return Some(0.0);
    }
    let mut dist: HashMap<usize, f64> = HashMap::new();
    dist.insert(from, 0.0);
    let rounds = edges.len().saturating_add(1);
    for _ in 0..rounds {
        let mut changed = false;
        for edge in edges {
            if let Some(&d) = dist.get(&edge.a) {
                let candidate = d + edge.ohms;
                if dist.get(&edge.b).is_none_or(|&current| candidate < current) {
                    dist.insert(edge.b, candidate);
                    changed = true;
                }
            }
            if let Some(&d) = dist.get(&edge.b) {
                let candidate = d + edge.ohms;
                if dist.get(&edge.a).is_none_or(|&current| candidate < current) {
                    dist.insert(edge.a, candidate);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    dist.get(&to).copied()
}

/// Run every rule and return findings ordered by severity, then rule, then the
/// first component id so repeated runs are byte-identical.
pub fn audit(netlist: &Netlist, options: &AuditOptions) -> Vec<Finding> {
    let graph = NetGraph::build(netlist);
    let groups = graph.groups();
    let mut group_of_root: HashMap<usize, usize> = HashMap::new();
    let mut group_roots: Vec<usize> = Vec::with_capacity(groups.len());
    for (index, group) in groups.iter().enumerate() {
        let root = group.first().map(|&node| graph.find(node)).unwrap_or(0);
        group_roots.push(root);
        for &node in group {
            group_of_root.insert(graph.find(node), index);
        }
    }

    // Supply and ground markers, per electrical node.
    let mut vcc_groups: Vec<Vec<String>> = vec![Vec::new(); groups.len()];
    let mut gnd_groups: Vec<Vec<String>> = vec![Vec::new(); groups.len()];
    let mut five_volt_groups: HashSet<usize> = HashSet::new();
    let mut three_volt_groups: HashSet<usize> = HashSet::new();

    for component in &netlist.components {
        let kind = classify(&component.component_type);
        let lower_type = component.component_type.to_lowercase();
        let component_is_3v3 = lower_type.contains("3.3v") || lower_type.contains("3v3");
        for pin in &component.pins {
            let node = match graph.find_key(&component.id, &pin.name) {
                Some(node) => node,
                None => continue,
            };
            let group = match group_of_root.get(&graph.find(node)) {
                Some(&group) => group,
                None => continue,
            };
            let role = pin_role(kind, &pin.name);
            let pin_lower = pin.name.to_lowercase();
            match role {
                Role::Vcc => {
                    vcc_groups[group].push(format!("{}.{}", component.id, pin.name));
                    if pin_lower.contains('5') || lower_type.contains("5v") {
                        five_volt_groups.insert(group);
                    }
                    if component_is_3v3 || pin_lower.contains("3v3") || pin_lower.contains("3.3") {
                        three_volt_groups.insert(group);
                    }
                }
                Role::Gnd => gnd_groups[group].push(format!("{}.{}", component.id, pin.name)),
                _ => {}
            }
            if component_is_3v3 && role == Role::Signal {
                three_volt_groups.insert(group);
            }
        }
    }

    let mut findings: Vec<Finding> = Vec::new();

    // Rule 1: supply shorted to ground.
    for (index, group) in groups.iter().enumerate() {
        if vcc_groups[index].is_empty() || gnd_groups[index].is_empty() {
            continue;
        }
        let mut ids: Vec<String> = group
            .iter()
            .map(|&node| graph.node(node).component.clone())
            .collect();
        ids.sort();
        ids.dedup();
        findings.push(Finding::new(
            Severity::Error,
            "short_vcc_gnd",
            ids,
            format!(
                "supply and ground share one electrical node (supply: {}; ground: {})",
                vcc_groups[index].join(", "),
                gnd_groups[index].join(", ")
            ),
            "putuskan jalur antara VCC dan GND; periksa kabel yang melompati dua rail sekaligus",
        ));
    }

    // Rule 4b: mixed logic levels on one node.
    for (index, group) in groups.iter().enumerate() {
        if five_volt_groups.contains(&index) && three_volt_groups.contains(&index) {
            let mut ids: Vec<String> = group
                .iter()
                .map(|&node| graph.node(node).component.clone())
                .collect();
            ids.sort();
            ids.dedup();
            findings.push(Finding::new(
                Severity::Warning,
                "logic_level_mismatch",
                ids,
                "a 5 V device and a 3.3 V device share the same node".to_string(),
                "pakai level shifter atau bagi pembagi tegangan sebelum menyambung ke pin 3.3 V",
            ));
        }
    }

    // Resistor edges for the LED loop check.
    let mut edges: Vec<ResistorEdge> = Vec::new();
    let mut unknown_resistors: Vec<String> = Vec::new();
    for component in &netlist.components {
        if classify(&component.component_type) != Kind::Resistor {
            continue;
        }
        let Some((left_pin, right_pin)) = component
            .pins
            .first()
            .zip(component.pins.get(1))
        else {
            continue;
        };
        let left = graph
            .find_key(&component.id, &left_pin.name)
            .map(|node| graph.find(node));
        let right = graph
            .find_key(&component.id, &right_pin.name)
            .map(|node| graph.find(node));
        let (left, right) = match (left, right) {
            (Some(left), Some(right)) => (left, right),
            _ => continue,
        };
        match component_ohms(component) {
            Some(ohms) => edges.push(ResistorEdge {
                a: left,
                b: right,
                ohms,
            }),
            None => unknown_resistors.push(component.id.clone()),
        }
    }
    for id in unknown_resistors {
        findings.push(Finding::new(
            Severity::Info,
            "resistor_value_unknown",
            vec![id.clone()],
            format!("resistor {id} has no readable resistance value"),
            "set nilai resistor (ohm) supaya pemeriksaan arus LED bisa dihitung",
        ));
    }

    let supply_groups: Vec<usize> = (0..groups.len())
        .filter(|&index| !vcc_groups[index].is_empty())
        .collect();
    let ground_groups: Vec<usize> = (0..groups.len())
        .filter(|&index| !gnd_groups[index].is_empty())
        .collect();

    // Rules 2 and 3: LED loops and polarity.
    for component in &netlist.components {
        let kind = classify(&component.component_type);
        if kind != Kind::Led && kind != Kind::Diode {
            continue;
        }
        let anode = component
            .pins
            .iter()
            .find(|pin| pin_role(kind, &pin.name) == Role::Anode);
        let cathode = component
            .pins
            .iter()
            .find(|pin| pin_role(kind, &pin.name) == Role::Cathode);
        let (anode, cathode) = match (anode, cathode) {
            (Some(anode), Some(cathode)) => (anode, cathode),
            _ => continue,
        };
        let anode_root = match graph.find_key(&component.id, &anode.name) {
            Some(node) => graph.find(node),
            None => continue,
        };
        let cathode_root = match graph.find_key(&component.id, &cathode.name) {
            Some(node) => graph.find(node),
            None => continue,
        };
        if anode_root == cathode_root {
            findings.push(Finding::new(
                Severity::Error,
                "led_shorted",
                vec![component.id.clone()],
                format!(
                    "LED {} punya anoda dan katoda pada node yang sama",
                    component.id
                ),
                "hapus kabel yang menghubung-singkat kedua kaki LED",
            ));
            continue;
        }
        let best_to = |targets: &[usize], from: usize| -> Option<f64> {
            targets
                .iter()
                .filter_map(|&group| resistance_between(&edges, from, group_roots[group]))
                .fold(None::<f64>, |acc, value| match acc {
                    Some(best) => Some(best.min(value)),
                    None => Some(value),
                })
        };

        let anode_to_supply = best_to(&supply_groups, anode_root);
        let anode_to_ground = best_to(&ground_groups, anode_root);
        let cathode_to_supply = best_to(&supply_groups, cathode_root);
        let cathode_to_ground = best_to(&ground_groups, cathode_root);

        let forward = match (anode_to_supply, cathode_to_ground) {
            (Some(a), Some(k)) => Some(a + k),
            _ => None,
        };
        let reverse = match (anode_to_ground, cathode_to_supply) {
            (Some(a), Some(k)) => Some(a + k),
            _ => None,
        };

        if forward.is_some() && reverse.is_some() {
            // The loop conducts in both directions: that is a short across the
            // supply, already reported by `short_vcc_gnd`. Reporting it again as
            // a polarity fault would be noise.
            continue;
        }
        let series = match (forward, reverse) {
            (Some(series), None) => series,
            (None, Some(_)) => {
                let (rule, message) = if kind == Kind::Diode {
                    (
                        "diode_reversed_polarity",
                        format!("dioda {} terpasang terbalik: anoda ke sisi GND, katoda ke sisi supply", component.id),
                    )
                } else {
                    (
                        "led_reversed_polarity",
                        format!("LED {} terpasang terbalik: anoda ke sisi GND, katoda ke sisi supply", component.id),
                    )
                };
                findings.push(Finding::new(
                    Severity::Error,
                    rule,
                    vec![component.id.clone()],
                    message,
                    "balik orientasi komponen 180° supaya anoda menuju sisi positif",
                ));
                continue;
            }
            _ => continue,
        };
        if kind != Kind::Led {
            // A plain diode has no LED current model here; only its polarity is
            // judged, which already happened above.
            continue;
        }
        let v_forward = forward_voltage(component, options.led_forward_voltage);
        if series <= 0.0 {
            findings.push(Finding::new(
                Severity::Error,
                "led_without_resistor",
                vec![component.id.clone()],
                format!(
                    "LED {} tersambung langsung ke supply tanpa resistor pembatas",
                    component.id
                ),
                "tambahkan resistor seri; mulai dari 220 Ω untuk 5 V",
            ));
            continue;
        }
        let headroom = options.supply_voltage - v_forward;
        if headroom <= 0.0 {
            findings.push(Finding::new(
                Severity::Warning,
                "led_underdriven",
                vec![component.id.clone()],
                format!(
                    "supply {:.1} V tidak cukup untuk LED dengan Vf {:.1} V",
                    options.supply_voltage, v_forward
                ),
                "naikkan tegangan supply atau pakai LED dengan Vf lebih rendah",
            ));
            continue;
        }
        let current_ma = headroom / series * 1000.0;
        if current_ma > options.max_current_ma {
            let minimum = headroom / (options.max_current_ma / 1000.0);
            findings.push(Finding::new(
                Severity::Error,
                "led_overcurrent",
                vec![component.id.clone()],
                format!(
                    "arus LED {:.1} mA melebihi batas {:.1} mA (R seri {:.0} Ω, Vf {:.1} V)",
                    current_ma, options.max_current_ma, series, v_forward
                ),
                &format!("naikkan resistor seri ke minimal {:.0} Ω", minimum.ceil()),
            ));
        }
    }

    // Rule 3b: electrolytic capacitor polarity.
    for component in &netlist.components {
        if classify(&component.component_type) != Kind::Capacitor || !is_electrolytic(component) {
            continue;
        }
        let plus = component
            .pins
            .iter()
            .find(|pin| pin_role(Kind::Capacitor, &pin.name) == Role::Plus);
        let minus = component
            .pins
            .iter()
            .find(|pin| pin_role(Kind::Capacitor, &pin.name) == Role::Minus);
        let (plus, minus) = match (plus, minus) {
            (Some(plus), Some(minus)) => (plus, minus),
            _ => continue,
        };
        let plus_group = graph
            .find_key(&component.id, &plus.name)
            .map(|node| graph.find(node))
            .and_then(|root| group_of_root.get(&root).copied());
        let minus_group = graph
            .find_key(&component.id, &minus.name)
            .map(|node| graph.find(node))
            .and_then(|root| group_of_root.get(&root).copied());
        let plus_on_ground = plus_group
            .map(|group| !gnd_groups[group].is_empty())
            .unwrap_or(false);
        let minus_on_supply = minus_group
            .map(|group| !vcc_groups[group].is_empty())
            .unwrap_or(false);
        if plus_on_ground && minus_on_supply {
            findings.push(Finding::new(
                Severity::Error,
                "capacitor_reversed_polarity",
                vec![component.id.clone()],
                format!(
                    "kapasitor elektrolitik {} terpasang terbalik: kutub + ke GND",
                    component.id
                ),
                "balik polaritas; elektrolitik bisa meledak bila terbalik",
            ));
        }
    }

    // Rule 4a: floating inputs on a board, one finding per board.
    for component in &netlist.components {
        if classify(&component.component_type) != Kind::Board {
            continue;
        }
        let mut floating: Vec<String> = Vec::new();
        for pin in &component.pins {
            if pin_role(Kind::Board, &pin.name) != Role::Signal || !is_likely_input_pin(&pin.name) {
                continue;
            }
            if pin.net.is_some() {
                continue;
            }
            if let Some(1) = graph.group_size(&component.id, &pin.name) {
                floating.push(pin.name.clone());
            }
        }
        if floating.is_empty() {
            continue;
        }
        floating.sort();
        floating.dedup();
        let shown: Vec<String> = floating.iter().take(8).cloned().collect();
        let extra = floating.len().saturating_sub(shown.len());
        let suffix = if extra > 0 {
            format!(" (+{extra} pin lain)")
        } else {
            String::new()
        };
        findings.push(Finding::new(
            Severity::Warning,
            "floating_input",
            vec![component.id.clone()],
            format!(
                "pin input mengambang pada {}: {}{}",
                component.id,
                shown.join(", "),
                suffix
            ),
            "hubungkan ke output yang jelas atau tambahkan resistor pull-up/pull-down 10 kΩ",
        ));
    }

    sort_findings(&mut findings);
    findings
}

fn sort_findings(findings: &mut [Finding]) {
    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.rule.cmp(&b.rule))
            .then_with(|| a.component_ids.first().cmp(&b.component_ids.first()))
            .then_with(|| a.message.cmp(&b.message))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::circuit::parse_netlist;

    fn audit_json(json: &str) -> Vec<Finding> {
        let netlist = parse_netlist(json).expect("fixture parses");
        audit(&netlist, &AuditOptions::default())
    }

    fn rules(findings: &[Finding]) -> Vec<&str> {
        findings.iter().map(|f| f.rule.as_str()).collect()
    }

    #[test]
    fn detects_supply_shorted_to_ground() {
        let findings = audit_json(
            r#"{"components":[{"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]}],
                "wires":[{"from":"bat1.+","to":"bat1.-"}]}"#,
        );
        assert!(rules(&findings).contains(&"short_vcc_gnd"), "{findings:?}");
        assert_eq!(findings[0].severity, Severity::Error);
    }

    #[test]
    fn healthy_led_with_220_ohm_is_clean() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"r1","type":"Resistor","properties":{"resistance":220},"pins":[{"name":"1"},{"name":"2"}]},
                {"id":"led1","type":"LED","properties":{"color":"red"},"pins":[{"name":"a"},{"name":"k"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"r1.1"},
                {"from":"r1.2","to":"led1.a"},
                {"from":"led1.k","to":"bat1.-"}
              ]}"#,
        );
        assert!(findings.is_empty(), "unexpected findings: {findings:?}");
    }

    #[test]
    fn led_without_resistor_is_an_error() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"led1","type":"LED","pins":[{"name":"a"},{"name":"k"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"led1.a"},
                {"from":"led1.k","to":"bat1.-"}
              ]}"#,
        );
        assert!(rules(&findings).contains(&"led_without_resistor"), "{findings:?}");
    }

    #[test]
    fn led_with_a_too_small_resistor_trips_overcurrent() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"r1","type":"Resistor","properties":{"resistance":10},"pins":[{"name":"1"},{"name":"2"}]},
                {"id":"led1","type":"LED","properties":{"color":"red"},"pins":[{"name":"a"},{"name":"k"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"r1.1"},
                {"from":"r1.2","to":"led1.a"},
                {"from":"led1.k","to":"bat1.-"}
              ]}"#,
        );
        let finding = findings
            .iter()
            .find(|f| f.rule == "led_overcurrent")
            .expect("overcurrent finding");
        assert_eq!(finding.severity, Severity::Error);
        assert!(finding.message.contains("300.0 mA"), "{}", finding.message);
        assert!(finding.fix_hint.contains("Ω"), "{}", finding.fix_hint);
    }

    #[test]
    fn led_after_the_resistor_still_sees_the_series_value() {
        // VCC → LED → R → GND: the resistor sits on the cathode side.
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"led1","type":"LED","properties":{"color":"red"},"pins":[{"name":"a"},{"name":"k"}]},
                {"id":"r1","type":"Resistor","properties":{"resistance":220},"pins":[{"name":"1"},{"name":"2"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"led1.a"},
                {"from":"led1.k","to":"r1.1"},
                {"from":"r1.2","to":"bat1.-"}
              ]}"#,
        );
        assert!(findings.is_empty(), "unexpected findings: {findings:?}");
    }

    #[test]
    fn reversed_led_is_reported() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"r1","type":"Resistor","properties":{"resistance":220},"pins":[{"name":"1"},{"name":"2"}]},
                {"id":"led1","type":"LED","pins":[{"name":"a"},{"name":"k"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"r1.1"},
                {"from":"r1.2","to":"led1.k"},
                {"from":"led1.a","to":"bat1.-"}
              ]}"#,
        );
        assert!(
            rules(&findings).contains(&"led_reversed_polarity"),
            "{findings:?}"
        );
    }

    #[test]
    fn reversed_electrolytic_capacitor_is_reported() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"c1","type":"Electrolytic Capacitor","pins":[{"name":"+"},{"name":"-"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"c1.-"},
                {"from":"c1.+","to":"bat1.-"}
              ]}"#,
        );
        assert!(
            rules(&findings).contains(&"capacitor_reversed_polarity"),
            "{findings:?}"
        );
    }

    #[test]
    fn unconnected_board_input_is_floating() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"u1","type":"Arduino Uno R3","pins":[
                    {"name":"5V"},{"name":"GND"},{"name":"D13"},{"name":"A0"}
                ]}
              ],
              "wires":[
                {"from":"bat1.+","to":"u1.5V"},
                {"from":"bat1.-","to":"u1.GND"}
              ]}"#,
        );
        let finding = findings
            .iter()
            .find(|f| f.rule == "floating_input")
            .expect("floating finding");
        assert!(finding.message.contains("A0"), "{}", finding.message);
        assert!(
            !finding.message.contains("D13"),
            "digital pins are not assumed to be inputs: {}",
            finding.message
        );
        assert!(!finding.message.contains("5V"), "{}", finding.message);
    }

    #[test]
    fn reversed_diode_is_reported_with_its_own_rule() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
                {"id":"d1","type":"Diode","pins":[{"name":"a"},{"name":"k"}]}
              ],
              "wires":[
                {"from":"bat1.+","to":"d1.k"},
                {"from":"d1.a","to":"bat1.-"}
              ]}"#,
        );
        assert!(
            rules(&findings).contains(&"diode_reversed_polarity"),
            "{findings:?}"
        );
    }

    #[test]
    fn mixed_logic_levels_share_a_warning() {
        let findings = audit_json(
            r#"{"components":[
                {"id":"u1","type":"Arduino Uno R3","pins":[{"name":"5V"}]},
                {"id":"s1","type":"Sensor 3.3V","pins":[{"name":"VCC"}]}
              ],
              "wires":[{"from":"u1.5V","to":"s1.VCC"}]}"#,
        );
        assert!(
            rules(&findings).contains(&"logic_level_mismatch"),
            "{findings:?}"
        );
    }

    #[test]
    fn findings_are_sorted_and_deterministic() {
        let json = r#"{"components":[
            {"id":"bat1","type":"Battery","pins":[{"name":"+"},{"name":"-"}]},
            {"id":"led1","type":"LED","pins":[{"name":"a"},{"name":"k"}]}
          ],
          "wires":[{"from":"bat1.+","to":"led1.a"},{"from":"led1.k","to":"bat1.-"}]}"#;
        let first = audit_json(json);
        let second = audit_json(json);
        assert_eq!(first, second);
        let mut sorted = first.clone();
        sort_findings(&mut sorted);
        assert_eq!(first, sorted);
    }

    #[test]
    fn unknown_parts_never_produce_findings() {
        let findings = audit_json(
            r#"{"components":[{"id":"x1","type":"Mystery Module","pins":[{"name":"P1"},{"name":"P2"}]}],
                "wires":[]}"#,
        );
        assert!(findings.is_empty(), "{findings:?}");
    }
}
