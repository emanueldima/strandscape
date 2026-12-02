use {
    super::*,
    std::{
        cell::{Cell, RefCell},
        future::{Future, poll_fn},
        task::{Context, Poll, Waker},
    },
};

#[test]
fn empty_tiles_require_a_halo() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let prepared = prepare(info, Vec::new()).unwrap();
    let expected: BTreeSet<_> = (0..3)
        .flat_map(|y| (0..3).map(move |x| TileInfo { x, y, ..info }))
        .collect();
    assert_eq!(prepared.required, expected);
}

#[test]
fn buffered_vertex_at_grid_edge() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    // This buffered vertex lies between the last two pixel centers of the eastern neighbor.
    let bytes = vector_fixture("place", &[vec![[2045, 40]]], Topology::Points, 1024);
    let Prepared { layers, required } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    let grid = Rc::new(Grid::decode(&png_fixture(|_, _| 123.0)).unwrap());
    let grids = required.into_iter().map(|id| (id, grid.clone())).collect();
    let tile = build_tile(info, layers, &grids).unwrap();
    let Geometry::Points(points) = &tile.layers[0].features[0].geometry else {
        panic!("expected point")
    };
    assert_eq!(points[0][2], 123.0);
}

#[test]
fn tile_bounds_follow_mercator() {
    let info = TileInfo {
        zoom: 1,
        x: 1,
        y: 0,
    };
    let [west, south, east, north] = info.bounds();
    assert_eq!([west, south, east], [0.0, 0.0, 180.0]);
    assert!((north - 85.051_128_78).abs() < 1e-6);
}

#[test]
fn meshes_round_trip_as_bytes() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let paths = [vec![[16, 16], [22, 16], [22, 22], [16, 22]]];
    let bytes = vector_fixture("water", &paths, Topology::Ring, 256);
    let Prepared { layers, required } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    let grid = Rc::new(Grid::decode(&png_fixture(|x, y| f64::from(x * 3 + y))).unwrap());
    let grids = required.into_iter().map(|id| (id, grid.clone())).collect();
    let tile = build_tile(info, layers, &grids).unwrap();
    let fill = tile.layers[0].features[0].fill.as_ref().unwrap();

    // Terrain followed by one fill, as a worker message carries them.
    let mut bytes = Vec::new();
    tile.terrain.encode(&mut bytes);
    let terrain_length = bytes.len();
    fill.encode(&mut bytes);
    let mut input = bytes.as_slice();
    let terrain = Terrain::decode(&mut input).unwrap();
    let mesh = Mesh::decode(&mut input).unwrap();
    assert!(input.is_empty());

    assert_eq!(terrain.mesh.vertices, tile.terrain.mesh.vertices);
    assert_eq!(terrain.mesh.indices, tile.terrain.mesh.indices);
    assert_eq!(terrain.slopes, tile.terrain.slopes);
    assert_eq!(mesh.vertices, fill.vertices);
    assert_eq!(mesh.indices, fill.indices);
    for point in [[0.0, 0.0], [45.0, -30.0], [89.9, -66.5], [200.0, 0.0]] {
        assert_eq!(terrain.height(point), tile.terrain.height(point));
    }

    // Truncated messages fail instead of panicking.
    for length in [0, 3, terrain_length / 2, terrain_length - 1] {
        assert!(Terrain::decode(&mut &bytes[..length]).is_err());
    }

    // Every vertex needs its slope.
    let mut terrain = terrain;
    terrain.slopes.pop();
    let mut bytes = Vec::new();
    terrain.encode(&mut bytes);
    assert!(Terrain::decode(&mut bytes.as_slice()).is_err());
}

#[test]
fn slopes_measure_rise_per_degree() {
    let info = TileInfo {
        zoom: 3,
        x: 4,
        y: 2,
    };
    // Heights rise 2 m per pixel eastward and fall 3 m per pixel northward.
    let tile = fixture_tile(info, Vec::new(), |x, y| (x * 2 + y * 3) as f64);
    let pixels_per_degree = 8.0 * 256.0 / 360.0;
    let terrain = &tile.terrain;
    assert_eq!(terrain.slopes.len(), terrain.mesh.vertices.len());
    for (&[_, latitude, _], slope) in terrain.mesh.vertices.iter().zip(&terrain.slopes) {
        // Mercator stretches latitude by the secant.
        let expected = [
            2.0 * pixels_per_degree,
            -3.0 * pixels_per_degree / latitude.to_radians().cos(),
        ];
        for (&slope, expected) in slope.iter().zip(expected) {
            assert!((f64::from(slope) / expected - 1.0).abs() < 1e-4);
        }
    }
}

