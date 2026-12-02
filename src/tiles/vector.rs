use {
    super::{Feature, Geometry, Layer, TileError},
    geo_types::Geometry as SourceGeometry,
    mvt_reader::{Reader, feature::Value},
};

pub(super) struct DecodedLayer {
    pub(super) extent: u32,
    pub(super) layer: Layer<[f64; 2]>,
}

pub(super) fn decode(bytes: Vec<u8>) -> Result<Vec<DecodedLayer>, TileError> {
    let reader = Reader::new(bytes)?;
    let mut layers = Vec::new();
    for metadata in reader.get_layer_metadata()? {
        if metadata.extent == 0 {
            return Err(TileError::InvalidGeometry);
        }

        let mut features = Vec::new();
        for source in reader.get_features_as::<f64>(metadata.layer_index)? {
            let mut properties = source.properties.unwrap_or_default();
            let mut text = |key| match properties.remove(key) {
                Some(Value::String(value)) => Some(value),
                _ => None,
            };
            let class = text("class");
            let subclass = text("subclass");
            let name = text("name_en").or_else(|| text("name:latin"));
            let rank = match properties.remove("rank") {
                Some(Value::Int(value) | Value::SInt(value)) => u32::try_from(value).ok(),
                Some(Value::UInt(value)) => u32::try_from(value).ok(),
                _ => None,
            };
            let geometry = match source.geometry {
                SourceGeometry::Point(point) => Geometry::Points(vec![[point.x(), point.y()]]),
                SourceGeometry::MultiPoint(points) => Geometry::Points(
                    points
                        .into_iter()
                        .map(|point| [point.x(), point.y()])
                        .collect(),
                ),
                SourceGeometry::LineString(line) => Geometry::Lines(vec![
                    line.0.into_iter().map(|point| [point.x, point.y]).collect(),
                ]),
                SourceGeometry::MultiLineString(lines) => Geometry::Lines(
                    lines
                        .0
                        .into_iter()
                        .map(|line| line.0.into_iter().map(|point| [point.x, point.y]).collect())
                        .collect(),
                ),
                SourceGeometry::Polygon(polygon) => Geometry::Polygons(vec![
                    std::iter::once(polygon.exterior())
                        .chain(polygon.interiors())
                        .map(|ring| ring.0.iter().map(|point| [point.x, point.y]).collect())
                        .collect(),
                ]),
                SourceGeometry::MultiPolygon(polygons) => Geometry::Polygons(
                    polygons
                        .0
                        .into_iter()
                        .map(|polygon| {
                            std::iter::once(polygon.exterior())
                                .chain(polygon.interiors())
                                .map(|ring| ring.0.iter().map(|point| [point.x, point.y]).collect())
                                .collect()
                        })
                        .collect(),
                ),
                _ => return Err(TileError::InvalidGeometry),
            };
            features.push(Feature {
                class,
                subclass,
                name,
                rank,
                geometry,
                fill: None,
            });
        }
        layers.push(DecodedLayer {
            extent: metadata.extent,
            layer: Layer {
                name: metadata.name,
                features,
            },
        });
    }
    Ok(layers)
}
