struct View {
    clip_from_world: mat4x4<f32>,
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) center_radius: vec4<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
}

struct FragmentOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@vertex
fn vs_main(@location(0) position: vec2<f32>, @location(1) local: vec2<f32>,
    @location(2) center_radius: vec4<f32>, @location(3) color: vec4<f32>) -> VertexOutput {
    return VertexOutput(vec4<f32>(position, 0.0, 1.0), local, center_radius, color);
}

@fragment
fn fs_main(input: VertexOutput) -> FragmentOutput {
    let height_squared = 1.0 - dot(input.local, input.local);
    if height_squared < 0.0 { discard; }

    // Pixel coordinates define the silhouette; a hemisphere supplies lighting and depth.
    let right = normalize(vec3<f32>(view.clip_from_world[0].x,
        view.clip_from_world[1].x, view.clip_from_world[2].x));
    let up = normalize(vec3<f32>(view.clip_from_world[0].y,
        view.clip_from_world[1].y, view.clip_from_world[2].y));
    let normal = right * input.local.x + up * input.local.y
        + cross(right, up) * sqrt(height_squared);
    let point = input.center_radius.xyz + normal * input.center_radius.w;
    let projected = view.clip_from_world * vec4<f32>(point, 1.0);
    let depth = projected.z / projected.w;
    if depth < 0.0 || depth > 1.0 { discard; }
    let light = normalize(vec3<f32>(-0.5, 1.0, 0.7));
    let brightness = 0.25 + 0.75 * max(dot(normal, light), 0.0);
    return FragmentOutput(vec4<f32>(input.color.rgb * brightness, input.color.a), depth);
}
