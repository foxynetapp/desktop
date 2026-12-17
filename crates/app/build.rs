//! Rasterises the logo master (assets/logo.svg) into the exe icon (16-256 px) and the tray icons (32 px, one
//! status dot per session state).

use std::{env, fs, path::PathBuf};

fn render(tree: &resvg::usvg::Tree, size: u32) -> Vec<u8> {
    let mut pm = resvg::tiny_skia::Pixmap::new(size, size).expect("icon size");
    let s = tree.size();
    // fit and centre the 377x329 trace in a square
    let k = size as f32 / s.width().max(s.height());
    let (dx, dy) = ((size as f32 - s.width() * k) / 2., (size as f32 - s.height() * k) / 2.);
    resvg::render(tree, resvg::tiny_skia::Transform::from_row(k, 0., 0., k, dx, dy), &mut pm.as_mut());
    pm.encode_png().expect("png")
}

/// The logo at `size` with a status dot at its bottom right.
fn with_dot(tree: &resvg::usvg::Tree, size: u32, (r, g, b): (u8, u8, u8)) -> Vec<u8> {
    use resvg::tiny_skia::{BlendMode, FillRule, Paint, PathBuilder, Pixmap, Transform};
    let mut pm = Pixmap::decode_png(&render(tree, size)).expect("logo png");
    let k = size as f32 / 32.;
    let (cx, cy) = (size as f32 - 7. * k, size as f32 - 7. * k);
    let clear = Paint { blend_mode: BlendMode::Clear, ..Default::default() };
    let ring = PathBuilder::from_circle(cx, cy, 7. * k).unwrap();
    pm.fill_path(&ring, &clear, FillRule::Winding, Transform::identity(), None);
    let mut dot = Paint::default();
    dot.set_color_rgba8(r, g, b, 255);
    dot.anti_alias = true;
    let circle = PathBuilder::from_circle(cx, cy, 5.5 * k).unwrap();
    pm.fill_path(&circle, &dot, FillRule::Winding, Transform::identity(), None);
    pm.encode_png().expect("png")
}

fn main() {
    println!("cargo:rerun-if-changed=assets/logo.svg");
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let svg = fs::read("assets/logo.svg").unwrap();
    let tree = resvg::usvg::Tree::from_data(&svg, &resvg::usvg::Options::default()).unwrap();
    // the tray icon per session state: the logo with a status dot (theme.rs: muted, warn, connected green, err),
    // cut out of the logo by a clear ring so it reads on light and dark taskbars
    for (name, rgb) in [("disconnected", (0x92, 0xA0, 0xB3)), ("connecting", (0xDF, 0x92, 0x00)), ("connected", (0x22, 0xC5, 0x5E)), ("error", (0xEF, 0x44, 0x44))] {
        fs::write(out.join(format!("tray-{name}.png")), with_dot(&tree, 32, rgb)).unwrap();
    }
    // the MSIX package's logos (packaging/make-msix.ps1 picks them up from here)
    for (name, size) in [("msix-44.png", 44), ("msix-50.png", 50), ("msix-150.png", 150)] {
        fs::write(out.join(name), render(&tree, size)).unwrap();
    }

    // .ico with PNG entries (Vista+): header, directory, then the images.
    let sizes = [16u32, 20, 24, 32, 48, 256];
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&s| render(&tree, s)).collect();
    let mut ico = vec![0, 0, 1, 0];
    ico.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, p) in sizes.iter().zip(&pngs) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        ico.extend([b, b, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((p.len() as u32).to_le_bytes());
        ico.extend(offset.to_le_bytes());
        offset += p.len() as u32;
    }
    for p in &pngs {
        ico.extend(p);
    }
    let ico_path = out.join("foxy.ico");
    fs::write(&ico_path, ico).unwrap();

    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        let rc = out.join("foxy.rc");
        fs::write(&rc, format!("1 ICON \"{}\"\n", ico_path.display().to_string().replace(char::from(92), "/"))).unwrap();
        embed_resource::compile(&rc, embed_resource::NONE).manifest_optional().unwrap();
    }
}
