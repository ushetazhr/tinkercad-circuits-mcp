//! Breadboard internal bus topology.
//!
//! A solderless breadboard is not a bag of independent holes: the two power
//! rails run the length of the board, and each column is split into two
//! five-hole strips (a–e and f–j). Wires that join two holes already on the
//! same internal bus are redundant, and the electrical linter has to treat them
//! as one node. This module owns that knowledge so both features agree.

use std::fmt;

/// Board size drives which column numbers exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreadboardSize {
    Small,
    Large,
}

impl BreadboardSize {
    /// Tinkercad's Breadboard Small has 30 columns, the Large one 63.
    pub fn max_column(self) -> u32 {
        match self {
            BreadboardSize::Small => 30,
            BreadboardSize::Large => 63,
        }
    }

    /// Read the size out of a component type string. Unknown boards are treated
    /// as Large so a legitimate column is never rejected by mistake.
    pub fn from_component_type(component_type: &str) -> Self {
        let lower = component_type.to_lowercase();
        if lower.contains("small") || lower.contains("mini") || lower.contains("half") {
            BreadboardSize::Small
        } else {
            BreadboardSize::Large
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_lowercase();
        if lower.contains("breadboard") {
            Some(Self::from_component_type(&lower))
        } else {
            None
        }
    }
}

/// Which half of a column a hole belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Half {
    Top,
    Bottom,
}

/// One internally connected group of holes on a single board.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Bus {
    PositiveRail,
    NegativeRail,
    Strip { column: u32, half: Half },
}

impl fmt::Display for Bus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bus::PositiveRail => write!(f, "rail:+"),
            Bus::NegativeRail => write!(f, "rail:-"),
            Bus::Strip { column, half } => match half {
                Half::Top => write!(f, "strip:{}a-e", column),
                Half::Bottom => write!(f, "strip:{}f-j", column),
            },
        }
    }
}

fn rail_of(name: &str) -> Option<Bus> {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    let positive = lower.starts_with('+')
        || lower.starts_with("pos")
        || lower.starts_with("vcc")
        || lower.starts_with("v+")
        || lower.contains("plus")
        || lower == "v";
    let negative = lower.starts_with('-')
        || lower.starts_with("neg")
        || lower.starts_with("gnd")
        || lower.starts_with("v-")
        || lower.contains("minus")
        || lower.contains("ground");
    if positive && !negative {
        Some(Bus::PositiveRail)
    } else if negative && !positive {
        Some(Bus::NegativeRail)
    } else {
        None
    }
}

/// Split a strip hole name into its letter and column number, accepting both
/// `a1` and `1a` spellings.
///
/// Only lowercase hole letters are accepted: Tinkercad names board pins in
/// capitals (`D13`, `A0`, `5V`), so rejecting capitals keeps an Arduino header
/// from being mistaken for a breadboard column.
fn split_hole(name: &str) -> Option<(char, u32)> {
    let trimmed = name.trim();
    let mut letters = String::new();
    let mut digits = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_lowercase() {
            letters.push(ch);
        } else if ch.is_ascii_digit() {
            digits.push(ch);
        } else if ch == '_' || ch == '-' || ch == ' ' {
            continue;
        } else {
            return None;
        }
    }
    if letters.chars().count() != 1 || digits.is_empty() {
        return None;
    }
    let column: u32 = digits.parse().ok()?;
    Some((letters.chars().next()?, column))
}

fn half_of(letter: char) -> Option<Half> {
    match letter {
        'a'..='e' => Some(Half::Top),
        'f'..='j' => Some(Half::Bottom),
        _ => None,
    }
}

/// Which internal bus a breadboard hole belongs to, if any.
pub fn bus_for_pin(name: &str, size: BreadboardSize) -> Option<Bus> {
    if let Some(bus) = rail_of(name) {
        return Some(bus);
    }
    let (letter, column) = split_hole(name)?;
    if column == 0 || column > size.max_column() {
        return None;
    }
    Some(Bus::Strip {
        column,
        half: half_of(letter)?,
    })
}

/// True when two holes on the same board are joined by the board itself.
pub fn internally_connected(a: &str, b: &str, size: BreadboardSize) -> bool {
    match (bus_for_pin(a, size), bus_for_pin(b, size)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Classify a hole as a power rail, for colour selection.
pub fn is_positive_rail(name: &str) -> bool {
    rail_of(name) == Some(Bus::PositiveRail)
}

pub fn is_negative_rail(name: &str) -> bool {
    rail_of(name) == Some(Bus::NegativeRail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_column_same_half_is_connected() {
        assert!(internally_connected("a1", "c1", BreadboardSize::Small));
        assert!(internally_connected("e1", "a1", BreadboardSize::Small));
        assert!(internally_connected("f12", "j12", BreadboardSize::Large));
    }

    #[test]
    fn the_two_halves_of_a_column_are_separate() {
        assert!(!internally_connected("a1", "f1", BreadboardSize::Small));
        assert!(!internally_connected("e7", "j7", BreadboardSize::Small));
    }

    #[test]
    fn neighbouring_columns_are_separate() {
        assert!(!internally_connected("a1", "a2", BreadboardSize::Small));
    }

    #[test]
    fn rails_span_the_whole_board_but_never_touch_each_other() {
        assert!(internally_connected("+", "+", BreadboardSize::Large));
        assert!(internally_connected("-", "-", BreadboardSize::Large));
        assert!(internally_connected("+1", "+25", BreadboardSize::Large));
        assert!(!internally_connected("+", "-", BreadboardSize::Large));
        assert!(!internally_connected("+", "a1", BreadboardSize::Large));
    }

    #[test]
    fn board_size_bounds_the_valid_columns() {
        assert!(bus_for_pin("a30", BreadboardSize::Small).is_some());
        assert!(bus_for_pin("a31", BreadboardSize::Small).is_none());
        assert!(bus_for_pin("a31", BreadboardSize::Large).is_some());
        assert!(bus_for_pin("j63", BreadboardSize::Large).is_some());
        assert!(bus_for_pin("j64", BreadboardSize::Large).is_none());
    }

    #[test]
    fn component_types_map_to_sizes() {
        assert_eq!(
            BreadboardSize::from_component_type("Breadboard Small"),
            BreadboardSize::Small
        );
        assert_eq!(
            BreadboardSize::from_component_type("Breadboard Large"),
            BreadboardSize::Large
        );
        // Unknown boards accept the widest column range.
        assert_eq!(
            BreadboardSize::from_component_type("Breadboard"),
            BreadboardSize::Large
        );
    }

    #[test]
    fn non_holes_are_not_strips() {
        assert!(bus_for_pin("D13", BreadboardSize::Large).is_none());
        assert!(bus_for_pin("a", BreadboardSize::Large).is_none());
        assert!(bus_for_pin("", BreadboardSize::Large).is_none());
        assert!(bus_for_pin("anode", BreadboardSize::Large).is_none());
    }

    #[test]
    fn reverse_hole_spelling_is_understood() {
        assert_eq!(
            bus_for_pin("1a", BreadboardSize::Small),
            bus_for_pin("a1", BreadboardSize::Small)
        );
    }

    #[test]
    fn rail_predicates_match_the_rail_buses() {
        assert!(is_positive_rail("+"));
        assert!(is_positive_rail("VCC"));
        assert!(is_negative_rail("-"));
        assert!(is_negative_rail("GND"));
        assert!(!is_positive_rail("a1"));
        assert!(!is_negative_rail("a1"));
    }
}
