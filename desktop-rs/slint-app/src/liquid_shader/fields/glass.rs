use super::*;

// Four wavelength stops and the grazing edge of each pane.
const SPECTRA: [[Color; 5]; 4] = [
    [
        rgb(0x0B4F4A),
        rgb(0x10B981),
        rgb(0x5EEAD4),
        rgb(0xE6F4B8),
        [173.4, 244.8, 224.4],
    ],
    [
        rgb(0x7C2D12),
        rgb(0xF59E0B),
        rgb(0xFB7185),
        rgb(0xFDE68A),
        [255., 226.95, 183.6],
    ],
    [
        rgb(0x581C3E),
        rgb(0xE11D48),
        rgb(0xF472B6),
        rgb(0xFBCFE8),
        [255., 198.9, 224.4],
    ],
    [
        rgb(0x0F2A6B),
        rgb(0x2563EB),
        rgb(0x38BDF8),
        rgb(0xE0F2FE),
        [188.7, 229.5, 255.],
    ],
];

pub(super) fn prism(s: Scene, index: usize, ribs: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let [low, mid, high, peak, edge] = SPECTRA[index];
    let phase = s.t * 0.52 + s.e * (s.t * 0.76).sin() * 0.34;
    // Refraction and rim lighting are constant down each column.
    let columns: Vec<_> = (0..s.w)
        .map(|column| {
            let u = (column as f32 + 0.5) / s.w as f32;
            let section = (u * ribs).fract();
            let nx = (section * 2. - 1.) * 0.98;
            let nz = (1. - nx * nx).sqrt();
            let shoulder = 1. - nz;
            let x = u - nx * (0.92 + 0.97 * shoulder) / ribs;
            let fold = (x * 16. + phase * 0.77).sin() * 0.026;
            let crest = 0.79 + (x * 6.9 - phase).sin() * 0.10 + fold;
            let rim = (-(section - 0.91).abs() * 94.).exp()
                + 0.42 * (-(section - 0.08).abs() * 72.).exp();
            let dispersion = nx * shoulder * 0.21;
            let spectral_phase = x * 8.4 - phase * 0.73 + fold * 20.;
            let edge_light = edge.map(|c| c * (rim * 0.24 + shoulder * shoulder * 0.28));
            (nz, shoulder, crest, spectral_phase, dispersion, edge_light)
        })
        .collect();
    s.draw(|u, v| {
        let (nz, shoulder, crest, spectral_phase, dispersion, edge_light) =
            columns[(u * s.w as f32) as usize];
        let y = v + shoulder * 0.054;
        let d = (y - crest) / (0.19 + 0.09 * s.e);
        let halo = (-d * d).exp();
        let filament = (-(d + 0.16).abs() * 7.).exp();
        let wavelength = 0.5 + 0.47 * (spectral_phase - y * 4.8).sin();
        let spectrum = std::array::from_fn(|i| {
            let w = wavelength + [dispersion, 0., -dispersion][i];
            let a = low[i] + (mid[i] - low[i]) * step(0.02, 0.38, w);
            let b = a + (high[i] - a) * step(0.38, 0.74, w);
            b + (peak[i] - b) * step(0.83, 1., w)
        });
        let light = add(
            edge_light.map(|c| c * halo),
            spectrum,
            (halo * 0.76 + filament * 0.30) * (0.61 + 0.39 * nz),
        );
        add(s.base, light, step(0.12, 0.56, v) * (0.88 + 0.27 * s.e))
    })
}
