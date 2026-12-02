use {
    super::{
        Feature, Geometry, Layer, TileData, TileError, TileInfo, Topology, elevation::TILE_SIZE,
    },
    i_overlay::{
        core::{
            fill_rule::FillRule,
            overlay::{IntOverlayOptions, Overlay},
            overlay_rule::OverlayRule,
        },
        i_float::int::point::IntPoint,
    },
    std::{collections::HashMap, f64::consts::PI},
};

#[derive(Debug, Default)]
pub(crate) struct Mesh {
    pub(crate) vertices: Vec<[f64; 3]>,
    pub(crate) indices: Vec<[u32; 3]>,
}

#[derive(Debug)]
pub(crate) struct Terrain {
    pub(crate) mesh: Mesh,
    // Rise at each mesh vertex, in meters per degree east and north, for smooth shading.
    pub(crate) slopes: Vec<[f32; 2]>,
    bounds: [f64; 4],
    x: Vec<f64>,
    y: Vec<f64>,
    cells: Vec<usize>,
}

impl Terrain {
    #[cfg(test)]
    pub(crate) fn fixture(mesh: Mesh) -> Self {
        // Put every fixture face in the last cell, which every lookup selects.
        let mut cells = vec![0; CELL_SPAN * CELL_SPAN];
        cells.push(mesh.indices.len());
        // Give each vertex the slope of its last face.
        let mut slopes = vec![[0.0; 2]; mesh.vertices.len()];
        for indices in &mesh.indices {
            let face = indices.map(|index| mesh.vertices[index as usize]);
            let [origin, east, north] =
                [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]].map(|point| drape(point, face)[2]);
            for &index in indices {
                slopes[index as usize] = [(east - origin) as f32, (north - origin) as f32];
            }
        }
        Self {
            slopes,
            bounds: [-180.0, -90.0, 180.0, 90.0],
            x: vec![-180.0; NODE_SPAN],
            y: vec![90.0; NODE_SPAN],
            cells,
            mesh,
        }
    }

    pub(crate) fn height(&self, mut point: [f64; 2]) -> Option<f64> {
        if !point.iter().all(|value| value.is_finite()) {
            return None;
        }
        let [west, south, east, north] = self.bounds;
        if point[0] < west - GRID_UNIT
            || point[0] > east + GRID_UNIT
            || point[1] < south - GRID_UNIT
            || point[1] > north + GRID_UNIT
        {
            return None;
        }
        point[0] = point[0].clamp(west, east);
        point[1] = point[1].clamp(south, north);
        let column = self
            .x
            .partition_point(|&x| x <= point[0])
            .saturating_sub(1)
            .min(CELL_SPAN - 1);
        let row = self
            .y
            .partition_point(|&y| y >= point[1])
            .saturating_sub(1)
            .min(CELL_SPAN - 1);
        let cell = row * CELL_SPAN + column;

        // Search only this cell's returned faces, including triangles clipped at tile edges.
        for indices in &self.mesh.indices[self.cells[cell]..self.cells[cell + 1]] {
            let face = indices.map(|index| self.mesh.vertices[index as usize]);
            let weights = barycentric(point, face);
            if weights.iter().all(|&weight| weight >= -FACE_EPSILON) {
                return Some(drape(point, face)[2]);
            }
        }
        None
    }

    // Append the mesh, its slopes, and its lookup grid so a worker can hand terrain to the main thread.
    pub(crate) fn encode(&self, output: &mut Vec<u8>) {
        self.mesh.encode(output);
        write_slice(output, &self.slopes);
        write_slice(output, &self.bounds);
        write_slice(output, &self.x);
        write_slice(output, &self.y);
        let cells: Vec<u64> = self.cells.iter().map(|&cell| cell as u64).collect();
        write_slice(output, &cells);
    }

    // Read what `encode` wrote, advancing `input` past it.
    pub(crate) fn decode(input: &mut &[u8]) -> Result<Self, TileError> {
        let mesh = Mesh::decode(input)?;
        let slopes: Vec<[f32; 2]> = read_slice(input)?;
        if slopes.len() != mesh.vertices.len() {
            return Err(TileError::InvalidMessage);
        }
        let bounds = read_slice::<f64>(input)?
            .try_into()
            .map_err(|_| TileError::InvalidMessage)?;
        let x = read_slice(input)?;
        let y = read_slice(input)?;
        let cells = read_slice::<u64>(input)?
            .into_iter()
            .map(|cell| usize::try_from(cell).map_err(|_| TileError::InvalidMessage))
            .collect::<Result<Vec<_>, _>>()?;

        // Reject grids that `height` would index out of bounds.
        if x.len() != NODE_SPAN
            || y.len() != NODE_SPAN
            || cells.len() != CELL_SPAN * CELL_SPAN + 1
            || cells.windows(2).any(|pair| pair[0] > pair[1])
            || cells.last() != Some(&mesh.indices.len())
        {
            return Err(TileError::InvalidMessage);
        }
        Ok(Self {
            mesh,
            slopes,
            bounds,
            x,
            y,
            cells,
        })
    }
}

