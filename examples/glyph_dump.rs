//! Temporary: dump menu glyphs to a PNG for visual parity checks.
use basalt_manager::icon::make_mono_menu_icon;

fn main() {
    let kinds = [
        "start", "stop", "logs", "monitor", "models", "engine", "settings", "about", "bolt",
        "torrent", "quit",
    ];
    let scale = 2usize;
    let cell = 20 * scale;
    let w = (cell * kinds.len()) as u32;
    let h = cell as u32;
    let mut img = vec![255u8; (w as usize * h as usize * 4)];
    for (i, kind) in kinds.iter().enumerate() {
        let g = make_mono_menu_icon(kind, 20, false);
        for gy in 0..20u32 {
            for gx in 0..20u32 {
                let idx = ((gy * 20 + gx) * 4) as usize;
                let a = g[idx + 3];
                if a == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let x = i as u32 * cell as u32 + gx * scale as u32 + sx as u32;
                        let y = gy * scale as u32 + sy as u32;
                        let di = ((y * w + x) * 4) as usize;
                        img[di] = 15;
                        img[di + 1] = 23;
                        img[di + 2] = 42;
                        img[di + 3] = 255;
                    }
                }
            }
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create("/tmp/glyphs.png").unwrap());
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    let mut writer = enc.write_header().unwrap();
    writer.write_image_data(&img).unwrap();
    println!("wrote /tmp/glyphs.png");
}