include!("src/sun.rs");

fn main() {
    // The target's system, unlike `cfg!`, which would be this machine's.
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        slint_build::compile("ui/linux.slint").unwrap();
        return;
    }
    slint_build::compile("ui/app.slint").unwrap();
    // Skia links OpenGL, which the software renderer never calls; loading it costs ~400 KB.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:OPENGL32.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    println!("cargo:rerun-if-changed=src/sun.rs");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let ico = out.join("dimly.ico");
    std::fs::write(&ico, icon(&[16, 20, 24, 32, 40, 48, 64, 256])).unwrap();
    let rc = out.join("dimly.rc");
    let path = ico.to_str().unwrap().replace('\\', "/");
    std::fs::write(&rc, format!("1 ICON \"{path}\"\n")).unwrap();
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}

/// An .ico with a 32-bit image of the logo at each size.
fn icon(sizes: &[i32]) -> Vec<u8> {
    let mut head: Vec<u8> = [0u16, 1, sizes.len() as u16]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let mut data = Vec::new();
    for &size in sizes {
        let mask = ((size + 31) / 32 * 4 * size) as usize;
        let mut image = Vec::new();
        for v in [40, size, 2 * size] {
            image.extend_from_slice(&v.to_le_bytes());
        }
        image.extend_from_slice(&1u16.to_le_bytes());
        image.extend_from_slice(&32u16.to_le_bytes());
        image.extend_from_slice(&[0; 24]);
        let pixels = sun(size, 17.0, LOGO);
        for row in pixels.chunks(size as usize).rev() {
            image.extend(row.iter().flat_map(|p| p.to_le_bytes()));
        }
        image.resize(image.len() + mask, 0);
        let dim = if size >= 256 { 0 } else { size as u8 };
        head.extend_from_slice(&[dim, dim, 0, 0]);
        head.extend_from_slice(&1u16.to_le_bytes());
        head.extend_from_slice(&32u16.to_le_bytes());
        head.extend_from_slice(&(image.len() as u32).to_le_bytes());
        let offset = 6 + 16 * sizes.len() + data.len();
        head.extend_from_slice(&(offset as u32).to_le_bytes());
        data.extend(image);
    }
    head.extend(data);
    head
}