#[test]
fn points_follow_terrain_faces() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let bytes = vector_fixture("place", &[vec![[43, 43]]], Topology::Points, 1024);
    let Prepared { layers, required } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    let grid = Rc::new(
        Grid::decode(&png_fixture(|x, y| {
            if (x == 10 && y == 10) || (x == 11 && y == 11) {
                100.0
            } else {
                0.0
            }
        }))
        .unwrap(),
    );
    let grids = required
        .into_iter()
        .map(|info| (info, Rc::clone(&grid)))
        .collect();
    let tile = build_tile(info, layers, &grids).unwrap();
    let Geometry::Points(points) = &tile.layers[0].features[0].geometry else {
        panic!("expected points")
    };
    // The NW–SE ridge is almost 100 m here; bilinear sampling lowers it to 62.5 m.
    assert!(points[0][2] > 99.0, "height: {}", points[0][2]);
}

#[test]
fn decodes_and_enriches_layers() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let mut bytes = vector_fixture("place", &[vec![[16, 16], [32, 32]]], Topology::Points, 256);
    bytes.extend(vector_fixture(
        "waterway",
        &[vec![[16, 16], [20, 16]]],
        Topology::Path,
        256,
    ));
    let Prepared { layers, required } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    assert_eq!(required.len(), 9);
    let grid = Rc::new(Grid::decode(&png_fixture(|_, _| -12.25)).unwrap());
    let grids = required
        .into_iter()
        .map(|info| (info, Rc::clone(&grid)))
        .collect();
    let tile = build_tile(info, layers, &grids).unwrap();
    assert_eq!(
        tile.layers
            .iter()
            .map(|layer| layer.name.as_str())
            .collect::<Vec<_>>(),
        ["place", "waterway"]
    );
    let feature = &tile.layers[0].features[0];
    assert_eq!(feature.class.as_deref(), Some("river"));
    assert_eq!(feature.subclass.as_deref(), Some("stream"));
    let Geometry::Points(points) = &feature.geometry else {
        panic!("expected points")
    };
    assert_eq!(points.len(), 2);
    assert_eq!(points[0][0], -84.375);
    assert!((points[0][1] - 64.16810689799152).abs() < 1e-10);
    assert!(points.iter().all(|point| point[2] == -12.25));
    let Geometry::Lines(lines) = &tile.layers[1].features[0].geometry else {
        panic!("expected lines")
    };
    assert!(lines[0].len() >= 9);
}

#[test]
fn preserves_polygons_and_holes() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let paths = [
        vec![[16, 16], [22, 16], [22, 22], [16, 22]],
        vec![[18, 18], [18, 20], [20, 20], [20, 18]],
        vec![[32, 16], [36, 16], [36, 20], [32, 20]],
    ];
    let bytes = vector_fixture("water", &paths, Topology::Ring, 256);
    let Prepared { layers, .. } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    let Geometry::Polygons(polygons) = &layers[0].features[0].geometry else {
        panic!("expected polygons")
    };
    assert_eq!(polygons.len(), 2);
    assert_eq!(polygons[0].len(), 2);
    assert_eq!(polygons[1].len(), 1);
    for ring in polygons.iter().flatten() {
        assert_eq!(ring.first(), ring.last());
        for pair in ring.windows(2) {
            assert!((pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]) <= 1.0);
        }
    }
    assert_eq!(polygons[0][0].len(), 29);
    assert_eq!(polygons[0][1].len(), 13);
}

#[test]
fn interpolates_across_tiles() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let right = TileInfo { x: 2, ..info };
    let left_grid = Rc::new(Grid::decode(&png_fixture(|_, _| 100.0)).unwrap());
    let right_grid = Rc::new(Grid::decode(&png_fixture(|_, _| 300.0)).unwrap());
    let mut grids = HashMap::from([
        (info, Rc::clone(&left_grid)),
        (right, Rc::clone(&right_grid)),
    ]);
    assert_eq!(
        elevation::sample([512.0, 288.0], info.zoom, &grids).unwrap(),
        200.0
    );

    let bytes = vector_fixture(
        "waterway",
        &[vec![[253, 32], [259, 32]]],
        Topology::Path,
        256,
    );
    let Prepared { layers, required } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    assert_eq!(required.len(), 9);
    for tile in required {
        grids.insert(
            tile,
            Rc::clone(if tile.x < right.x {
                &left_grid
            } else {
                &right_grid
            }),
        );
    }
    let tile = build_tile(info, layers, &grids).unwrap();
    let Geometry::Lines(lines) = &tile.layers[0].features[0].geometry else {
        panic!("expected lines")
    };
    assert!(lines[0].len() >= 13);
    assert_eq!(lines[0][0][2], 100.0);
    assert!(lines[0].iter().any(|p| p[0] == 0.0 && p[2] == 200.0));
    assert_eq!(lines[0].last().unwrap()[2], 300.0);
    assert!(lines[0].last().unwrap()[0] > 0.0);
}

