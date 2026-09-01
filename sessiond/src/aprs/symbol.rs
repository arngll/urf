// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS symbol display names.
//!
//! Maps APRS symbol table/code pairs to human-readable names.
//! Reference: APRS101.PDF Chapter 20, Appendix 2.

/// Return a human-readable name for an APRS symbol.
///
/// `table` is `b'/'` for primary table, `b'\\'` for secondary (alternate) table.
/// `code` is the symbol code character (ASCII 0x21–0x7E).
///
/// Returns `"Unknown"` for unrecognized symbols.
pub fn symbol_name(table: u8, code: u8) -> &'static str {
    match table {
        b'/' => primary_symbol_name(code),
        b'\\' => alternate_symbol_name(code),
        // Overlay characters (0-9, A-Z) use alternate table codes
        b'0'..=b'9' | b'A'..=b'Z' => alternate_symbol_name(code),
        _ => "Unknown",
    }
}

/// Primary symbol table (table = '/').
fn primary_symbol_name(code: u8) -> &'static str {
    match code {
        b'!' => "Police Station",
        b'"' => "Reserved",
        b'#' => "Digi",
        b'$' => "Phone",
        b'%' => "DX Cluster",
        b'&' => "HF Gateway",
        b'\'' => "Small Aircraft",
        b'(' => "Mobile Satellite Station",
        b')' => "Wheelchair",
        b'*' => "Snowmobile",
        b'+' => "Red Cross",
        b',' => "Boy Scouts",
        b'-' => "House QTH",
        b'.' => "X",
        b'/' => "Red Dot",
        b'0' => "Circle (0)",
        b'1' => "Circle (1)",
        b'2' => "Circle (2)",
        b'3' => "Circle (3)",
        b'4' => "Circle (4)",
        b'5' => "Circle (5)",
        b'6' => "Circle (6)",
        b'7' => "Circle (7)",
        b'8' => "Circle (8)",
        b'9' => "Circle (9)",
        b':' => "Fire",
        b';' => "Campground",
        b'<' => "Motorcycle",
        b'=' => "Railroad Engine",
        b'>' => "Car",
        b'?' => "File Server",
        b'@' => "Hurricane/Tropical Storm",
        b'A' => "Aid Station",
        b'B' => "BBS",
        b'C' => "Canoe",
        b'D' => "Reserved",
        b'E' => "Eyeball",
        b'F' => "Tractor",
        b'G' => "Grid Square",
        b'H' => "Hotel",
        b'I' => "TCP/IP",
        b'J' => "Reserved",
        b'K' => "School",
        b'L' => "PC User",
        b'M' => "MacAPRS",
        b'N' => "NTS Station",
        b'O' => "Balloon",
        b'P' => "Police",
        b'Q' => "TBD",
        b'R' => "Rec Vehicle",
        b'S' => "Shuttle",
        b'T' => "SSTV",
        b'U' => "Bus",
        b'V' => "ATV",
        b'W' => "National Weather Service",
        b'X' => "Helicopter",
        b'Y' => "Yacht",
        b'Z' => "WinAPRS",
        b'[' => "Jogger",
        b'\\' => "Triangle",
        b']' => "PBBS",
        b'^' => "Large Aircraft",
        b'_' => "Weather Station",
        b'`' => "Dish Antenna",
        b'a' => "Ambulance",
        b'b' => "Bike",
        b'c' => "Incident Command Post",
        b'd' => "Fire Dept",
        b'e' => "Horse",
        b'f' => "Fire Truck",
        b'g' => "Glider",
        b'h' => "Hospital",
        b'i' => "IOTA",
        b'j' => "Jeep",
        b'k' => "Truck",
        b'l' => "Laptop",
        b'm' => "Mic-E Repeater",
        b'n' => "Node",
        b'o' => "EOC",
        b'p' => "Rover (dog)",
        b'q' => "Grid Square (2)",
        b'r' => "Repeater",
        b's' => "Ship (power boat)",
        b't' => "Truck Stop",
        b'u' => "Truck (18-wheeler)",
        b'v' => "Van",
        b'w' => "Water Station",
        b'x' => "XAPRS (Unix)",
        b'y' => "Yagi",
        b'z' => "Shelter",
        _ => "Unknown",
    }
}

