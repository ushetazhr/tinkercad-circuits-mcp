//! Wire planner: turns requested connections into routed, coloured wires.
//!
//! The planner is the "intelligence" half of `tk_circuit_auto_wire`. It works
//! entirely on the netlist — no browser — so every decision here is unit
//! testable:
//!
//! * a pair that the breadboard already joins internally is skipped, because a
//!   wire across one column strip or one power rail is redundant;
//! * a pair that already shares an electrical node is skipped for the same
//!   reason;
//! * everything else is routed with the orthogonal A* router, avoiding
//!   component bodies, and coloured by role (supply red, ground black, signals
//!   cycling through blue/yellow/green) unless the caller asked for a colour.
//!
//! Coordinates are CSS pixels in the same space as the pin coordinates from
//! `circuitReadNetlist`, so the resulting points can be fed straight into CDP
//! mouse events.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::domain::breadboard::{bus_for_pin, BreadboardSize};
use crate::domain::circuit::{BoundingBox, Netlist, Point};
use crate::domain::netgraph::{resolve_endpoint, NetGraph};
use crate::domain::router::{self, Grid, DEFAULT_CELL_PX, DEFAULT_CLEARANCE_PX};

/// Signal colours rotate in this order so neighbouring jumpers stay distinct.
pub const SIGNAL_PALETTE: [&str; 3] = ["blue", "yellow", "green"];

pub const SUPPLY_COLOR: &str = "red";
pub const GROUND_COLOR: &str = "black";