impl Mesh {
    // Append vertex and index arrays in native byte order; both threads share one machine.
    pub(crate) fn encode(&self, output: &mut Vec<u8>) {
        write_slice(output, &self.vertices);
        write_slice(output, &self.indices);
    }

    // Read what `encode` wrote, advancing `input` past it.
    pub(crate) fn decode(input: &mut &[u8]) -> Result<Self, TileError> {
        let vertices = read_slice(input)?;
        let indices: Vec<[u32; 3]> = read_slice(input)?;
        if indices
            .iter()
            .flatten()
            .any(|&i| i as usize >= vertices.len())
        {
            return Err(TileError::InvalidMessage);
        }
        Ok(Self { vertices, indices })
    }
}

pub(super) fn build(
    info: TileInfo,
    layers: Vec<Layer<[f64; 2]>>,
    mut sample: impl FnMut([f64; 2]) -> Result<f64, TileError>,
) -> Result<TileData, TileError> {
    let frame = Frame {
        width: f64::from(1_u32 << info.zoom) * TILE_SIZE as f64,
        origin: [info.x, info.y].map(|value| f64::from(value) * TILE_SIZE as f64),
    };
    let terrain = frame.build_terrain(&mut sample)?;
    let mut output = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut features = Vec::with_capacity(layer.features.len());
        for feature in layer.features {
            let geometry = feature.geometry.map(|points, topology| {
                let mut output = Vec::new();
                for (index, &pixel) in points.iter().enumerate() {
                    let point = frame.project(pixel);
                    if topology == Topology::Points || index == 0 {
                        output.push(frame.lift(pixel, &terrain, &mut sample)?);
                        continue;
                    }
                    let a = frame.project(points[index - 1]);
                    let mut cuts = vec![1.0];
                    // Preparation splits cell edges; split each remaining segment at its diagonal.
                    let middle = [(a[0] + point[0]) * 0.5, (a[1] + point[1]) * 0.5];
                    let cell = frame.pixel(middle).map(|value| (value - 0.5).floor() + 0.5);
                    let nw = frame.project(cell);
                    let se = frame.project([cell[0] + 1.0, cell[1] + 1.0]);
                    let distance = |p: [f64; 2]| {
                        (p[0] - nw[0]) / (se[0] - nw[0]) - (p[1] - nw[1]) / (se[1] - nw[1])
                    };
                    let [before, after] = [distance(a), distance(point)];
                    if before * after < 0.0 {
                        cuts.insert(0, before / (before - after));
                    }
                    for t in cuts {
                        if t == 1.0 {
                            output.push(frame.lift(pixel, &terrain, &mut sample)?);
                            continue;
                        }
                        let p = [a[0] + (point[0] - a[0]) * t, a[1] + (point[1] - a[1]) * t];
                        output.push(frame.lift(frame.pixel(p), &terrain, &mut sample)?);
                    }
                }
                Ok(output)
            })?;
            let fill = match &geometry {
                Geometry::Polygons(polygons) => Some(terrain.fill(polygons)?.into()),
                _ => None,
            };
            features.push(Feature {
                class: feature.class,
                subclass: feature.subclass,
                name: feature.name,
                rank: feature.rank,
                geometry,
                fill,
            });
        }
        output.push(Layer {
            name: layer.name,
            features,
        });
    }
    Ok(TileData {
        terrain: terrain.into(),
        layers: output,
    })
}