/// Alternate symbol table (table = '\\').
fn alternate_symbol_name(code: u8) -> &'static str {
    match code {
        b'!' => "Emergency",
        b'"' => "Reserved",
        b'#' => "Digi (alt)",
        b'$' => "Bank/ATM",
        b'%' => "Reserved",
        b'&' => "Diamond (alt)",
        b'\'' => "Crash Site",
        b'(' => "Cloudy",
        b')' => "Firenet MEO",
        b'*' => "Snow",
        b'+' => "Church",
        b',' => "Girl Scouts",
        b'-' => "House (HF)",
        b'.' => "Ambiguous",
        b'/' => "Reserved",
        b'0' => "Circle (alt)",
        b'1' => "Reserved",
        b'2' => "Reserved",
        b'3' => "Reserved",
        b'4' => "Reserved",
        b'5' => "Reserved",
        b'6' => "Reserved",
        b'7' => "Reserved",
        b'8' => "802.11",
        b'9' => "Gas Station",
        b':' => "Hail",
        b';' => "Park/Picnic",
        b'<' => "Advisory",
        b'=' => "Reserved",
        b'>' => "Car (alt)",
        b'?' => "Info Kiosk",
        b'@' => "Hurricane",
        b'A' => "Box",
        b'B' => "Blowing Snow",
        b'C' => "Coast Guard",
        b'D' => "Drizzle",
        b'E' => "Smoke",
        b'F' => "Freezing Rain",
        b'G' => "Snow Shower",
        b'H' => "Haze",
        b'I' => "Rain Shower",
        b'J' => "Lightning",
        b'K' => "Kenwood",
        b'L' => "Lighthouse",
        b'M' => "Reserved",
        b'N' => "Navigation Buoy",
        b'O' => "Rocket",
        b'P' => "Parking",
        b'Q' => "Earthquake",
        b'R' => "Restaurant",
        b'S' => "Satellite/Pacsat",
        b'T' => "Thunderstorm",
        b'U' => "Sunny",
        b'V' => "VORTAC Nav Aid",
        b'W' => "NWS Site (alt)",
        b'X' => "Pharmacy",
        b'Y' => "Reserved",
        b'Z' => "Reserved",
        b'[' => "Wall Cloud",
        b'\\' => "Reserved",
        b']' => "Reserved",
        b'^' => "Large Aircraft (alt)",
        b'_' => "WX Station (blue)",
        b'`' => "Rain",
        b'a' => "ARRL/ARES",
        b'b' => "Blowing Dust",
        b'c' => "Civil Defense/RACES",
        b'd' => "DX Spot",
        b'e' => "Sleet",
        b'f' => "Funnel Cloud",
        b'g' => "Gale Flags",
        b'h' => "HAM Store",
        b'i' => "Indoor Short Range",
        b'j' => "WorkZone",
        b'k' => "SUV/ATV",
        b'l' => "Area Locations",
        b'm' => "Milepost",
        b'n' => "Triangle (alt)",
        b'o' => "Small Circle",
        b'p' => "Partly Cloudy",
        b'q' => "Reserved",
        b'r' => "Restrooms",
        b's' => "Ship (alt)",
        b't' => "Tornado",
        b'u' => "Truck (alt)",
        b'v' => "Van (alt)",
        b'w' => "Flooding",
        b'x' => "Reserved",
        b'y' => "Skywarn",
        b'z' => "Shelter (alt)",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_symbols() {
        assert_eq!(symbol_name(b'/', b'-'), "House QTH");
        assert_eq!(symbol_name(b'/', b'>'), "Car");
        assert_eq!(symbol_name(b'/', b'h'), "Hospital");
        assert_eq!(symbol_name(b'/', b'#'), "Digi");
        assert_eq!(symbol_name(b'/', b'r'), "Repeater");
        assert_eq!(symbol_name(b'/', b'_'), "Weather Station");
        assert_eq!(symbol_name(b'/', b'^'), "Large Aircraft");
        assert_eq!(symbol_name(b'/', b'Y'), "Yacht");
    }

    #[test]
    fn alternate_symbols() {
        assert_eq!(symbol_name(b'\\', b'!'), "Emergency");
        assert_eq!(symbol_name(b'\\', b'+'), "Church");
        assert_eq!(symbol_name(b'\\', b'L'), "Lighthouse");
        assert_eq!(symbol_name(b'\\', b'R'), "Restaurant");
        assert_eq!(symbol_name(b'\\', b'9'), "Gas Station");
    }

    #[test]
    fn overlay_uses_alternate() {
        // Overlay characters 0-9, A-Z use the alternate table
        assert_eq!(symbol_name(b'1', b'!'), "Emergency");
        assert_eq!(symbol_name(b'A', b'R'), "Restaurant");
    }

    #[test]
    fn unknown_symbol() {
        assert_eq!(symbol_name(b'/', 0xFF), "Unknown");
        assert_eq!(symbol_name(0xFF, b'A'), "Unknown");
    }
}
