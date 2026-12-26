use std::{env, fs, path::PathBuf};

// Create a single COFF .rsrc section. Windows uses numeric resource ids
// for the icon group (14) and each resolution (3).
fn put(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn directory(buf: &mut [u8], at: usize, ids: &[(u32, usize)]) {
    put(buf, at + 12, (ids.len() as u32) << 16);
    for (i, &(id, target)) in ids.iter().enumerate() {
        put(buf, at + 16 + i * 8, id);
        put(buf, at + 20 + i * 8, target as u32);
    }
}
fn main() {
    println!("cargo:rerun-if-changed=studio.ico");
    let ico = fs::read("studio.ico").unwrap();
    let mut group = ico[..6].to_vec();
    let mut icons = vec![];
    for (i, item) in ico[6..].chunks_exact(16).take(ico[4] as usize).enumerate() {
        let size = u32::from_le_bytes(item[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(item[12..].try_into().unwrap()) as usize;
        icons.push(&ico[offset..offset + size]);
        group.extend(&item[..12]);
        group.extend((i as u16 + 1).to_le_bytes());
    }
    let count = icons.len();
    icons.push(&group);
    let groups = 48 + count * 8;
    let languages = groups + 24;
    let data = languages + 24 * icons.len();
    let mut section = vec![0; data + 16 * icons.len()];
    let branch = 1usize << 31;
    directory(&mut section, 0, &[(3, branch + 32), (14, branch + groups)]);
    let entries: Vec<_> = (0..count)
        .map(|i| (i as u32 + 1, branch + languages + i * 24))
        .collect();
    directory(&mut section, 32, &entries);
    directory(
        &mut section,
        groups,
        &[(1, branch + languages + count * 24)],
    );
    let mut relocations = vec![];
    for (i, bytes) in icons.iter().enumerate() {
        let item = data + i * 16;
        directory(&mut section, languages + i * 24, &[(0, item)]);
        let start = section.len();
        put(&mut section, item, start as u32);
        put(&mut section, item + 4, bytes.len() as u32);
        section.extend(*bytes);
        while section.len() % 4 != 0 {
            section.push(0);
        }
        relocations.extend((item as u32).to_le_bytes());
        relocations.extend(0u32.to_le_bytes());
        relocations.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    let mut obj = vec![0; 60];
    put(&mut obj, 0, 0x00018664);
    put(&mut obj, 8, (60 + section.len() + relocations.len()) as u32);
    put(&mut obj, 12, 1);
    obj[20..25].copy_from_slice(b".rsrc");
    put(&mut obj, 36, section.len() as u32);
    put(&mut obj, 40, 60);
    put(&mut obj, 44, 60 + section.len() as u32);
    put(&mut obj, 52, icons.len() as u32);
    put(&mut obj, 56, 0x40300040);
    obj.extend(section);
    obj.extend(relocations);
    obj.extend(b".rsrc\0\0\0");
    obj.extend([0, 0, 0, 0, 1, 0, 0, 0, 3, 0, 4, 0, 0, 0]);
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("studio.obj");
    fs::write(&path, obj).unwrap();
    println!("cargo:rustc-link-arg={}", path.display());
}