/// Soft cost added for crossing a wire that this plan already emitted.
const PLANNED_WIRE_COST: u32 = 6;

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ConnectionSpec {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannedWire {
    pub from: String,
    pub to: String,
    pub color: String,
    pub points: Vec<Point>,
    pub length_px: f64,
    pub bends: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkippedWire {
    pub from: String,
    pub to: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WirePlan {
    pub wires: Vec<PlannedWire>,
    pub skipped: Vec<SkippedWire>,
    pub problems: Vec<String>,
    pub cell_px: f64,
    pub clearance_px: f64,
    pub viewport: Option<BoundingBox>,
}

impl WirePlan {
    pub fn is_empty(&self) -> bool {
        self.wires.is_empty()
    }
}

fn lower(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Supply-ish pin or net name: `5V`, `3V3`, `VCC`, `VIN`, `+`.
pub fn is_power_name(name: &str) -> bool {
    let name = lower(name);
    if name.is_empty() {
        return false;
    }
    if name == "+" || name == "v+" || name.starts_with("vcc") || name.starts_with("vdd") {
        return true;
    }
    if name.starts_with("vin") || name.contains("5v") || name.contains("3v3") || name.contains("3.3v") {
        return true;
    }
    name.starts_with('+') && name.chars().skip(1).all(|c| c.is_ascii_digit())
}

/// Ground-ish pin or net name: `GND`, `VSS`, `-`.
pub fn is_ground_name(name: &str) -> bool {
    let name = lower(name);
    if name.is_empty() {
        return false;
    }
    name == "-" || name == "v-" || name.starts_with("gnd") || name.starts_with("vss") || name.contains("ground")
}

/// Choose a wire colour. An explicit colour always wins; otherwise the role of
/// the endpoints decides, and plain signals rotate through the palette.
pub fn pick_color(
    explicit: Option<&str>,
    from_pin: &str,
    to_pin: &str,
    from_net: Option<&str>,
    to_net: Option<&str>,
    signal_index: usize,
) -> String {
    if let Some(colour) = explicit {
        let trimmed = colour.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("auto") {
            return trimmed.to_lowercase();
        }
    }
    let power = is_power_name(from_pin)
        || is_power_name(to_pin)
        || from_net.map(is_power_name).unwrap_or(false)
        || to_net.map(is_power_name).unwrap_or(false);
    let ground = is_ground_name(from_pin)
        || is_ground_name(to_pin)
        || from_net.map(is_ground_name).unwrap_or(false)
        || to_net.map(is_ground_name).unwrap_or(false);
    // A power-to-ground request is a short; the linter reports it, and painting
    // it black keeps the visual hint that something is wrong.
    if power && !ground {
        return SUPPLY_COLOR.to_string();
    }
    if ground {
        return GROUND_COLOR.to_string();
    }
    SIGNAL_PALETTE[signal_index % SIGNAL_PALETTE.len()].to_string()
}

fn pin_point(netlist: &Netlist, component: usize, pin: usize) -> Option<Point> {
    let pin = netlist.components.get(component)?.pins.get(pin)?;
    match (pin.x, pin.y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some(Point { x, y }),
        _ => None,
    }
}

/// Bounding box covering the viewport (when reported) plus every component.
pub fn drawing_bounds(netlist: &Netlist) -> Option<BoundingBox> {
    let mut bounds: Option<BoundingBox> = None;
    if let Some(viewport) = &netlist.viewport {
        if viewport.width > 0.0 && viewport.height > 0.0 {
            bounds = Some(viewport.clone());
        }
    }
    for component in &netlist.components {
        if let Some(rect) = &component.bounding_box {
            if rect.width > 0.0 && rect.height > 0.0 {
                bounds = Some(match bounds {
                    Some(current) => current.union(rect),
                    None => rect.clone(),
                });
            }
        }
        for pin in &component.pins {
            if let (Some(x), Some(y)) = (pin.x, pin.y) {
                let point = BoundingBox {
                    x,
                    y,
                    width: 0.0,
                    height: 0.0,
                };
                bounds = Some(match bounds {
                    Some(current) => current.union(&point),
                    None => point,
                });
            }
        }
    }
    bounds
}

/// Build the routing grid for a netlist: component bodies are hard obstacles,
/// existing wires are soft costs.
pub fn build_grid(netlist: &Netlist, cell: f64, clearance: f64) -> Option<Grid> {
    let bounds = drawing_bounds(netlist)?;
    let margin = cell * 2.0 + clearance;
    let origin = Point {
        x: bounds.x - margin,
        y: bounds.y - margin,
    };
    let mut grid = Grid::new(
        origin,
        bounds.width + margin * 2.0,
        bounds.height + margin * 2.0,
        cell,
    );
    for component in &netlist.components {
        if let Some(rect) = &component.bounding_box {
            if rect.width > 0.0 && rect.height > 0.0 {
                grid.block_rect(rect, clearance);
            }
        }
    }
    for wire in &netlist.wires {
        for pair in wire.path.windows(2) {
            let segment = BoundingBox::from_points(pair[0].clone(), pair[1].clone());
            grid.add_soft_rect(&segment.inflate(1.0), 2);
        }
    }
    Some(grid)
}

fn segment_boxes(points: &[Point]) -> Vec<BoundingBox> {
    points
        .windows(2)
        .map(|pair| BoundingBox::from_points(pair[0].clone(), pair[1].clone()).inflate(2.0))
        .collect()
}

/// Plan every requested connection against one netlist snapshot.
pub fn plan(netlist: &Netlist, requests: &[ConnectionSpec], cell: f64, clearance: f64) -> WirePlan {
    let cell = if cell.is_finite() && cell >= 2.0 {
        cell
    } else {
        DEFAULT_CELL_PX
    };
    let clearance = if clearance.is_finite() && clearance >= 0.0 {
        clearance
    } else {
        DEFAULT_CLEARANCE_PX
    };

    let mut plan = WirePlan {
        wires: Vec::new(),
        skipped: Vec::new(),
        problems: Vec::new(),
        cell_px: cell,
        clearance_px: clearance,
        viewport: netlist.viewport.clone(),
    };

    let graph = NetGraph::build(netlist);
    let mut grid = build_grid(netlist, cell, clearance);
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut signal_index = 0usize;

    for request in requests {
        let from = request.from.trim().to_string();
        let to = request.to.trim().to_string();
        if from.is_empty() || to.is_empty() {
            plan.problems
                .push("connection with an empty endpoint was ignored".to_string());
            continue;
        }
        let key = if from <= to {
            (from.clone(), to.clone())
        } else {
            (to.clone(), from.clone())
        };
        if !seen.insert(key) {
            plan.skipped.push(SkippedWire {
                from,
                to,
                reason: "duplicate request inside this plan".to_string(),
            });
            continue;
        }

        let endpoint_from = match resolve_endpoint(netlist, &from) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                plan.problems.push(error);
                continue;
            }
        };
        let endpoint_to = match resolve_endpoint(netlist, &to) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                plan.problems.push(error);
                continue;
            }
        };

        // Same board, same internal bus: the breadboard already joins them.
        if endpoint_from.component_index == endpoint_to.component_index {
            let component = &netlist.components[endpoint_from.component_index];
            if let Some(size) = BreadboardSize::from_name(&component.component_type) {
                if let (Some(left), Some(right)) = (
                    bus_for_pin(&endpoint_from.pin, size),
                    bus_for_pin(&endpoint_to.pin, size),
                ) {
                    if left == right {
                        plan.skipped.push(SkippedWire {
                            from,
                            to,
                            reason: format!(
                                "breadboard already connects {} and {} internally ({left})",
                                endpoint_from.pin, endpoint_to.pin
                            ),
                        });
                        continue;
                    }
                }
            }
        }

        // Already one electrical node (through wires and buses).
        let node_from = graph.find_key(&endpoint_from.component, &endpoint_from.pin);
        let node_to = graph.find_key(&endpoint_to.component, &endpoint_to.pin);
        if let (Some(left), Some(right)) = (node_from, node_to) {
            if graph.same(left, right) {
                plan.skipped.push(SkippedWire {
                    from,
                    to,
                    reason: "endpoints already share one electrical node".to_string(),
                });
                continue;
            }
        }

        let point_from = match pin_point(netlist, endpoint_from.component_index, endpoint_from.pin_index) {
            Some(point) => point,
            None => {
                plan.problems.push(format!(
                    "pin {}.{} has no screen coordinate; nothing was routed",
                    endpoint_from.component, endpoint_from.pin
                ));
                continue;
            }
        };
        let point_to = match pin_point(netlist, endpoint_to.component_index, endpoint_to.pin_index) {
            Some(point) => point,
            None => {
                plan.problems.push(format!(
                    "pin {}.{} has no screen coordinate; nothing was routed",
                    endpoint_to.component, endpoint_to.pin
                ));
                continue;
            }
        };

        let colour = pick_color(
            request.color.as_deref(),
            &endpoint_from.pin,
            &endpoint_to.pin,
            netlist.components[endpoint_from.component_index].pins[endpoint_from.pin_index]
                .net
                .as_deref(),
            netlist.components[endpoint_to.component_index].pins[endpoint_to.pin_index]
                .net
                .as_deref(),
            signal_index,
        );
        if !colour.eq_ignore_ascii_case(SUPPLY_COLOR) && !colour.eq_ignore_ascii_case(GROUND_COLOR) {
            signal_index += 1;
        }

        let points = match grid.as_ref() {
            Some(grid) => route_points(
                grid,
                netlist,
                endpoint_from.component_index,
                endpoint_to.component_index,
                &point_from,
                &point_to,
            ),
            None => None,
        };
        let points = match points {
            Some(points) => points,
            None => {
                plan.problems.push(format!(
                    "no orthogonal path from {from} to {to} on the current grid"
                ));
                continue;
            }
        };

        let length_px = router::path_length_px(&points);
        let bends = points.len().saturating_sub(2);
        if let Some(grid) = grid.as_mut() {
            for segment in segment_boxes(&points) {
                grid.add_soft_rect(&segment, PLANNED_WIRE_COST);
            }
        }
        plan.wires.push(PlannedWire {
            from,
            to,
            color: colour,
            points,
            length_px,
            bends,
        });
    }

    plan
}

