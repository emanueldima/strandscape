#[cfg(test)]
mod tests;

use {
    crate::tiles::TileInfo,
    glam::{DMat4, DVec3, DVec4, Mat4},
    std::f64::consts::PI,
    thiserror::Error,
};

pub(crate) struct MapFrame {
    /// Longitude/latitude in degrees at world zero; X is east and Z is south.
    pub(crate) origin: [f64; 2],
    /// North/south world units per degree; longitude uses the origin's cosine.
    pub(crate) units_per_degree: f64,
    pub(crate) elevation_units_per_meter: f64,
    /// Must contain all ground heights so elevated geometry is not culled.
    pub(crate) elevation_range_m: [f64; 2],
}

pub(crate) struct TileDetail {
    pub(crate) zoom: u8,
    pub(crate) max_tiles: usize,
}

#[derive(Debug, Error, PartialEq)]
pub(crate) enum SelectError {
    #[error("Invalid camera matrix")]
    InvalidView,
    #[error("Invalid geographic frame or elevation bounds")]
    InvalidMap,
    #[error("Invalid tile zoom or budget")]
    InvalidDetail,
    #[error("Visible tile coverage exceeds the tile budget")]
    BudgetExceeded,
}

/// Selects conservative canonical XYZ coverage with WebGPU's zero-to-one depth.
pub(crate) fn select_tiles(
    clip_from_world: Mat4,
    map: &MapFrame,
    detail: &TileDetail,
) -> Result<Vec<TileInfo>, SelectError> {
    let view = clip_from_world.as_dmat4();
    if !view.is_finite() || view.determinant() == 0.0 {
        return Err(SelectError::InvalidView);
    }
    if detail.zoom > MAX_ZOOM || detail.max_tiles == 0 {
        return Err(SelectError::InvalidDetail);
    }
    if !map.origin.iter().all(|value| value.is_finite())
        || map.origin[0].abs() > LONGITUDE_SPAN * 0.5
        || map.origin[1].abs() > MAX_LATITUDE
        || !map.units_per_degree.is_finite()
        || map.units_per_degree <= 0.0
        || !map.elevation_units_per_meter.is_finite()
        || map.elevation_units_per_meter < 0.0
        || !map.elevation_range_m.iter().all(|value| value.is_finite())
        || map.elevation_range_m[0] > map.elevation_range_m[1]
    {
        return Err(SelectError::InvalidMap);
    }

    // Match sculptor's planar mapping; retain degree precision at high zoom.
    let longitude_scale = map.units_per_degree * map.origin[1].to_radians().cos().max(MIN_COS_LAT);
    let clip_from_geo = view
        * DMat4::from_cols(
            DVec4::new(longitude_scale, 0.0, 0.0, 0.0),
            DVec4::new(0.0, 0.0, -map.units_per_degree, 0.0),
            DVec4::new(0.0, map.elevation_units_per_meter, 0.0, 0.0),
            DVec4::new(
                -map.origin[0] * longitude_scale,
                0.0,
                map.origin[1] * map.units_per_degree,
                1.0,
            ),
        );
    if !clip_from_geo.is_finite() {
        return Err(SelectError::InvalidMap);
    }

    // WebGPU uses -w <= x,y <= w and 0 <= z <= w, including horizon views.
    let planes = [
        clip_from_geo.row(3) + clip_from_geo.row(0),
        clip_from_geo.row(3) - clip_from_geo.row(0),
        clip_from_geo.row(3) + clip_from_geo.row(1),
        clip_from_geo.row(3) - clip_from_geo.row(1),
        clip_from_geo.row(2),
        clip_from_geo.row(3) - clip_from_geo.row(2),
    ];
    let mut pending = vec![TileInfo {
        zoom: 0,
        x: 0,
        y: 0,
    }];
    let mut selected = Vec::new();
    while let Some(info) = pending.pop() {
        let width = f64::from(1_u32 << info.zoom);
        let longitude = [info.x, info.x + 1].map(|x| (f64::from(x) / width - 0.5) * LONGITUDE_SPAN);
        let latitude = [info.y, info.y + 1].map(|y| {
            (PI * (1.0 - 2.0 * f64::from(y) / width))
                .sinh()
                .atan()
                .to_degrees()
        });
        let minimum = DVec3::new(longitude[0], latitude[1], map.elevation_range_m[0]);
        let maximum = DVec3::new(longitude[1], latitude[0], map.elevation_range_m[1]);

        // Reject only when the entire height envelope lies outside one plane.
        if planes.iter().any(|plane| {
            let corner = DVec3::select(plane.truncate().cmpge(DVec3::ZERO), maximum, minimum);
            let terms = *plane * corner.extend(1.0);
            terms.element_sum() < -CLIP_TOLERANCE * terms.abs().element_sum()
        }) {
            continue;
        }
        if info.zoom == detail.zoom {
            if selected.len() == detail.max_tiles {
                return Err(SelectError::BudgetExceeded);
            }
            selected.push(info);
            continue;
        }

        // Visit northwest first without enumerating every tile at the target zoom.
        for y in (0..2).rev() {
            for x in (0..2).rev() {
                pending.push(TileInfo {
                    zoom: info.zoom + 1,
                    x: info.x * 2 + x,
                    y: info.y * 2 + y,
                });
            }
        }
    }
    Ok(selected)
}

const MAX_ZOOM: u8 = 31;
const LONGITUDE_SPAN: f64 = 360.0;
const MAX_LATITUDE: f64 = 90.0;
const MIN_COS_LAT: f64 = 0.01;
// Keep shared boundaries despite roundoff, independent of homogeneous matrix scale.
const CLIP_TOLERANCE: f64 = 16.0 * f64::EPSILON;