#[test]
fn samples_centers_and_edges() {
    let info = TileInfo {
        zoom: 0,
        x: 0,
        y: 0,
    };
    let grid =
        Rc::new(Grid::decode(&png_fixture(|x, y| f64::from(x) + 2.0 * f64::from(y))).unwrap());
    let grids = HashMap::from([(info, grid)]);
    assert_eq!(elevation::sample([10.5, 20.5], 0, &grids).unwrap(), 50.0);
    assert_eq!(elevation::sample([11.0, 21.0], 0, &grids).unwrap(), 51.5);
    assert_eq!(elevation::sample([0.0, 0.0], 0, &grids).unwrap(), 127.5);
    assert_eq!(elevation::sample([256.0, 256.0], 0, &grids).unwrap(), 637.5);
    assert_eq!(elevation::sample([-0.5, 10.5], 0, &grids).unwrap(), 275.0);
    assert!(matches!(
        elevation::sample([0.0, -1.0], 0, &grids),
        Err(TileError::MissingElevation)
    ));
    assert!(matches!(
        elevation::sample([f64::NAN, 0.0], 0, &grids),
        Err(TileError::MissingElevation)
    ));
    assert!(matches!(
        elevation::sample([10.0, 10.0], 0, &HashMap::new()),
        Err(TileError::MissingElevation)
    ));
}

#[test]
fn reuses_tiles_and_grids() {
    let first = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let second = TileInfo { x: 2, ..first };
    let vector = vector_fixture(
        "waterway",
        &[vec![[-3, 32], [259, 32]]],
        Topology::Path,
        256,
    );
    let png = png_fixture(|_, _| 123.5);
    let mut source = TileSource::new(Config {
        elevation_capacity: 1,
        ..test_config()
    })
    .unwrap();
    let calls = RefCell::new(Vec::new());
    let fetch = async |url: &str| {
        calls.borrow_mut().push(url.to_owned());
        if url == "metadata" {
            return Ok(metadata());
        }
        Ok(if url.starts_with("vector/") {
            vector.clone()
        } else {
            png.clone()
        })
    };
    let a = run(source.fetch_with(first, &fetch)).unwrap();
    let again = run(source.fetch_with(first, &fetch)).unwrap();
    assert!(Rc::ptr_eq(&a, &again));
    run(source.fetch_with(second, &fetch)).unwrap();
    let calls = calls.borrow();
    assert_eq!(calls.iter().filter(|url| *url == "metadata").count(), 1);
    assert_eq!(
        calls
            .iter()
            .filter(|url| url.starts_with("vector/"))
            .count(),
        2
    );
    assert_eq!(
        calls.iter().filter(|url| url.starts_with("dem/")).count(),
        17
    );
    assert_eq!(a.layers.len(), 1);
}

#[test]
fn requests_grids_together() {
    let info = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let vector = vector_fixture("place", &[vec![[32, 32]]], Topology::Points, 256);
    let png = png_fixture(|_, _| 42.0);
    let mut source = TileSource::new(test_config()).unwrap();
    let requested = Cell::new(0);
    // Grid downloads stay pending for one poll, like real network requests.
    let fetch = async |url: &str| {
        if url == "metadata" {
            return Ok(metadata());
        }
        if url.starts_with("vector/") {
            return Ok(vector.clone());
        }
        requested.set(requested.get() + 1);
        let mut polled = false;
        poll_fn(|context| {
            if std::mem::replace(&mut polled, true) {
                return Poll::Ready(());
            }
            context.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
        Ok(png.clone())
    };
    let mut future = Box::pin(source.fetch_with(info, &fetch));
    let mut context = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut context).is_pending());
    assert_eq!(requested.get(), 9);
    assert!(matches!(
        future.as_mut().poll(&mut context),
        Poll::Ready(Ok(_))
    ));
}

#[test]
fn retries_and_evicts_tiles() {
    let first = TileInfo {
        zoom: 2,
        x: 1,
        y: 1,
    };
    let second = TileInfo { x: 2, ..first };
    let vector = vector_fixture("place", &[vec![[32, 32]]], Topology::Points, 256);
    let png = png_fixture(|_, _| 42.0);
    let mut source = TileSource::new(Config {
        tile_capacity: 1,
        ..test_config()
    })
    .unwrap();
    let fail = Cell::new(true);
    let vectors = Cell::new(0);
    let elevations = Cell::new(0);
    let fetch = async |url: &str| {
        if url == "metadata" {
            return Ok(metadata());
        }
        if url.starts_with("vector/") {
            vectors.set(vectors.get() + 1);
            return Ok(vector.clone());
        }
        elevations.set(elevations.get() + 1);
        if fail.take() {
            return Err(TileError::Fetch("unavailable".into()));
        }
        Ok(png.clone())
    };
    assert!(matches!(
        run(source.fetch_with(first, &fetch)),
        Err(TileError::Fetch(_))
    ));
    let a = run(source.fetch_with(first, &fetch)).unwrap();
    run(source.fetch_with(second, &fetch)).unwrap();
    let again = run(source.fetch_with(first, &fetch)).unwrap();
    assert!(!Rc::ptr_eq(&a, &again));
    assert_eq!(vectors.get(), 4);
    assert_eq!(elevations.get(), 13);
}