/// Route one connection. The two endpoint components are left unblocked: a
/// jumper legitimately starts on the body it plugs into, and blocking them
/// would wall the pad in.
fn route_points(
    grid: &Grid,
    netlist: &Netlist,
    from_component: usize,
    to_component: usize,
    point_from: &Point,
    point_to: &Point,
) -> Option<Vec<Point>> {
    // Rebuild a grid that excludes the two endpoint bodies by unblocking their
    // cells: cheaper and less error-prone than cloning the obstacle set.
    let mut free: HashSet<(i32, i32)> = HashSet::new();
    let start = grid.cell_of(point_from.clone());
    let goal = grid.cell_of(point_to.clone());
    free.insert(start);
    free.insert(goal);
    for index in [from_component, to_component] {
        if let Some(rect) = netlist.components.get(index).and_then(|c| c.bounding_box.as_ref()) {
            let grown = rect.inflate(grid.cell * 0.75);
            let (c0, r0) = grid.cell_of(Point { x: grown.x, y: grown.y });
            let (c1, r1) = grid.cell_of(Point {
                x: grown.right(),
                y: grown.bottom(),
            });
            for c in c0..=c1 {
                for r in r0..=r1 {
                    free.insert((c, r));
                }
            }
        }
    }

    let path = router::route(grid, start, goal, &free)?;
    let grid_points = router::path_to_points(grid, &path);

    // The router works on cell centres; the wire must start and end exactly on
    // the pads. A dogleg keeps every segment horizontal or vertical after
    // snapping.
    let aligned = |a: &Point, b: &Point| (a.x - b.x).abs() < 0.01 || (a.y - b.y).abs() < 0.01;
    let mut points: Vec<Point> = Vec::with_capacity(grid_points.len() + 4);
    points.push(point_from.clone());
    if let Some(first) = grid_points.first() {
        if !aligned(point_from, first) {
            points.push(Point {
                x: first.x,
                y: point_from.y,
            });
        }
    }
    points.extend(grid_points.iter().cloned());
    if let Some(last) = grid_points.last() {
        if !aligned(last, point_to) {
            points.push(Point {
                x: last.x,
                y: point_to.y,
            });
        }
    }
    points.push(point_to.clone());

    // Drop duplicate consecutive points created by snapping to the real pin.
    let mut cleaned: Vec<Point> = Vec::with_capacity(points.len());
    for point in points {
        let duplicate = cleaned.last().is_some_and(|previous: &Point| {
            (previous.x - point.x).abs() < 0.01 && (previous.y - point.y).abs() < 0.01
        });
        if !duplicate {
            cleaned.push(point);
        }
    }
    if cleaned.len() == 1 {
        cleaned.push(point_to.clone());
    }
    Some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::circuit::parse_netlist;

    fn netlist(json: &str) -> Netlist {
        parse_netlist(json).expect("fixture parses")
    }

    fn request(from: &str, to: &str) -> ConnectionSpec {
        ConnectionSpec {
            from: from.to_string(),
            to: to.to_string(),
            color: None,
        }
    }

    #[test]
    fn colours_follow_pin_roles_and_explicit_wins() {
        assert_eq!(pick_color(None, "5V", "1", None, None, 0), SUPPLY_COLOR);
        assert_eq!(pick_color(None, "VCC", "a1", None, None, 0), SUPPLY_COLOR);
        assert_eq!(pick_color(None, "GND", "a1", None, None, 0), GROUND_COLOR);
        assert_eq!(pick_color(None, "a1", "-", None, None, 0), GROUND_COLOR);
        assert_eq!(pick_color(None, "a1", "b2", None, None, 0), "blue");
        assert_eq!(pick_color(None, "a1", "b2", None, None, 1), "yellow");
        assert_eq!(pick_color(None, "a1", "b2", None, None, 2), "green");
        assert_eq!(pick_color(None, "a1", "b2", None, None, 3), "blue");
        assert_eq!(pick_color(Some("orange"), "5V", "1", None, None, 0), "orange");
        assert_eq!(pick_color(Some("  "), "a1", "b2", None, None, 1), "yellow");
        assert_eq!(pick_color(Some("auto"), "a1", "b2", None, None, 2), "green");
    }

    #[test]
    fn nets_can_carry_the_role_when_the_pin_name_cannot() {
        assert_eq!(
            pick_color(None, "p1", "p2", Some("VCC"), None, 0),
            SUPPLY_COLOR
        );
        assert_eq!(
            pick_color(None, "p1", "p2", None, Some("GND"), 0),
            GROUND_COLOR
        );
    }

    #[test]
    fn one_breadboard_strip_is_skipped_as_redundant() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"bb1","type":"Breadboard Small","bounding_box":{"x":0,"y":0,"width":120,"height":60},
                 "pins":[{"name":"a1","x":10,"y":10},{"name":"c1","x":10,"y":20},{"name":"a2","x":20,"y":10}]}
              ],"wires":[]}"#,
        );
        let planned = plan(&parsed, &[request("bb1.a1", "bb1.c1")], 8.0, 4.0);
        assert!(planned.wires.is_empty(), "{planned:?}");
        assert_eq!(planned.skipped.len(), 1);
        assert!(planned.skipped[0].reason.contains("breadboard"), "{planned:?}");

        // Different columns are a real connection.
        let planned = plan(&parsed, &[request("bb1.a1", "bb1.a2")], 8.0, 4.0);
        assert_eq!(planned.wires.len(), 1, "{planned:?}");
    }

    #[test]
    fn already_wired_pair_is_skipped() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"r1","type":"Resistor","bounding_box":{"x":0,"y":0,"width":40,"height":20},
                 "pins":[{"name":"1","x":2,"y":10},{"name":"2","x":38,"y":10}]},
                {"id":"led1","type":"LED","bounding_box":{"x":80,"y":0,"width":40,"height":20},
                 "pins":[{"name":"a","x":82,"y":10},{"name":"k","x":118,"y":10}]}
              ],
              "wires":[{"from":"r1.1","to":"led1.a"}]}"#,
        );
        let plan = plan(&parsed, &[request("led1.a", "r1.1")], 8.0, 4.0);
        assert!(plan.wires.is_empty(), "{plan:?}");
        assert_eq!(plan.skipped.len(), 1);
        assert!(
            plan.skipped[0].reason.contains("electrical node"),
            "{plan:?}"
        );
    }

    #[test]
    fn clear_path_is_routed_between_the_exact_pins() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"r1","type":"Resistor","bounding_box":{"x":0,"y":0,"width":40,"height":20},
                 "pins":[{"name":"1","x":2,"y":10},{"name":"2","x":38,"y":10}]},
                {"id":"led1","type":"LED","bounding_box":{"x":120,"y":80,"width":40,"height":20},
                 "pins":[{"name":"a","x":122,"y":90},{"name":"k","x":158,"y":90}]}
              ],"wires":[]}"#,
        );
        let plan = plan(&parsed, &[request("r1.2", "led1.a")], 8.0, 4.0);
        assert_eq!(plan.wires.len(), 1, "{plan:?}");
        let wire = &plan.wires[0];
        assert_eq!(wire.points.first(), Some(&Point { x: 38.0, y: 10.0 }));
        assert_eq!(wire.points.last(), Some(&Point { x: 122.0, y: 90.0 }));
        assert_eq!(wire.color, "blue");
        for pair in wire.points.windows(2) {
            let dx = (pair[1].x - pair[0].x).abs();
            let dy = (pair[1].y - pair[0].y).abs();
            assert!(dx < 0.01 || dy < 0.01, "diagonal segment {pair:?}");
        }
        assert!(wire.length_px >= 164.0, "{}", wire.length_px);
    }

    #[test]
    fn a_body_between_the_pins_is_routed_around() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"r1","type":"Resistor","bounding_box":{"x":0,"y":40,"width":40,"height":20},
                 "pins":[{"name":"1","x":2,"y":50},{"name":"2","x":38,"y":50}]},
                {"id":"led1","type":"LED","bounding_box":{"x":160,"y":40,"width":40,"height":20},
                 "pins":[{"name":"a","x":162,"y":50},{"name":"k","x":198,"y":50}]},
                {"id":"wall","type":"Breadboard Small","bounding_box":{"x":70,"y":0,"width":60,"height":120},
                 "pins":[{"name":"a1","x":75,"y":5}]}
              ],"wires":[]}"#,
        );
        let plan = plan(&parsed, &[request("r1.2", "led1.a")], 8.0, 4.0);
        assert_eq!(plan.wires.len(), 1, "{plan:?}");
        let wall = BoundingBox {
            x: 70.0,
            y: 0.0,
            width: 60.0,
            height: 120.0,
        };
        for point in &plan.wires[0].points {
            let inside = point.x > wall.x + 1.0
                && point.x < wall.right() - 1.0
                && point.y > wall.y + 1.0
                && point.y < wall.bottom() - 1.0;
            assert!(!inside, "path point {point:?} is inside the wall");
        }
    }

    #[test]
    fn duplicate_requests_collapse_to_one_wire() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"r1","type":"Resistor","bounding_box":{"x":0,"y":0,"width":40,"height":20},
                 "pins":[{"name":"1","x":2,"y":10},{"name":"2","x":38,"y":10}]},
                {"id":"led1","type":"LED","bounding_box":{"x":120,"y":0,"width":40,"height":20},
                 "pins":[{"name":"a","x":122,"y":10}]}
              ],"wires":[]}"#,
        );
        let plan = plan(
            &parsed,
            &[request("r1.2", "led1.a"), request("led1.a", "r1.2")],
            8.0,
            4.0,
        );
        assert_eq!(plan.wires.len(), 1, "{plan:?}");
        assert_eq!(plan.skipped.len(), 1);
        assert!(plan.skipped[0].reason.contains("duplicate"));
    }

    #[test]
    fn pins_without_coordinates_are_reported_not_guessed() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"r1","type":"Resistor","bounding_box":{"x":0,"y":0,"width":40,"height":20},
                 "pins":[{"name":"1","x":2,"y":10},{"name":"2"}]},
                {"id":"led1","type":"LED","pins":[{"name":"a","x":122,"y":10}]}
              ],"wires":[]}"#,
        );
        let plan = plan(&parsed, &[request("r1.2", "led1.a")], 8.0, 4.0);
        assert!(plan.wires.is_empty());
        assert_eq!(plan.problems.len(), 1);
        assert!(plan.problems[0].contains("no screen coordinate"), "{plan:?}");
    }

    #[test]
    fn unknown_endpoints_are_reported() {
        let parsed = netlist(
            r#"{"components":[{"id":"r1","type":"Resistor","pins":[{"name":"1","x":1,"y":1}]}],"wires":[]}"#,
        );
        let plan = plan(&parsed, &[request("r1.1", "zz.9")], 8.0, 4.0);
        assert!(plan.wires.is_empty());
        assert_eq!(plan.problems.len(), 1);
        assert!(plan.problems[0].contains("no component"), "{plan:?}");
    }

    #[test]
    fn every_planned_wire_is_axis_aligned_and_non_empty() {
        let parsed = netlist(
            r#"{"components":[
                {"id":"u1","type":"Arduino Uno R3","bounding_box":{"x":0,"y":0,"width":80,"height":60},
                 "pins":[{"name":"5V","x":10,"y":10},{"name":"GND","x":10,"y":30},{"name":"D13","x":70,"y":20}]},
                {"id":"r1","type":"Resistor","bounding_box":{"x":160,"y":0,"width":40,"height":20},
                 "pins":[{"name":"1","x":162,"y":10},{"name":"2","x":198,"y":10}]},
                {"id":"led1","type":"LED","bounding_box":{"x":160,"y":80,"width":40,"height":20},
                 "pins":[{"name":"a","x":162,"y":90},{"name":"k","x":198,"y":90}]}
              ],"wires":[]}"#,
        );
        let plan = plan(
            &parsed,
            &[
                request("u1.5V", "r1.1"),
                request("r1.2", "led1.a"),
                request("led1.k", "u1.GND"),
                request("u1.D13", "r1.1"),
            ],
            8.0,
            4.0,
        );
        assert_eq!(plan.wires.len(), 4, "{plan:?}");
        assert_eq!(plan.wires[0].color, SUPPLY_COLOR);
        assert_eq!(plan.wires[2].color, GROUND_COLOR);
        for wire in &plan.wires {
            assert!(wire.points.len() >= 2, "{wire:?}");
            for pair in wire.points.windows(2) {
                let dx = (pair[1].x - pair[0].x).abs();
                let dy = (pair[1].y - pair[0].y).abs();
                assert!(dx < 0.01 || dy < 0.01, "diagonal segment in {wire:?}");
            }
        }
    }
}
