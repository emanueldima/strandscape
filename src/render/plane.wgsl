struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) circle: vec2<f32>,
}

@vertex
fn vs_main(@location(0) position: vec4<f32>, @location(1) color: vec4<f32>, @location(2) circle: vec2<f32>) -> VertexOutput {
    return VertexOutput(position, color, circle);
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    // Ordinary planes use zero coordinates; disc quads retain only their circle.
    if dot(input.circle, input.circle) > 1.0 {
        discard;
    }
    return input.color;
}