#[test]
fn rejects_invalid_input() {
    assert!(
        TileSource::new(Config {
            tile_capacity: 0,
            ..test_config()
        })
        .is_err()
    );
    assert!(
        TileSource::new(Config {
            elevation_capacity: 0,
            ..test_config()
        })
        .is_err()
    );
    assert!(
        TileSource::new(Config {
            elevation_url: "missing placeholders".into(),
            ..test_config()
        })
        .is_err()
    );
    let mut source = TileSource::new(test_config()).unwrap();
    for info in [
        TileInfo {
            zoom: 255,
            x: 0,
            y: 0,
        },
        TileInfo {
            zoom: 0,
            x: 1,
            y: 0,
        },
        TileInfo {
            zoom: 1,
            x: 0,
            y: 2,
        },
    ] {
        let result =
            run(source.fetch_with(info, async |_| panic!("must not fetch invalid coordinates")));
        assert!(matches!(result, Err(TileError::InvalidTile)));
    }
    assert!(vector::decode(vec![255]).is_err());
    assert!(Grid::decode(b"invalid PNG").is_err());
    let bytes = vector_fixture("place", &[vec![[1, 1]]], Topology::Points, 0);
    assert!(matches!(
        vector::decode(bytes),
        Err(TileError::InvalidGeometry)
    ));
    assert!(matches!(
        run(source.fetch_with(
            TileInfo {
                zoom: 2,
                x: 1,
                y: 1
            },
            async |_| Ok(b"{}".to_vec())
        )),
        Err(TileError::InvalidMetadata)
    ));
}

#[test]
#[ignore = "fetches public vector and elevation tiles over HTTP"]
fn fetches_live_tile() {
    let mut source = TileSource::new(Config::default()).unwrap();
    let info = TileInfo {
        zoom: 14,
        x: 8802,
        y: 5373,
    };
    let tile = run(source.fetch_with(info, fetch_live)).unwrap();
    assert!(tile.layers.iter().any(|layer| layer.name == "building"));
    assert!(tile.layers.iter().any(|layer| layer.name == "water"));
    println!(
        "Fetched {} layers, {} features",
        tile.layers.len(),
        tile.layers
            .iter()
            .map(|layer| layer.features.len())
            .sum::<usize>()
    );
    let again = run(source.fetch_with(info, async |_| panic!("cache hit must not fetch"))).unwrap();
    assert!(Rc::ptr_eq(&tile, &again));
}

#[test]
#[ignore = "fetches the browser preview's world tile over HTTP"]
fn fetches_world_preview() {
    let mut source = TileSource::new(Config::default()).unwrap();
    let tile = run(source.fetch_with(
        TileInfo {
            zoom: 0,
            x: 0,
            y: 0,
        },
        fetch_live,
    ))
    .unwrap();
    assert!(tile.terrain.height([7.45, 46.95]).is_some());
    assert!(
        tile.layers
            .iter()
            .filter(|l| l.name == "water")
            .flat_map(|l| &l.features)
            .filter_map(|f| f.fill.as_ref())
            .any(|mesh| !mesh.indices.is_empty())
    );
}

