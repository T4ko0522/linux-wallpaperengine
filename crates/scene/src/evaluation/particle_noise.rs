/// Curl of the three offset Perlin fields used by the native Particle operators.
pub(super) fn curl_noise(position: [f32; 3]) -> [f32; 3] {
    const STEP: f32 = 1e-4;
    let [dx, dy, dz] = std::array::from_fn(|axis| {
        let mut lower = position;
        let mut upper = position;
        lower[axis] -= STEP;
        upper[axis] += STEP;
        let lower = noise_field(lower);
        let upper = noise_field(upper);
        std::array::from_fn::<_, 3, _>(|component| upper[component] - lower[component])
    });
    [
        (dy[2] - dz[1]) / (2.0 * STEP),
        (dz[0] - dx[2]) / (2.0 * STEP),
        (dx[1] - dy[0]) / (2.0 * STEP),
    ]
}

fn noise_field(point: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = point.map(f64::from);
    [
        perlin_noise(x, y, z) as f32,
        perlin_noise(x + 89.2, y + 33.1, z + 57.3) as f32,
        perlin_noise(x + 100.3, y + 120.1, z + 142.2) as f32,
    ]
}

fn perlin_noise(x: f64, y: f64, z: f64) -> f64 {
    // Match the native lattice indices by flooring before wrapping into the table.
    let [x_cell, y_cell, z_cell] = [x, y, z].map(|value| value.floor() as i32 as usize & 255);
    let [x, y, z] = [x, y, z].map(|value| value - value.floor());
    let [u, v, w] = [x, y, z].map(ease);

    let left = permute(x_cell) + y_cell;
    let right = permute(x_cell + 1) + y_cell;
    let left_front = permute(left) + z_cell;
    let right_front = permute(right) + z_cell;
    let left_back = permute(left + 1) + z_cell;
    let right_back = permute(right + 1) + z_cell;
    let plane = |z_offset: usize| {
        let z = z - z_offset as f64;
        let front = lerp(
            u,
            gradient(permute(left_front + z_offset), x, y, z),
            gradient(permute(right_front + z_offset), x - 1.0, y, z),
        );
        let back = lerp(
            u,
            gradient(permute(left_back + z_offset), x, y - 1.0, z),
            gradient(permute(right_back + z_offset), x - 1.0, y - 1.0, z),
        );
        lerp(v, front, back)
    };
    lerp(w, plane(0), plane(1))
}

fn gradient(hash: usize, x: f64, y: f64, z: f64) -> f64 {
    match hash & 15 {
        0x0 => x + y,
        0x1 => -x + y,
        0x2 => x - y,
        0x3 => -x - y,
        0x4 => x + z,
        0x5 => -x + z,
        0x6 => x - z,
        0x7 => -x - z,
        0x8 => y + z,
        0x9 | 0xd => -y + z,
        0xa => y - z,
        0xb | 0xf => -y - z,
        0xc => y + x,
        0xe => y - x,
        _ => unreachable!(),
    }
}

fn ease(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(t: f64, start: f64, end: f64) -> f64 {
    start + t * (end - start)
}

fn permute(index: usize) -> usize {
    usize::from(PERLIN_PERMUTATION[index & 255])
}

// Same Perlin permutation as the native NoiseUtils.h.
const PERLIN_PERMUTATION: [u8; 256] = [
    151, 160, 137, 91, 90, 15, 131, 13, 201, 95, 96, 53, 194, 233, 7, 225, 140, 36, 103, 30, 69,
    142, 8, 99, 37, 240, 21, 10, 23, 190, 6, 148, 247, 120, 234, 75, 0, 26, 197, 62, 94, 252, 219,
    203, 117, 35, 11, 32, 57, 177, 33, 88, 237, 149, 56, 87, 174, 20, 125, 136, 171, 168, 68, 175,
    74, 165, 71, 134, 139, 48, 27, 166, 77, 146, 158, 231, 83, 111, 229, 122, 60, 211, 133, 230,
    220, 105, 92, 41, 55, 46, 245, 40, 244, 102, 143, 54, 65, 25, 63, 161, 1, 216, 80, 73, 209, 76,
    132, 187, 208, 89, 18, 169, 200, 196, 135, 130, 116, 188, 159, 86, 164, 100, 109, 198, 173,
    186, 3, 64, 52, 217, 226, 250, 124, 123, 5, 202, 38, 147, 118, 126, 255, 82, 85, 212, 207, 206,
    59, 227, 47, 16, 58, 17, 182, 189, 28, 42, 223, 183, 170, 213, 119, 248, 152, 2, 44, 154, 163,
    70, 221, 153, 101, 155, 167, 43, 172, 9, 129, 22, 39, 253, 19, 98, 108, 110, 79, 113, 224, 232,
    178, 185, 112, 104, 218, 246, 97, 228, 251, 34, 242, 193, 238, 210, 144, 12, 191, 179, 162,
    241, 81, 51, 145, 235, 249, 14, 239, 107, 49, 192, 214, 31, 181, 199, 106, 157, 184, 84, 204,
    176, 115, 121, 50, 45, 127, 4, 150, 254, 138, 236, 205, 93, 222, 114, 67, 29, 24, 72, 243, 141,
    128, 195, 78, 66, 215, 61, 156, 180,
];

#[cfg(test)]
mod tests {
    use super::curl_noise;

    #[test]
    fn curl_noise_matches_native_perlin_samples() {
        // Bits captured from NoiseUtils.h's curlNoise with GLM 1.0.2 and g++ -O2 -ffp-contract=off.
        let cases = [
            ([0.125, 0.5, 0.75], [0x3f704259, 0xbff947eb, 0x3fba2497]),
            ([-0.375, 0.25, -1.5], [0xbf13c808, 0xbfd89e1a, 0xbf41fa34]),
            ([0.0, 0.0, 0.0], [0xbf0a6a92, 0x3feb4eb5, 0x3f19d8c4]),
            ([-256.1, 255.9, 0.0], [0xbfa141bd, 0x40097f96, 0xbe076bf8]),
            (
                [12.375, -3.0625, 91.8125],
                [0x3fe7bbbb, 0xbf909629, 0xbe060c68],
            ),
            ([1.0, -2.0, 3.0], [0xbf99575f, 0xbf96a203, 0x3f0ed281]),
        ];
        for (position, expected) in cases {
            for (actual, expected) in curl_noise(position).into_iter().zip(expected) {
                let expected = f32::from_bits(expected);
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "{position:?}: {actual} != {expected}"
                );
            }
        }
    }
}
