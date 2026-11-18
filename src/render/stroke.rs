use {
    super::{PlaneVertex, QUAD},
    crate::scene::Stroke,
    glam::{Mat4, Vec2, Vec4},
};

pub(super) fn build(
    stroke: &Stroke,
    clip_from_world: Mat4,
    viewport: Vec2,
) -> Option<[PlaneVertex; 18]> {
    let mut points = [stroke.start, stroke.end].map(|point| clip_from_world * point.extend(1.0));
    if points.iter().any(|point| !point.is_finite())
        || !viewport.is_finite()
        || viewport.min_element() <= 0.0
        || !stroke.width_px.is_finite()
        || stroke.width_px <= 0.0
    {
        return None;
    }

    // Clip depth before dividing by W so camera crossings cannot explode the stroke.
    for plane in [Vec4::Z, Vec4::new(0.0, 0.0, -1.0, 1.0)] {
        let distances = points.map(|point| point.dot(plane));
        if distances.iter().all(|distance| *distance < 0.0) {
            return None;
        }
        for index in 0..2 {
            if distances[index] < 0.0 {
                points[index] = points[index].lerp(
                    points[1 - index],
                    distances[index] / (distances[index] - distances[1 - index]),
                );
            }
        }
    }
    if points.iter().any(|point| point.w <= 0.0) {
        return None;
    }

    let screen = points.map(|point| point.truncate().truncate() / point.w * viewport * 0.5);
    let direction = (screen[1] - screen[0]).normalize_or_zero();
    let normal = Vec2::new(-direction.y, direction.x);

    // Offset only projected XY; preserve homogeneous depth for terrain occlusion.
    Some(std::array::from_fn(|index| {
        let [x, y] = QUAD[index % QUAD.len()];
        let part = index / QUAD.len();
        let (mut point, offset, circle) = if part == 0 {
            (points[usize::from(x > 0.0)], normal * y, [0.0; 2])
        } else {
            (points[part - 1], Vec2::new(x, y), [x * 2.0, y * 2.0])
        };
        let offset = offset * stroke.width_px * 2.0 / viewport * point.w;
        point.x += offset.x;
        point.y += offset.y;
        PlaneVertex {
            position: point.to_array(),
            color: stroke.color,
            circle,
        }
    }))
}

#[cfg(test)]
mod tests {
    use {super::*, glam::Vec3};

    #[test]
    fn width_caps_and_depth() {
        let line = Stroke {
            start: Vec3::new(-1.0, -0.5, -2.0),
            end: Vec3::new(1.0, 0.5, -6.0),
            width_px: 2.5,
            color: [0.2, 0.4, 0.6, 1.0],
        };
        for viewport in [Vec2::new(800.0, 600.0), Vec2::new(600.0, 900.0)] {
            let clip = Mat4::perspective_rh(0.8, viewport.x / viewport.y, 0.1, 100.0);
            let vertices = build(&line, clip, viewport).unwrap();
            let pixels = vertices.map(|vertex| {
                let point = Vec4::from_array(vertex.position);
                point.truncate().truncate() / point.w * viewport * 0.5
            });
            for [a, b] in [[0, 5], [1, 2], [6, 7], [12, 13]] {
                assert!((pixels[a].distance(pixels[b]) - line.width_px).abs() < 0.001);
            }

            for (index, vertex) in vertices.iter().enumerate() {
                let part = index / QUAD.len();
                let [x, y] = QUAD[index % QUAD.len()];
                let endpoint = if part == 0 {
                    usize::from(x > 0.0)
                } else {
                    part - 1
                };
                let expected = clip * [line.start, line.end][endpoint].extend(1.0);
                assert_eq!(vertex.position[2], expected.z);
                assert_eq!(vertex.position[3], expected.w);
                assert_eq!(vertex.color, line.color);
                assert_eq!(
                    vertex.circle,
                    if part == 0 {
                        [0.0; 2]
                    } else {
                        [x * 2.0, y * 2.0]
                    }
                );
            }
        }
    }

    #[test]
    fn clips_camera_crossings() {
        let clip = Mat4::perspective_rh(0.8, 1.0, 0.1, 10.0);
        let viewport = Vec2::splat(800.0);
        for (start, end, visible) in [
            (-1.0, 1.0, true),
            (1.0, -1.0, true),
            (-1.0, -20.0, true),
            (-20.0, -1.0, true),
            (1.0, 2.0, false),
            (-0.01, -0.02, false),
            (-20.0, -30.0, false),
        ] {
            let line = Stroke {
                start: Vec3::new(-0.5, 0.0, start),
                end: Vec3::new(0.5, 0.0, end),
                width_px: 1.0,
                color: [1.0; 4],
            };
            let result = build(&line, clip, viewport);
            assert_eq!(result.is_some(), visible);
            if let Some(vertices) = result {
                for vertex in vertices {
                    let point = Vec4::from_array(vertex.position);
                    assert!(point.is_finite() && point.w > 0.0);
                    assert!(point.z / point.w >= -0.00001 && point.z / point.w <= 1.00001);
                }
            }
        }
    }

    #[test]
    fn aligned_stroke_keeps_round_cap() {
        let line = Stroke {
            start: Vec3::new(0.0, 0.0, -1.0),
            end: Vec3::new(0.0, 0.0, -2.0),
            width_px: 1.0,
            color: [1.0; 4],
        };
        let vertices = build(
            &line,
            Mat4::perspective_rh(0.8, 1.0, 0.1, 10.0),
            Vec2::splat(800.0),
        )
        .unwrap();
        assert!(
            vertices
                .iter()
                .all(|vertex| Vec4::from_array(vertex.position).is_finite())
        );
        assert_ne!(vertices[6].position[0], vertices[7].position[0]);
    }
}