async fn fetch_live(url: &str) -> Result<Vec<u8>, TileError> {
    let output = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "30", url])
        .output()
        .map_err(|error| TileError::Fetch(error.to_string()))?;
    if !output.status.success() {
        return Err(TileError::Fetch(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(output.stdout)
}

#[test]
fn terrain_covers_empty_tiles() {
    let info = TileInfo {
        zoom: 14,
        x: 8802,
        y: 5373,
    };
    let tile = fixture_tile(info, Vec::new(), |x, y| ((x + y) % 100) as f64 - 50.0);
    let nw = location(info, [0.0, 0.0]);
    let se = location(info, [256.0, 256.0]);
    let expected = (se[0] - nw[0]) * (nw[1] - se[1]);
    let area: f64 = tile
        .terrain
        .mesh
        .indices
        .iter()
        .map(|indices| {
            let face = indices.map(|i| tile.terrain.mesh.vertices[i as usize]);
            face_area(face)
        })
        .sum();
    assert!((area / expected - 1.0).abs() < 1e-8);
    assert!(tile.layers.is_empty());
    assert!(tile.terrain.mesh.indices.len() > 130_000);
    for [x, y] in [
        [0.0, 0.0],
        [256.0, 0.0],
        [0.0, 256.0],
        [256.0, 256.0],
        [10.5, 20.5],
    ] {
        let point = location(info, [x, y]);
        assert!(
            tile.terrain.height(point).is_some(),
            "missing height at {point:?}"
        );
    }
    let center = location(info, [10.5, 20.5]);
    let expected = ((info.x * 256 + 10 + info.y * 256 + 20) % 100) as f64 - 50.0;
    assert!((tile.terrain.height(center).unwrap() - expected).abs() < 1e-5);
    assert!(tile.terrain.height(location(info, [-1.0, 128.0])).is_none());
    assert!(tile.terrain.height([f64::NAN, 0.0]).is_none());

    for indices in tile.terrain.mesh.indices.iter().step_by(997) {
        let face = indices.map(|i| tile.terrain.mesh.vertices[i as usize]);
        let center = [0, 1, 2].map(|axis| face.iter().map(|p| p[axis]).sum::<f64>() / 3.0);
        assert!((tile.terrain.height([center[0], center[1]]).unwrap() - center[2]).abs() < 1e-5);
    }
}

#[test]
fn terrain_covers_world_edges() {
    for info in [
        TileInfo {
            zoom: 0,
            x: 0,
            y: 0,
        },
        TileInfo {
            zoom: 15,
            x: 0,
            y: 0,
        },
        TileInfo {
            zoom: 15,
            x: 32767,
            y: 32767,
        },
    ] {
        let tile = fixture_tile(info, Vec::new(), |_, _| -42.0);
        for point in [
            [0.0, 0.0],
            [256.0, 0.0],
            [0.0, 256.0],
            [256.0, 256.0],
            [128.0, 128.0],
        ] {
            assert_eq!(tile.terrain.height(location(info, point)), Some(-42.0));
        }
    }
}

#[test]
fn fills_cover_interiors_and_holes() {
    let info = TileInfo {
        zoom: 14,
        x: 8802,
        y: 5373,
    };
    let paths = [
        vec![[16, 16], [24, 16], [24, 24], [16, 24]],
        vec![[18, 18], [18, 20], [20, 20], [20, 18]],
        vec![[32, 16], [34, 16], [34, 18], [32, 18]],
    ];
    let bytes = vector_fixture("water", &paths, Topology::Ring, 256);
    let tile = fixture_tile(info, bytes, |x, y| {
        if x % 256 == 22 && y % 256 == 22 {
            1200.0
        } else {
            -20.0
        }
    });
    let fill = tile.layers[0].features[0].fill.as_ref().unwrap();
    assert!(fill.vertices.iter().any(|p| p[2] == 1200.0));
    assert!(mesh_height(fill, location(info, [19.0, 19.0])).is_none());
    assert!(mesh_height(fill, location(info, [21.0, 21.0])).is_some());
    assert!(mesh_height(fill, location(info, [33.0, 17.0])).is_some());
    assert!(mesh_height(fill, location(info, [28.0, 20.0])).is_none());
    let rectangle = |a, b| {
        let a = location(info, a);
        let b = location(info, b);
        (b[0] - a[0]) * (a[1] - b[1])
    };
    let expected = rectangle([16.0, 16.0], [24.0, 24.0]) - rectangle([18.0, 18.0], [20.0, 20.0])
        + rectangle([32.0, 16.0], [34.0, 18.0]);
    let area: f64 = fill
        .indices
        .iter()
        .map(|i| face_area(i.map(|i| fill.vertices[i as usize])))
        .sum();
    assert!((area / expected - 1.0).abs() < 1e-7);
    for indices in &fill.indices {
        let face = indices.map(|i| fill.vertices[i as usize]);
        let center = [0, 1, 2].map(|axis| face.iter().map(|p| p[axis]).sum::<f64>() / 3.0);
        assert!((tile.terrain.height([center[0], center[1]]).unwrap() - center[2]).abs() < 1e-3);
    }
}

#[test]
fn preserves_subpixel_holes() {
    let info = TileInfo {
        zoom: 3,
        x: 3,
        y: 3,
    };
    let paths = [
        vec![[1600, 1600], [1700, 1600], [1700, 1700], [1600, 1700]],
        vec![[1610, 1630], [1610, 1640], [1620, 1640], [1620, 1630]],
    ];
    let bytes = vector_fixture("water", &paths, Topology::Ring, 25_600);
    let tile = fixture_tile(info, bytes, |_, _| 42.0);
    let fill = tile.layers[0].features[0].fill.as_ref().unwrap();
    assert!(mesh_height(fill, location(info, [16.15, 16.35])).is_none());
    assert!(mesh_height(fill, location(info, [16.8, 16.8])).is_some());
}

#[test]
fn meshes_match_at_tile_seams() {
    // Compare separately built neighbors, including a hole crossing both seams and the dateline.
    for (info, neighbor, shift, axis) in [
        (
            TileInfo {
                zoom: 3,
                x: 3,
                y: 3,
            },
            TileInfo {
                zoom: 3,
                x: 4,
                y: 3,
            },
            [256, 0],
            0,
        ),
        (
            TileInfo {
                zoom: 3,
                x: 3,
                y: 3,
            },
            TileInfo {
                zoom: 3,
                x: 3,
                y: 4,
            },
            [0, 256],
            1,
        ),
        (
            TileInfo {
                zoom: 3,
                x: 7,
                y: 3,
            },
            TileInfo {
                zoom: 3,
                x: 0,
                y: 3,
            },
            [256, 0],
            0,
        ),
    ] {
        let paths = [
            vec![[250, 240], [264, 241], [265, 269], [249, 268]],
            vec![[254, 250], [254, 260], [258, 260], [258, 250]],
        ];
        let shifted: Vec<_> = paths
            .iter()
            .map(|ring| {
                ring.iter()
                    .map(|p| [p[0] - shift[0], p[1] - shift[1]])
                    .collect()
            })
            .collect();
        let height = |x: i64, y: i64| ((x * 13 + y * 7) % 500) as f64 - 100.0;
        let a = fixture_tile(
            info,
            vector_fixture("water", &paths, Topology::Ring, 256),
            height,
        );
        let b = fixture_tile(
            neighbor,
            vector_fixture("water", &shifted, Topology::Ring, 256),
            height,
        );
        let boundary = location(info, [256.0, 256.0])[axis];
        let other = location(neighbor, [0.0, 0.0])[axis];

        // Equal slopes light both sides alike.
        let slopes = |terrain: &Terrain, boundary: f64| {
            let mut slopes: Vec<_> = terrain
                .mesh
                .vertices
                .iter()
                .zip(&terrain.slopes)
                .filter(|(p, _)| (p[axis] - boundary).abs() < 1e-10)
                .map(|(p, &slope)| (p[1 - axis], slope))
                .collect();
            slopes.sort_by(|a, b| a.0.total_cmp(&b.0));
            slopes
        };
        let [first, second] = [slopes(&a.terrain, boundary), slopes(&b.terrain, other)];
        assert!(first.len() > 256);
        assert_eq!(first.len(), second.len());
        for (first, second) in first.iter().zip(&second) {
            assert_eq!(first.0, second.0);
            for (first, second) in first.1.iter().zip(second.1) {
                assert!((first - second).abs() < 0.01, "{first} {second}");
            }
        }

        for (a, b) in [
            (&a.terrain.mesh, &b.terrain.mesh),
            (
                a.layers[0].features[0].fill.as_ref().unwrap(),
                b.layers[0].features[0].fill.as_ref().unwrap(),
            ),
        ] {
            let seam = |mesh: &Mesh, boundary: f64| {
                let mut vertices: Vec<_> = mesh
                    .vertices
                    .iter()
                    .filter(|p| (p[axis] - boundary).abs() < 1e-10)
                    .map(|p| {
                        let mut p = *p;
                        p[axis] = 0.0;
                        p
                    })
                    .collect();
                vertices.sort_by(|a, b| {
                    a[0].total_cmp(&b[0])
                        .then(a[1].total_cmp(&b[1]))
                        .then(a[2].total_cmp(&b[2]))
                });
                vertices.dedup();
                vertices
            };
            let first = seam(a, boundary);
            let second = seam(b, other);
            assert!(!first.is_empty());
            assert_eq!(first, second, "seam {info:?} to {neighbor:?}");
            let edges = |mesh: &Mesh, boundary: f64| {
                let mut edges = Vec::new();
                for indices in &mesh.indices {
                    for edge in 0..3 {
                        let mut pair = [
                            mesh.vertices[indices[edge] as usize],
                            mesh.vertices[indices[(edge + 1) % 3] as usize],
                        ];
                        if !pair.iter().all(|p| (p[axis] - boundary).abs() < 1e-10) {
                            continue;
                        }
                        for point in &mut pair {
                            point[axis] = 0.0;
                        }
                        pair.sort_by(|a, b| {
                            a[0].total_cmp(&b[0])
                                .then(a[1].total_cmp(&b[1]))
                                .then(a[2].total_cmp(&b[2]))
                        });
                        edges.push(pair);
                    }
                }
                edges.sort_by(|a, b| {
                    a.iter()
                        .flatten()
                        .zip(b.iter().flatten())
                        .map(|(a, b)| a.total_cmp(b))
                        .find(|ordering| !ordering.is_eq())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                edges
            };
            assert_eq!(
                edges(a, boundary),
                edges(b, other),
                "seam edges {info:?} to {neighbor:?}"
            );
        }
    }
}

#[test]
fn strokes_follow_the_terrain() {
    let info = TileInfo {
        zoom: 10,
        x: 532,
        y: 360,
    };
    let tile = fixture_tile(info, Vec::new(), |x, y| ((x + y) % 100) as f64);
    let [west, south, east, north] = info.bounds();
    let middle = (south + north) * 0.5;
    let width = (east - west) / 100.0;

    // A straight line leaving the tile on both sides is cut at its edges.
    let outside = (east - west) * 0.1;
    let line = vec![
        [west - outside, middle, 0.0],
        [west + outside, middle, 0.0],
        [east + outside, middle, 0.0],
    ];
    let mesh = tile.terrain.stroke(&[line], width);
    for &[longitude, latitude, height] in &mesh.vertices {
        assert!((west - 1e-6..=east + 1e-6).contains(&longitude));
        assert!((latitude - middle).abs() <= width * 0.5 + 1e-6);
        let ground = tile.terrain.height([longitude, latitude]).unwrap();
        assert!((height - ground).abs() < 0.1);
    }
    // Each end of the inner joint overlaps its neighbor by half the width.
    let area: f64 = mesh
        .indices
        .iter()
        .map(|indices| face_area(indices.map(|i| mesh.vertices[i as usize])))
        .sum();
    let expected = (east - west + width) * width;
    assert!((area / expected - 1.0).abs() < 1e-3, "{area} {expected}");
}

#[test]
fn lines_follow_terrain_faces() {
    let info = TileInfo {
        zoom: 14,
        x: 8802,
        y: 5373,
    };
    let bytes = vector_fixture(
        "waterway",
        &[vec![[61, 65], [91, 89]]],
        Topology::Path,
        1024,
    );
    let tile = fixture_tile(
        info,
        bytes,
        |x, y| if (x + y) % 2 == 0 { 1000.0 } else { 0.0 },
    );
    let Geometry::Lines(lines) = &tile.layers[0].features[0].geometry else {
        panic!("expected lines")
    };
    for segment in lines[0].windows(2) {
        let center = [0, 1, 2].map(|axis| (segment[0][axis] + segment[1][axis]) * 0.5);
        assert!((tile.terrain.height([center[0], center[1]]).unwrap() - center[2]).abs() < 1e-3);
    }
}

fn fixture_tile(info: TileInfo, bytes: Vec<u8>, height: impl Fn(i64, i64) -> f64) -> TileData {
    let Prepared { layers, required } = prepare(info, vector::decode(bytes).unwrap()).unwrap();
    let grids = required
        .into_iter()
        .map(|tile| {
            let png = png_fixture(|x, y| {
                height(i64::from(tile.x * 256 + x), i64::from(tile.y * 256 + y))
            });
            (tile, Rc::new(Grid::decode(&png).unwrap()))
        })
        .collect();
    build_tile(info, layers, &grids).unwrap()
}

fn location(info: TileInfo, point: [f64; 2]) -> [f64; 2] {
    let width = f64::from(1_u32 << info.zoom) * 256.0;
    let x = f64::from(info.x) * 256.0 + point[0];
    let y = f64::from(info.y) * 256.0 + point[1];
    [
        (x / width - 0.5) * 360.0,
        (std::f64::consts::PI * (1.0 - 2.0 * y / width))
            .sinh()
            .atan()
            .to_degrees(),
    ]
}

fn mesh_height(mesh: &Mesh, point: [f64; 2]) -> Option<f64> {
    for indices in &mesh.indices {
        let [a, b, c] = indices.map(|i| mesh.vertices[i as usize]);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let u = ((point[0] - a[0]) * (c[1] - a[1]) - (point[1] - a[1]) * (c[0] - a[0])) / area;
        let v = ((b[0] - a[0]) * (point[1] - a[1]) - (b[1] - a[1]) * (point[0] - a[0])) / area;
        if u >= -1e-7 && v >= -1e-7 && u + v <= 1.0 + 1e-7 {
            return Some(a[2] * (1.0 - u - v) + b[2] * u + c[2] * v);
        }
    }
    None
}

fn face_area([a, b, c]: [[f64; 3]; 3]) -> f64 {
    ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() * 0.5
}

fn test_config() -> Config {
    Config {
        vector_metadata_url: "metadata".into(),
        elevation_url: "dem/{z}/{x}/{y}".into(),
        ..Config::default()
    }
}

fn metadata() -> Vec<u8> {
    br#"{"tiles":["vector/{z}/{x}/{y}"],"minzoom":0,"maxzoom":14}"#.to_vec()
}

fn run<F: Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture fetch should complete immediately"),
    }
}

fn png_fixture(height: impl Fn(u32, u32) -> f64) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 256, 256);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut pixels = Vec::new();
    for y in 0..256 {
        for x in 0..256 {
            let encoded = height(x, y) + 32768.0;
            pixels.extend([
                (encoded / 256.0).floor() as u8,
                (encoded % 256.0).floor() as u8,
                (encoded.fract() * 256.0).round() as u8,
            ]);
        }
    }
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    bytes
}