impl Terrain {
    // Drape lines as ribbons of the given width in degrees, cut at the tile's edges.
    pub(crate) fn stroke(&self, lines: &[Vec<[f64; 3]>], width: f64) -> Mesh {
        let half = width * 0.5;
        let mut output = Builder::default();
        for line in lines {
            let Some(&[mut x, mut y, _]) = line.first() else {
                continue;
            };
            for (index, &[next_x, next_y, _]) in line.iter().enumerate().skip(1) {
                let [dx, dy] = [next_x - x, next_y - y];
                let length = dx.hypot(dy);
                // Merge steps too short to see, but keep the line's end.
                if length == 0.0 || (length < half && index + 1 < line.len()) {
                    continue;
                }
                // Extend both ends by half the width, so ribbons stay whole around bends.
                let [ax, ay] = [dx / length * half, dy / length * half];
                let quad = [
                    [x - ax - ay, y - ay + ax],
                    [next_x + ax - ay, next_y + ay + ax],
                    [next_x + ax + ay, next_y + ay - ax],
                    [x - ax + ay, y - ay - ax],
                ];
                self.drape_quad(quad, &mut output);
                [x, y] = [next_x, next_y];
            }
        }
        output.mesh
    }

    // Split a quad along terrain faces. General overlays, as in `fill`, take ten times longer.
    fn drape_quad(&self, quad: [[f64; 2]; 4], output: &mut Builder) {
        let low = quad
            .into_iter()
            .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1])]);
        let high = quad
            .into_iter()
            .reduce(|a, b| [a[0].max(b[0]), a[1].max(b[1])]);
        let (Some([west, south]), Some([east, north])) = (low, high) else {
            return;
        };
        let columns = self.x.partition_point(|&x| x <= west).saturating_sub(1)
            ..self.x.partition_point(|&x| x < east).min(CELL_SPAN);
        let rows = self.y.partition_point(|&y| y >= north).saturating_sub(1)
            ..self.y.partition_point(|&y| y > south).min(CELL_SPAN);
        for row in rows {
            for column in columns.clone() {
                let cell = row * CELL_SPAN + column;
                for indices in &self.mesh.indices[self.cells[cell]..self.cells[cell + 1]] {
                    let face = indices.map(|index| self.mesh.vertices[index as usize]);
                    let polygon = clip_face(&quad, face);
                    for index in 2..polygon.len() {
                        output.push(
                            [polygon[0], polygon[index - 1], polygon[index]]
                                .map(|point| drape(point, face)),
                        );
                    }
                }
            }
        }
    }

    fn fill(&self, polygons: &[Vec<Vec<[f64; 3]>>]) -> Result<Mesh, TileError> {
        let mut output = Builder::default();
        let mut overlay = Overlay::<i64>::new_custom(
            0,
            IntOverlayOptions {
                ogc: true,
                ..IntOverlayOptions::keep_all_points()
            },
            Default::default(),
        );
        for rings in polygons {
            let subject: Vec<Vec<_>> = rings
                .iter()
                .map(|ring| {
                    ring[..ring.len() - 1]
                        .iter()
                        .map(|&[x, y, _]| integer([x, y]))
                        .collect()
                })
                .collect();
            let Some(north) = subject.iter().flatten().map(|p| p.y).max() else {
                continue;
            };
            let south = subject.iter().flatten().map(|p| p.y).min().unwrap();
            let first = self
                .y
                .partition_point(|&y| y >= north as f64 * GRID_UNIT)
                .saturating_sub(1)
                .min(CELL_SPAN - 1);
            let last = self
                .y
                .partition_point(|&y| y > south as f64 * GRID_UNIT)
                .min(CELL_SPAN - 1);
            // Clip rows first so large polygons are not reprocessed for every terrain face.
            for row in first..=last {
                let north = self.y[row].min(self.bounds[3]);
                let south = self.y[row + 1].max(self.bounds[1]);
                let strip = [
                    integer([self.bounds[0], north]),
                    integer([self.bounds[2], north]),
                    integer([self.bounds[2], south]),
                    integer([self.bounds[0], south]),
                ];
                overlay.reinit_with_subj_and_clip(&subject, &strip);
                let shapes = overlay.overlay(OverlayRule::Intersect, FillRule::EvenOdd);
                for shape in shapes {
                    let minimum =
                        shape.iter().flatten().map(|p| p.x).min().unwrap() as f64 * GRID_UNIT;
                    let maximum =
                        shape.iter().flatten().map(|p| p.x).max().unwrap() as f64 * GRID_UNIT;
                    let first = self
                        .x
                        .partition_point(|&x| x <= minimum)
                        .saturating_sub(1)
                        .min(CELL_SPAN - 1);
                    let last = self.x.partition_point(|&x| x < maximum).min(CELL_SPAN - 1);
                    for column in first..=last {
                        let cell = row * CELL_SPAN + column;
                        for indices in &self.mesh.indices[self.cells[cell]..self.cells[cell + 1]] {
                            let face = indices.map(|index| self.mesh.vertices[index as usize]);
                            let clip = face.map(|[x, y, _]| integer([x, y]));
                            overlay.reinit_with_subj_and_clip(&shape, &clip);
                            for clipped in
                                overlay.overlay(OverlayRule::Intersect, FillRule::EvenOdd)
                            {
                                for triangle in triangulate(&clipped)? {
                                    output.push(triangle.map(|p| drape(coordinate(p), face)));
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(output.mesh)
    }
}

struct Frame {
    width: f64,
    origin: [f64; 2],
}

impl Frame {
    fn build_terrain(
        &self,
        sample: &mut impl FnMut([f64; 2]) -> Result<f64, TileError>,
    ) -> Result<Terrain, TileError> {
        let nw = self.project(self.origin);
        let se = self.project(self.origin.map(|value| value + TILE_SIZE as f64));
        let bounds = [nw[0], se[1], se[0], nw[1]];
        // Read each height once, with the extra ring of samples that edge slopes need.
        let first = self.origin.map(|value| value - 1.5);
        let mut heights = Vec::with_capacity(SAMPLE_SPAN * SAMPLE_SPAN);
        for row in 0..SAMPLE_SPAN {
            let y = (first[1] + row as f64).clamp(0.0, self.width);
            for column in 0..SAMPLE_SPAN {
                heights.push(sample([first[0] + column as f64, y])?);
            }
        }
        let mut nodes = Vec::with_capacity(NODE_SPAN * NODE_SPAN);
        let mut output = Builder::default();
        for row in 0..NODE_SPAN {
            for column in 0..NODE_SPAN {
                let pixel = [
                    self.origin[0] - 0.5 + column as f64,
                    self.origin[1] - 0.5 + row as f64,
                ];
                let point = self.project(pixel);
                nodes.push([
                    point[0],
                    point[1],
                    heights[(row + 1) * SAMPLE_SPAN + column + 1],
                ]);
            }
        }
        let mut cells = Vec::with_capacity(CELL_SPAN * CELL_SPAN + 1);
        for row in 0..CELL_SPAN {
            for column in 0..CELL_SPAN {
                cells.push(output.mesh.indices.len());
                let nw = nodes[row * NODE_SPAN + column];
                let ne = nodes[row * NODE_SPAN + column + 1];
                let sw = nodes[(row + 1) * NODE_SPAN + column];
                let se = nodes[(row + 1) * NODE_SPAN + column + 1];
                for face in [[nw, se, ne], [nw, sw, se]] {
                    let polygon = clip_tile(&face.map(|[x, y, _]| integer([x, y])), bounds);
                    for pair in polygon.windows(2).skip(1) {
                        output.push(
                            [polygon[0], pair[0], pair[1]].map(|p| drape(coordinate(p), face)),
                        );
                    }
                }
            }
        }
        cells.push(output.mesh.indices.len());
        let slopes = output
            .mesh
            .vertices
            .iter()
            .map(|&vertex| self.slope(vertex, &heights))
            .collect();
        Ok(Terrain {
            mesh: output.mesh,
            slopes,
            bounds,
            cells,
            x: (0..NODE_SPAN).map(|column| nodes[column][0]).collect(),
            y: (0..NODE_SPAN)
                .map(|row| nodes[row * NODE_SPAN][1])
                .collect(),
        })
    }

    // Compare heights one pixel to each side, interpolating between samples. Neighboring tiles
    // hold the same samples, so slopes match along their shared edge.
    fn slope(&self, [longitude, latitude, _]: [f64; 3], heights: &[f64]) -> [f32; 2] {
        let height = |[x, y]: [f64; 2]| {
            let [column, row] = [x - self.origin[0] + 1.5, y - self.origin[1] + 1.5];
            let [u, v] = [column.fract(), row.fract()];
            let index = row as usize * SAMPLE_SPAN + column as usize;
            let top = heights[index] * (1.0 - u) + heights[index + 1] * u;
            let below = index + SAMPLE_SPAN;
            let bottom = heights[below] * (1.0 - u) + heights[below + 1] * u;
            top * (1.0 - v) + bottom * v
        };
        let [x, y] = self.pixel([longitude, latitude]);
        let rise = height([x + 1.0, y]) - height([x - 1.0, y]);
        let east = rise * self.width / (2.0 * super::LONGITUDE_SPAN);

        // The world's north and south edges have samples on one side only.
        let [top, bottom] = [y - 1.0, y + 1.0].map(|y| y.clamp(0.0, self.width));
        let rise = height([x, top]) - height([x, bottom]);
        let north = rise / (self.project([x, top])[1] - self.project([x, bottom])[1]);
        [east as f32, north as f32]
    }

    fn lift(
        &self,
        pixel: [f64; 2],
        terrain: &Terrain,
        sample: &mut impl FnMut([f64; 2]) -> Result<f64, TileError>,
    ) -> Result<[f64; 3], TileError> {
        let point = self.project(pixel);
        if let Some(height) = terrain.height(point) {
            return Ok([point[0], point[1], height]);
        }
        // Buffered geometry uses the same canonical faces outside this tile's returned mesh.
        let cell = pixel.map(|value| (value - 0.5).floor() + 0.5);
        let mut vertices = [[0.0; 3]; 4];
        for (vertex, offset) in
            vertices
                .iter_mut()
                .zip([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]])
        {
            let pixel = [cell[0] + offset[0], cell[1] + offset[1]];
            let p = self.project(pixel);
            *vertex = [
                p[0],
                p[1],
                sample([pixel[0], pixel[1].clamp(0.0, self.width)])?,
            ];
        }
        let [nw, ne, sw, se] = vertices;
        let first = [nw, se, ne];
        let weights = barycentric(point, first);
        let face = if weights.iter().all(|&weight| weight >= -FACE_EPSILON) {
            first
        } else {
            [nw, sw, se]
        };
        Ok(drape(point, face))
    }

    fn project(&self, point: [f64; 2]) -> [f64; 2] {
        let longitude = (point[0] / self.width - 0.5) * super::LONGITUDE_SPAN;
        let latitude = (PI * (1.0 - 2.0 * point[1] / self.width))
            .sinh()
            .atan()
            .to_degrees();
        coordinate(integer([longitude, latitude]))
    }

    fn pixel(&self, point: [f64; 2]) -> [f64; 2] {
        [
            (point[0] / super::LONGITUDE_SPAN + 0.5) * self.width,
            (1.0 - point[1].to_radians().tan().asinh() / PI) * 0.5 * self.width,
        ]
    }
}

#[derive(Default)]
struct Builder {
    mesh: Mesh,
    vertices: HashMap<IntPoint<i64>, u32>,
}

impl Builder {
    fn push(&mut self, mut face: [[f64; 3]; 3]) {
        let points = face.map(|[x, y, _]| integer([x, y]));
        let sign = area(points);
        if sign == 0 {
            return;
        }
        if sign < 0 {
            face.swap(1, 2);
        }
        let indices = face.map(|vertex| {
            *self
                .vertices
                .entry(integer([vertex[0], vertex[1]]))
                .or_insert_with(|| {
                    let index = self.mesh.vertices.len() as u32;
                    self.mesh.vertices.push(vertex);
                    index
                })
        });
        self.mesh.indices.push(indices);
    }
}

const CELL_SPAN: usize = TILE_SIZE + 1;
const NODE_SPAN: usize = CELL_SPAN + 1;
const SAMPLE_SPAN: usize = NODE_SPAN + 2;
// A shared binary degree grid (~0.1 micrometers) prevents per-operation seam rounding.
const GRID_SCALE: f64 = (1_u64 << 40) as f64;
const GRID_UNIT: f64 = 1.0 / GRID_SCALE;
const FACE_EPSILON: f64 = 1e-9;

fn triangulate(rings: &[Vec<IntPoint<i64>>]) -> Result<Vec<[IntPoint<i64>; 3]>, TileError> {
    let mut points = Vec::new();
    let mut holes = Vec::new();
    for (index, ring) in rings.iter().enumerate() {
        if index > 0 {
            holes.push(points.len());
        }
        points.extend_from_slice(ring);
    }
    let origin = points[0];
    let coordinates: Vec<_> = points
        .iter()
        .flat_map(|p| [(p.x - origin.x) as f64, (p.y - origin.y) as f64])
        .collect();
    let indices =
        earcutr::earcut(&coordinates, &holes, 2).map_err(|_| TileError::InvalidGeometry)?;
    let mut triangles: Vec<_> = indices
        .chunks_exact(3)
        .map(|i| [points[i[0]], points[i[1]], points[i[2]]])
        .filter(|&p| area(p) != 0)
        .collect();
    if triangles.is_empty() {
        return Err(TileError::InvalidGeometry);
    }

    // Earcut may drop collinear boundary points; restore them to avoid seam T-junctions.
    for point in points {
        if triangles.iter().any(|face| face.contains(&point)) {
            continue;
        }
        let mut split = None;
        'faces: for (index, face) in triangles.iter().enumerate() {
            for edge in 0..3 {
                let [a, b, c] = [face[edge], face[(edge + 1) % 3], face[(edge + 2) % 3]];
                if area([a, b, point]) == 0
                    && point.x >= a.x.min(b.x)
                    && point.x <= a.x.max(b.x)
                    && point.y >= a.y.min(b.y)
                    && point.y <= a.y.max(b.y)
                {
                    split = Some((index, [a, point, c], [point, b, c]));
                    break 'faces;
                }
            }
        }
        let Some((index, a, b)) = split else {
            return Err(TileError::InvalidGeometry);
        };
        triangles[index] = a;
        triangles.push(b);
    }
    Ok(triangles)
}

// Cut a convex polygon to a counterclockwise face, one side at a time.
fn clip_face(polygon: &[[f64; 2]], face: [[f64; 3]; 3]) -> Vec<[f64; 2]> {
    let mut polygon = polygon.to_vec();
    for index in 0..face.len() {
        let [a, b] = [face[index], face[(index + 1) % face.len()]];
        let inside = |p: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let mut kept = Vec::with_capacity(polygon.len() + 1);
        for (index, &start) in polygon.iter().enumerate() {
            let end = polygon[(index + 1) % polygon.len()];
            let [from, to] = [inside(start), inside(end)];
            if from >= 0.0 {
                kept.push(start);
            }
            if (from < 0.0) != (to < 0.0) {
                let t = from / (from - to);
                kept.push([0, 1].map(|axis| start[axis] + (end[axis] - start[axis]) * t));
            }
        }
        if kept.is_empty() {
            return kept;
        }
        polygon = kept;
    }
    polygon
}

fn clip_tile(points: &[IntPoint<i64>; 3], bounds: [f64; 4]) -> Vec<IntPoint<i64>> {
    if points.iter().all(|p| {
        let [x, y] = coordinate(*p);
        x >= bounds[0] && x <= bounds[2] && y >= bounds[1] && y <= bounds[3]
    }) {
        return points.to_vec();
    }
    let [west, south, east, north] = bounds.map(|value| (value * GRID_SCALE).round() as i64);
    let mut polygon = points.to_vec();
    for (axis, boundary, sign) in [(0, west, 1), (0, east, -1), (1, south, 1), (1, north, -1)] {
        let Some(&last) = polygon.last() else {
            break;
        };
        let component = |p: IntPoint<i64>| if axis == 0 { p.x } else { p.y };
        let mut previous = last;
        let mut output = Vec::new();
        for point in polygon {
            let before = (component(previous) - boundary) * sign;
            let after = (component(point) - boundary) * sign;
            if (before < 0) != (after < 0) {
                let [a, b] = if previous < point {
                    [previous, point]
                } else {
                    [point, previous]
                };
                let mut numerator = i128::from(boundary - component(a));
                let mut denominator = i128::from(component(b) - component(a));
                if denominator < 0 {
                    numerator = -numerator;
                    denominator = -denominator;
                }
                let other = |p: IntPoint<i64>| if axis == 0 { p.y } else { p.x };
                let value = numerator * i128::from(other(b) - other(a));
                let rounded = value.div_euclid(denominator)
                    + i128::from(value.rem_euclid(denominator) * 2 >= denominator);
                let other = other(a) + rounded as i64;
                output.push(if axis == 0 {
                    IntPoint::new(boundary, other)
                } else {
                    IntPoint::new(other, boundary)
                });
            }
            if after >= 0 {
                output.push(point);
            }
            previous = point;
        }
        output.dedup();
        if output.len() > 1 && output.first() == output.last() {
            output.pop();
        }
        polygon = output;
    }
    polygon
}

fn drape(point: [f64; 2], face: [[f64; 3]; 3]) -> [f64; 3] {
    let [_, u, v] = barycentric(point, face);
    let [a, b, c] = face;
    [
        point[0],
        point[1],
        a[2] + u * (b[2] - a[2]) + v * (c[2] - a[2]),
    ]
}

fn barycentric(point: [f64; 2], [a, b, c]: [[f64; 3]; 3]) -> [f64; 3] {
    let determinant = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let u = ((point[0] - a[0]) * (c[1] - a[1]) - (point[1] - a[1]) * (c[0] - a[0])) / determinant;
    let v = ((b[0] - a[0]) * (point[1] - a[1]) - (b[1] - a[1]) * (point[0] - a[0])) / determinant;
    [1.0 - u - v, u, v]
}

fn area([a, b, c]: [IntPoint<i64>; 3]) -> i128 {
    i128::from(b.x - a.x) * i128::from(c.y - a.y) - i128::from(b.y - a.y) * i128::from(c.x - a.x)
}

fn integer(point: [f64; 2]) -> IntPoint<i64> {
    IntPoint::new(
        (point[0] * GRID_SCALE).round() as i64,
        (point[1] * GRID_SCALE).round() as i64,
    )
}

fn coordinate(point: IntPoint<i64>) -> [f64; 2] {
    [point.x as f64 * GRID_UNIT, point.y as f64 * GRID_UNIT]
}

// Write a length-prefixed slice, e.g. [1.0, 2.0] → 2u32 then 16 bytes.
fn write_slice<T: bytemuck::Pod>(output: &mut Vec<u8>, values: &[T]) {
    output.extend_from_slice(&(values.len() as u32).to_ne_bytes());
    output.extend_from_slice(bytemuck::cast_slice(values));
}

// Copy a length-prefixed slice into aligned storage; the input bytes may be unaligned.
fn read_slice<T: bytemuck::Pod>(input: &mut &[u8]) -> Result<Vec<T>, TileError> {
    let (length, rest) = input
        .split_first_chunk::<4>()
        .ok_or(TileError::InvalidMessage)?;
    let count = u32::from_ne_bytes(*length) as usize;
    let size = count
        .checked_mul(size_of::<T>())
        .filter(|&size| size <= rest.len())
        .ok_or(TileError::InvalidMessage)?;
    let mut values = vec![T::zeroed(); count];
    bytemuck::cast_slice_mut(&mut values).copy_from_slice(&rest[..size]);
    *input = &rest[size..];
    Ok(values)
}
