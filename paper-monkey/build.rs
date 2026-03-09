//! Build script: classify a lat/lng grid as land, ocean, or polar ice.
//!
//! Parses Natural Earth 110m land GeoJSON and writes a 720×360 binary
//! mask (0.5° per cell).  Values: 0 = ocean, 1 = land, 2 = polar ice.

use std::env;
use std::fs;
use std::path::Path;

const W: usize = 720;
const H: usize = 360;
const STEP: f64 = 0.5; // degrees per cell

/// Latitude threshold for polar ice caps (approximate Arctic/Antarctic circles).
const POLAR_LAT: f64 = 66.5;

fn main() {
    println!("cargo:rerun-if-changed=data/ne_110m_land.geojson");

    let geojson_path = Path::new("data/ne_110m_land.geojson");
    let raw = fs::read_to_string(geojson_path).expect("failed to read ne_110m_land.geojson");
    let geojson: serde_json::Value = serde_json::from_str(&raw).expect("invalid GeoJSON");

    let polygons = extract_polygons(&geojson);

    // Generate a 720×360 mask (0.5° resolution).
    // row 0 = lat +89.75, row 359 = lat -89.75
    // col 0 = lng -179.75, col 719 = lng +179.75
    let mut mask = vec![0u8; W * H];

    for row in 0..H {
        let lat = 90.0 - STEP * 0.5 - row as f64 * STEP;
        for col in 0..W {
            let lng = -180.0 + STEP * 0.5 + col as f64 * STEP;

            if lat.abs() > POLAR_LAT {
                // Polar region — mark as ice regardless of land/ocean.
                mask[row * W + col] = 2;
            } else if is_land(lat, lng, &polygons) {
                mask[row * W + col] = 1;
            }
        }
    }

    let out_dir = env::var("OUT_DIR").unwrap();
    let dest = Path::new(&out_dir).join("land_mask.bin");
    fs::write(&dest, &mask).expect("failed to write land_mask.bin");
}

fn extract_polygons(geojson: &serde_json::Value) -> Vec<Vec<(f64, f64)>> {
    let mut rings = Vec::new();
    let features = geojson["features"].as_array().expect("no features array");
    for feature in features {
        let geom = &feature["geometry"];
        let geom_type = geom["type"].as_str().unwrap_or("");
        let coords = &geom["coordinates"];
        match geom_type {
            "Polygon" => {
                if let Some(exterior) = coords.get(0)
                    && let Some(ring) = parse_ring(exterior)
                {
                    rings.push(ring);
                }
            }
            "MultiPolygon" => {
                if let Some(polys) = coords.as_array() {
                    for poly in polys {
                        if let Some(exterior) = poly.get(0)
                            && let Some(ring) = parse_ring(exterior)
                        {
                            rings.push(ring);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    rings
}

fn parse_ring(value: &serde_json::Value) -> Option<Vec<(f64, f64)>> {
    let arr = value.as_array()?;
    let ring: Vec<(f64, f64)> = arr
        .iter()
        .filter_map(|pt| {
            let a = pt.as_array()?;
            Some((a[0].as_f64()?, a[1].as_f64()?))
        })
        .collect();
    if ring.len() >= 3 { Some(ring) } else { None }
}

fn point_in_polygon(lat: f64, lng: f64, ring: &[(f64, f64)]) -> bool {
    let (x, y) = (lng, lat);
    let mut inside = false;
    let n = ring.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn is_land(lat: f64, lng: f64, polygons: &[Vec<(f64, f64)>]) -> bool {
    polygons.iter().any(|ring| point_in_polygon(lat, lng, ring))
}