fn vector_fixture(name: &str, paths: &[Vec<[i32; 2]>], topology: Topology, extent: u32) -> Vec<u8> {
    const MOVE_TO: u64 = 1;
    const LINE_TO: u64 = 2;
    const CLOSE_PATH: u64 = 7;
    const POINT_TYPE: u64 = 1;
    const LINE_TYPE: u64 = 2;
    const POLYGON_TYPE: u64 = 3;
    const FEATURE_TAGS: u64 = 2;
    const FEATURE_TYPE: u64 = 3;
    const FEATURE_GEOMETRY: u64 = 4;
    const LAYER_NAME: u64 = 1;
    const LAYER_FEATURE: u64 = 2;
    const LAYER_KEY: u64 = 3;
    const LAYER_VALUE: u64 = 4;
    const LAYER_EXTENT: u64 = 5;
    const LAYER_VERSION: u64 = 15;
    const STRING_VALUE: u64 = 1;
    const TILE_LAYER: u64 = 3;
    const MVT_VERSION: u64 = 2;

    // Encode tiny synthetic MVT fixtures with explicit paths and disposable attributes.
    let mut geometry = Vec::new();
    let mut cursor = [0_i32; 2];
    for path in paths {
        let groups = if topology == Topology::Points {
            vec![(MOVE_TO, path.as_slice())]
        } else {
            vec![(MOVE_TO, &path[..1]), (LINE_TO, &path[1..])]
        };
        for (command, points) in groups {
            geometry.extend(unsigned((points.len() as u64) << TAG_BITS | command));
            for point in points {
                for axis in 0..2 {
                    let delta = point[axis] - cursor[axis];
                    geometry.extend(unsigned(
                        ((delta << 1) ^ (delta >> (i32::BITS - 1))) as u32 as u64,
                    ));
                }
                cursor = *point;
            }
        }
        if topology == Topology::Ring {
            geometry.extend(unsigned(1 << TAG_BITS | CLOSE_PATH));
        }
    }
    let kind = match topology {
        Topology::Points => POINT_TYPE,
        Topology::Path => LINE_TYPE,
        Topology::Ring => POLYGON_TYPE,
    };
    let mut feature = unsigned(FEATURE_TYPE << TAG_BITS);
    feature.extend(unsigned(kind));
    feature.extend(field(FEATURE_TAGS, &[0, 0, 1, 1, 2, 2]));
    feature.extend(field(FEATURE_GEOMETRY, &geometry));
    let mut layer = field(LAYER_NAME, name.as_bytes());
    layer.extend(field(LAYER_FEATURE, &feature));
    for key in ["class", "subclass", "name"] {
        layer.extend(field(LAYER_KEY, key.as_bytes()));
    }
    for value in ["river", "stream", "discard me"] {
        layer.extend(field(LAYER_VALUE, &field(STRING_VALUE, value.as_bytes())));
    }
    layer.extend(unsigned(LAYER_EXTENT << TAG_BITS));
    layer.extend(unsigned(u64::from(extent)));
    layer.extend(unsigned(LAYER_VERSION << TAG_BITS));
    layer.extend(unsigned(MVT_VERSION));
    field(TILE_LAYER, &layer)
}

const TAG_BITS: u32 = 3;
const VARINT_BITS: u32 = 7;
const CONTINUATION: u8 = 1 << VARINT_BITS;

fn field(number: u64, bytes: &[u8]) -> Vec<u8> {
    const LENGTH_DELIMITED: u64 = 2;
    let mut output = unsigned(number << TAG_BITS | LENGTH_DELIMITED);
    output.extend(unsigned(bytes.len() as u64));
    output.extend(bytes);
    output
}

fn unsigned(mut value: u64) -> Vec<u8> {
    let mut output = Vec::new();
    while value >= u64::from(CONTINUATION) {
        output.push(value as u8 | CONTINUATION);
        value >>= VARINT_BITS;
    }
    output.push(value as u8);
    output
}
