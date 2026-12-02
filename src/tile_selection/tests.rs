use {
    super::*,
    crate::camera::{Camera, CameraConfig},
    glam::{Vec2, Vec3},
    std::f64::consts::PI,
};

#[test]
fn selects_overhead_tile() {
    let camera = camera(Vec3::Y * 10.0, Vec3::ZERO);
    let selected =
        select_tiles(camera.clip_from_world(ASPECT).unwrap(), &frame(), &detail()).unwrap();
    assert_eq!(
        selected,
        [TileInfo {
            zoom: 3,
            x: 3,
            y: 3
        }]
    );
}

#[test]
fn covers_tilted_view() {
    let camera = camera(Vec3::new(0.0, 8.0, 12.0), Vec3::ZERO);
    let map = frame();
    let detail = fixed(5, 1024);
    let selected = select_tiles(camera.clip_from_world(ASPECT).unwrap(), &map, &detail).unwrap();
    assert!(selected.len() > 1);
    assert_surface_covered(&camera, &map, &selected, detail.max_zoom, 0.0);
}

#[test]
fn covers_horizon_view() {
    let camera = camera(Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.0, 2.0, -10.0));
    let map = frame();
    let detail = fixed(5, 1024);
    let selected = select_tiles(camera.clip_from_world(ASPECT).unwrap(), &map, &detail).unwrap();
    assert!(!selected.is_empty());
    assert!(selected.len() < detail.max_tiles);
    assert_surface_covered(&camera, &map, &selected, detail.max_zoom, 0.0);
}

#[test]
fn includes_elevated_terrain() {
    let camera = camera(Vec3::new(0.0, 5.0, 0.0), Vec3::new(0.0, 10.0, -10.0));
    let matrix = camera.clip_from_world(ASPECT).unwrap();
    let mut map = frame();
    let detail = fixed(5, 1024);
    assert!(select_tiles(matrix, &map, &detail).unwrap().is_empty());

    map.elevation_range_m = [0.0, 1000.0];
    let selected = select_tiles(matrix, &map, &detail).unwrap();
    assert_surface_covered(&camera, &map, &selected, detail.max_zoom, 1000.0);
}

#[test]
fn includes_negative_elevation() {
    let camera = camera(Vec3::new(0.0, -5.0, 0.0), Vec3::new(0.0, -10.0, -10.0));
    let mut map = frame();
    map.elevation_range_m = [-1000.0, 0.0];
    let detail = fixed(5, 1024);
    let selected = select_tiles(camera.clip_from_world(ASPECT).unwrap(), &map, &detail).unwrap();
    assert_surface_covered(&camera, &map, &selected, detail.max_zoom, -1000.0);
}

