//! Vertex order and projection for the Rust Scene draw passes.
use glam::{Mat4, Vec3};
use wallpaperengine_scene::evaluation::ResolvedObjectSnapshot;

#[derive(Clone, Copy)]
pub(super) enum LayerGeometry {
    Image { alignment: [f32; 2] },
    Text { offset: [f32; 2] },
}

pub(super) fn image_alignment(authored: &str) -> [f32; 2] {
    let horizontal = if authored.contains("left") {
        1.0
    } else if authored.contains("right") {
        -1.0
    } else {
        0.0
    };
    let vertical = if authored.contains("top") {
        -1.0
    } else if authored.contains("bottom") {
        1.0
    } else {
        0.0
    };
    [horizontal, vertical]
}

pub(super) const OUTPUT_QUAD: [[f32; 5]; 6] = [
    [-1.0, 1.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 0.0, 1.0, 0.0],
    [-1.0, -1.0, 0.0, 0.0, 1.0],
    [-1.0, -1.0, 0.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0, 0.0],
    [1.0, -1.0, 0.0, 1.0, 1.0],
];
pub(super) fn quad(left: f32, right: f32, bottom: f32, top: f32) -> [[f32; 5]; 6] {
    [
        [left, top, 0.0, 0.0, 1.0],
        [left, bottom, 0.0, 0.0, 0.0],
        [right, top, 0.0, 1.0, 1.0],
        [right, top, 0.0, 1.0, 1.0],
        [left, bottom, 0.0, 0.0, 0.0],
        [right, bottom, 0.0, 1.0, 0.0],
    ]
}

pub(super) const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

pub(super) fn layer_geometry(
    [w, h]: [f32; 2],
    [width, height]: [f32; 2],
    transform: ResolvedObjectSnapshot,
    geometry: LayerGeometry,
) -> ([[f32; 5]; 6], [f32; 16]) {
    let projection = Mat4::from_cols_array(&[
        2.0 / w,
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 / h,
        0.0,
        0.0,
        0.0,
        0.0,
        -0.002,
        0.0,
        0.0,
        0.0,
        -1.0,
        1.0,
    ]);
    let [x, y, z] = transform.origin.to_array();
    let [sx, sy, sz] = transform.scale.to_array();
    let LayerGeometry::Image { alignment } = geometry else {
        let model = Mat4::from_translation(Vec3::new(x - w * 0.5, h * 0.5 - y, z))
            * Mat4::from_rotation_z(-transform.angle)
            * Mat4::from_scale(Vec3::new(sx, sy, sz));
        let LayerGeometry::Text {
            offset: [left, top],
        } = geometry
        else {
            unreachable!()
        };
        let right = left + width;
        let bottom = top + height;
        return (
            [
                [left, top, 0.0, 0.0, 0.0],
                [right, top, 0.0, 1.0, 0.0],
                [right, bottom, 0.0, 1.0, 1.0],
                [left, top, 0.0, 0.0, 0.0],
                [right, bottom, 0.0, 1.0, 1.0],
                [left, bottom, 0.0, 0.0, 1.0],
            ],
            (projection * model).to_cols_array(),
        );
    };
    let half_width = width * sx * 0.5;
    let half_height = height * sy * 0.5;
    let offset_x = half_width * alignment[0];
    let offset_y = half_height * alignment[1];
    let left = x - half_width + offset_x - w * 0.5;
    let right = x + half_width + offset_x - w * 0.5;
    let bottom = h * 0.5 - (y + half_height + offset_y);
    let top = h * 0.5 - (y - half_height + offset_y);
    let mut model = Mat4::from_translation(Vec3::new(0.0, 0.0, z));
    if transform.angle != 0.0 {
        let center = Vec3::new((left + right) * 0.5, (bottom + top) * 0.5, 0.0);
        model = model
            * Mat4::from_translation(center)
            * Mat4::from_rotation_z(-transform.angle)
            * Mat4::from_translation(-center);
    }
    (
        quad(left, right, bottom, top),
        (projection * model).to_cols_array(),
    )
}

pub(super) fn puppet_projection(
    quad: [[f32; 5]; 6],
    projection: [f32; 16],
    scale: Vec3,
) -> [f32; 16] {
    let center = Vec3::new(
        (quad[0][0] + quad[5][0]) * 0.5,
        (quad[0][1] + quad[5][1]) * 0.5,
        0.0,
    );
    (Mat4::from_cols_array(&projection)
        * (Mat4::from_translation(center) * Mat4::from_scale(scale)))
    .to_cols_array()
}

pub(super) fn copy_projection([width, height]: [f32; 2]) -> [f32; 16] {
    [
        2.0 / width,
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 / height,
        0.0,
        0.0,
        0.0,
        0.0,
        -1.0,
        0.0,
        -1.0,
        -1.0,
        0.0,
        1.0,
    ]
}
