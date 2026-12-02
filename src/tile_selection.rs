#[cfg(test)]
mod tests;

use {
    crate::tiles::TileInfo,
    glam::{DMat4, DVec3, DVec4, Mat4, Vec3},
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
    /// Every selected tile lies within these zooms.
    pub(crate) min_zoom: u8,
    pub(crate) max_zoom: u8,
    /// Camera position in world units.
    pub(crate) eye: Vec3,
    /// Tiles wider than this share of their distance from the eye are split.
    pub(crate) split_ratio: f64,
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
/// Tiles never overlap, get coarser with distance, and come nearest first.
/// A spent budget leaves tiles coarser; only missing the minimum zoom is an error.
pub(crate) fn select_tiles(
    clip_from_world: Mat4,
    map: &MapFrame,
    detail: &TileDetail,
) -> Result<Vec<TileInfo>, SelectError> {
    let view = clip_from_world.as_dmat4();
    if !view.is_finite() || view.determinant() == 0.0 {
        return Err(SelectError::InvalidView);
    }
    if detail.min_zoom > detail.max_zoom
        || detail.max_zoom > MAX_ZOOM
        || detail.max_tiles == 0
        || !detail.eye.is_finite()
        || detail.split_ratio.is_nan()
        || detail.split_ratio <= 0.0
    {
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
    // Reject only when the entire height envelope lies outside one plane.
    let visible = |info: TileInfo| {
        let [west, south, east, north] = info.bounds();
        let minimum = DVec3::new(west, south, map.elevation_range_m[0]);
        let maximum = DVec3::new(east, north, map.elevation_range_m[1]);
        planes.iter().all(|plane| {
            let corner = DVec3::select(plane.truncate().cmpge(DVec3::ZERO), maximum, minimum);
            let terms = *plane * corner.extend(1.0);
            terms.element_sum() >= -CLIP_TOLERANCE * terms.abs().element_sum()
        })
    };
    // Compare a tile's width with the distance from the eye to its nearest sea-level point.
    let eye = detail.eye.as_dvec3();
    let measure = |info: TileInfo| {
        let [west, south, east, north] = info.bounds();
        let x = [west, east].map(|value| (value - map.origin[0]) * longitude_scale);
        let z = [north, south].map(|value| (map.origin[1] - value) * map.units_per_degree);
        let nearest = DVec3::new(eye.x.clamp(x[0], x[1]), 0.0, eye.z.clamp(z[0], z[1]));
        let distance = eye.distance(nearest).max(f64::MIN_POSITIVE);
        Candidate {
            info,
            distance,
            ratio: (x[1] - x[0]) / distance,
        }
    };

    // Split the tile that looks largest until all are fine enough or the budget is spent.
    let world = TileInfo {
        zoom: 0,
        x: 0,
        y: 0,
    };
    let mut selected: Vec<_> = [world]
        .into_iter()
        .filter(|&info| visible(info))
        .map(measure)
        .collect();
    loop {
        let largest = selected
            .iter()
            .enumerate()
            .filter(|(_, tile)| {
                tile.info.zoom < detail.min_zoom
                    || (tile.info.zoom < detail.max_zoom && tile.ratio > detail.split_ratio)
            })
            // Reach the minimum zoom everywhere before spending tiles on detail.
            .max_by(|(_, a), (_, b)| {
                let required = |tile: &Candidate| tile.info.zoom < detail.min_zoom;
                required(a)
                    .cmp(&required(b))
                    .then(a.ratio.total_cmp(&b.ratio))
            });
        let Some((index, tile)) = largest else {
            break;
        };
        let children: Vec<_> = tile
            .info
            .children()
            .into_iter()
            .filter(|&info| visible(info))
            .map(measure)
            .collect();
        if selected.len() - 1 + children.len() > detail.max_tiles {
            if tile.info.zoom < detail.min_zoom {
                return Err(SelectError::BudgetExceeded);
            }
            break;
        }
        selected.splice(index..=index, children);
    }
    selected.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    Ok(selected.into_iter().map(|tile| tile.info).collect())
}

struct Candidate {
    info: TileInfo,
    distance: f64,
    ratio: f64,
}

const MAX_ZOOM: u8 = 31;
const LONGITUDE_SPAN: f64 = 360.0;
const MAX_LATITUDE: f64 = 90.0;
const MIN_COS_LAT: f64 = 0.01;
// Keep shared boundaries despite roundoff, independent of homogeneous matrix scale.
const CLIP_TOLERANCE: f64 = 16.0 * f64::EPSILON;