#[test]
fn rejects_invisible_tiles() {
    let camera = camera(Vec3::Y * 10.0, Vec3::Y * 20.0);
    assert!(
        select_tiles(camera.clip_from_world(ASPECT).unwrap(), &frame(), &detail(),)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn clips_near_and_far() {
    let view = Mat4::look_at_rh(Vec3::Y * 10.0, Vec3::ZERO, -Vec3::Z);
    for (near, far) in [(11.0, 20.0), (0.1, 9.0)] {
        let matrix = Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, near, far) * view;
        assert!(
            select_tiles(matrix, &frame(), &detail())
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn retains_enclosing_tile() {
    let camera = camera(Vec3::Y * 10.0, Vec3::ZERO);
    let detail = fixed(0, 1);
    assert_eq!(
        select_tiles(camera.clip_from_world(ASPECT).unwrap(), &frame(), &detail).unwrap(),
        [TileInfo {
            zoom: 0,
            x: 0,
            y: 0
        }],
    );
}

#[test]
fn retains_shared_boundaries() {
    let mut map = frame();
    map.origin = [0.0, 0.0];
    let view = Mat4::look_at_rh(Vec3::Y * 10.0, Vec3::ZERO, -Vec3::Z);
    let matrix = Mat4::orthographic_rh(-1.0, 0.0, -1.0, 0.0, 0.1, 20.0) * view;
    let selected = select_tiles(matrix, &map, &fixed(1, 4)).unwrap();
    assert_eq!(selected.len(), 4);
    assert_eq!(
        selected
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        4
    );
}

#[test]
fn respects_mercator_edges() {
    for (origin, expected) in [
        (
            [179.9, 85.0],
            TileInfo {
                zoom: 4,
                x: 15,
                y: 0,
            },
        ),
        (
            [-179.9, -85.0],
            TileInfo {
                zoom: 4,
                x: 0,
                y: 15,
            },
        ),
    ] {
        let mut map = frame();
        map.origin = origin;
        assert_eq!(
            select_tiles(overhead(0.001), &map, &fixed(4, 4)).unwrap(),
            [expected],
        );
    }
}

#[test]
fn errors_when_budget_exceeded() {
    let mut map = frame();
    map.units_per_degree = 0.01;
    let camera = camera(Vec3::Y * 10.0, Vec3::ZERO);
    let matrix = camera.clip_from_world(ASPECT).unwrap();
    assert_eq!(
        select_tiles(matrix, &map, &fixed(2, 15)),
        Err(SelectError::BudgetExceeded),
    );
    assert_eq!(select_tiles(matrix, &map, &fixed(2, 16)).unwrap().len(), 16,);
}

#[test]
fn rejects_invalid_inputs() {
    for matrix in [Mat4::ZERO, Mat4::from_cols_array(&[f32::NAN; 16])] {
        assert_eq!(
            select_tiles(matrix, &frame(), &detail()),
            Err(SelectError::InvalidView)
        );
    }
    for detail in [fixed(32, 1), fixed(0, 0)] {
        assert_eq!(
            select_tiles(Mat4::IDENTITY, &frame(), &detail),
            Err(SelectError::InvalidDetail)
        );
    }
    for origin in [[f64::NAN, 0.0], [0.0, 91.0], [181.0, 0.0]] {
        let mut map = frame();
        map.origin = origin;
        assert_eq!(
            select_tiles(Mat4::IDENTITY, &map, &detail()),
            Err(SelectError::InvalidMap)
        );
    }
    for scale in [0.0, -1.0, f64::INFINITY] {
        let mut map = frame();
        map.units_per_degree = scale;
        assert_eq!(
            select_tiles(Mat4::IDENTITY, &map, &detail()),
            Err(SelectError::InvalidMap)
        );
    }
    for scale in [-1.0, f64::NAN] {
        let mut map = frame();
        map.elevation_units_per_meter = scale;
        assert_eq!(
            select_tiles(Mat4::IDENTITY, &map, &detail()),
            Err(SelectError::InvalidMap)
        );
    }
    for range in [[1.0, 0.0], [0.0, f64::INFINITY]] {
        let mut map = frame();
        map.elevation_range_m = range;
        assert_eq!(
            select_tiles(Mat4::IDENTITY, &map, &detail()),
            Err(SelectError::InvalidMap)
        );
    }
}

#[test]
fn traverses_high_zoom() {
    let selected = select_tiles(overhead(1e-9), &frame(), &fixed(31, 8)).unwrap();
    assert!(!selected.is_empty());
    assert!(
        selected
            .iter()
            .all(|info| info.zoom == 31 && info.x < 1 << 31 && info.y < 1 << 31)
    );
}

#[test]
fn ignores_homogeneous_scale() {
    let camera = camera(Vec3::Y * 10.0, Vec3::ZERO);
    let matrix = camera.clip_from_world(ASPECT).unwrap();
    assert_eq!(
        select_tiles(matrix, &frame(), &detail()),
        select_tiles(matrix * 1e-12, &frame(), &detail()),
    );
}

#[test]
fn refines_toward_camera() {
    // A low oblique view spans nearby and distant ground.
    let camera = camera(Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.0, 0.0, -6.0));
    let matrix = camera.clip_from_world(ASPECT).unwrap();
    let mut map = frame();
    map.origin = [0.0, 0.0];
    let detail = TileDetail {
        min_zoom: 1,
        max_zoom: 9,
        eye: Vec3::new(0.0, 2.0, 0.0),
        split_ratio: 1.0,
        max_tiles: 256,
    };
    let selected = select_tiles(matrix, &map, &detail).unwrap();
    let zooms: Vec<_> = selected.iter().map(|tile| tile.zoom).collect();
    assert!(zooms[0] > *zooms.last().unwrap() + 1, "{zooms:?}");

    // Selected tiles never overlap, and each view ray meets one.
    for (index, tile) in selected.iter().enumerate() {
        assert!(selected[index + 1..].iter().all(|other| {
            let zoom = tile.zoom.min(other.zoom);
            tile.ancestor(zoom) != other.ancestor(zoom)
        }));
    }
    let finest = *zooms.iter().max().unwrap();
    for y in -8..=0 {
        for x in -4..=4 {
            let ray = camera
                .ray(Vec2::new(x as f32 / 5.0, y as f32 / 10.0), ASPECT)
                .unwrap();
            let point = ray.origin - ray.direction * (ray.origin.y / ray.direction.y);
            let width = f64::from(1_u32 << finest);
            let mercator = (-f64::from(point.z)).to_radians().tan().asinh();
            let tile = TileInfo {
                zoom: finest,
                x: ((f64::from(point.x) / 360.0 + 0.5) * width) as u32,
                y: ((1.0 - mercator / PI) * 0.5 * width) as u32,
            };
            assert!(
                (0..=finest).any(|zoom| selected.contains(&tile.ancestor(zoom))),
                "uncovered {point}"
            );
        }
    }

    // A small budget keeps full coverage with coarser tiles.
    let limited = select_tiles(
        matrix,
        &map,
        &TileDetail {
            max_tiles: 8,
            ..detail
        },
    )
    .unwrap();
    assert!(limited.len() <= 8);
    assert!(
        selected
            .iter()
            .all(|tile| { (0..=tile.zoom).any(|zoom| limited.contains(&tile.ancestor(zoom))) })
    );
}

const ASPECT: f32 = 1.6;

fn frame() -> MapFrame {
    MapFrame {
        origin: [-22.5, 20.0],
        units_per_degree: 1.0,
        elevation_units_per_meter: 0.01,
        elevation_range_m: [0.0, 0.0],
    }
}

fn detail() -> TileDetail {
    fixed(3, 64)
}

// Select exactly one zoom, regardless of distance.
fn fixed(zoom: u8, max_tiles: usize) -> TileDetail {
    TileDetail {
        min_zoom: zoom,
        max_zoom: zoom,
        eye: Vec3::ZERO,
        split_ratio: 1.0,
        max_tiles,
    }
}

fn camera(position: Vec3, focus: Vec3) -> Camera {
    Camera::new(CameraConfig {
        position,
        focus,
        vertical_fov: 45.0_f32.to_radians(),
        near: 0.1,
        far: 100.0,
    })
}

fn overhead(half_span: f32) -> Mat4 {
    let view = Mat4::look_at_rh(Vec3::Y * 10.0, Vec3::ZERO, -Vec3::Z);
    Mat4::orthographic_rh(-half_span, half_span, -half_span, half_span, 0.1, 20.0) * view
}

fn assert_surface_covered(
    camera: &Camera,
    map: &MapFrame,
    selected: &[TileInfo],
    zoom: u8,
    elevation: f64,
) {
    let matrix = camera.clip_from_world(ASPECT).unwrap();
    let width = f64::from(1_u32 << zoom);
    let mut hits = 0;
    // Independently ray-cast screen samples, then locate their geographic XYZ tiles.
    for x in -4..=4 {
        for y in -4..=4 {
            let ray = camera
                .ray(Vec2::new(x as f32, y as f32) / 5.0, ASPECT)
                .unwrap();
            let distance = (elevation as f32 * map.elevation_units_per_meter as f32 - ray.origin.y)
                / ray.direction.y;
            if !distance.is_finite() || distance <= 0.0 {
                continue;
            }
            let point = ray.origin + ray.direction * distance;
            let clip = matrix * point.extend(1.0);
            if clip.z < 0.0 || clip.z > clip.w {
                continue;
            }
            let longitude = map.origin[0]
                + f64::from(point.x)
                    / (map.units_per_degree * map.origin[1].to_radians().cos().max(0.01));
            let latitude = map.origin[1] - f64::from(point.z) / map.units_per_degree;
            let mercator = latitude.to_radians().tan().asinh();
            if !(-180.0..180.0).contains(&longitude)
                || latitude.abs() >= 90.0
                || mercator.abs() >= PI
            {
                continue;
            }
            let expected = TileInfo {
                zoom,
                x: ((longitude + 180.0) / 360.0 * width).floor() as u32,
                y: ((1.0 - mercator / PI) * 0.5 * width).floor() as u32,
            };
            assert!(
                selected.contains(&expected),
                "missing {expected:?} at {point:?}"
            );
            hits += 1;
        }
    }
    assert!(hits > 0, "view must contain sampled terrain");
}
