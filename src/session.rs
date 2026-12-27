//! The editor draft is independent of the clip currently streaming to the board.
use crate::{editor::Editor, Clip, FRAME};
use image::GrayAlphaImage;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
struct Snapshot<T> {
    version: u8,
    id: u64,
    editor: T,
}

fn atomic(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    let result = (|| {
        let mut writer = BufWriter::new(File::create(&temp)?);
        write(&mut writer)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

// Store decoded pixels once, never a path that depends on a removable drive.
// A generation number prevents old slider values from applying to a new file.
pub fn save(dir: &Path, editor: &Editor) -> io::Result<u64> {
    fs::create_dir_all(dir)?;
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let header = serde_json::to_vec(&Snapshot {
        version: 1,
        id,
        editor,
    })?;
    atomic(&dir.join("session.bin"), |out| {
        out.write_all(&(header.len() as u32).to_le_bytes())?;
        out.write_all(&header)?;
        out.write_all(&(editor.source.len() as u32).to_le_bytes())?;
        for img in &editor.source {
            out.write_all(&img.width().to_le_bytes())?;
            out.write_all(&img.height().to_le_bytes())?;
            out.write_all(img.as_raw())?;
        }
        Ok(())
    })?;
    Ok(id)
}

pub fn save_view(dir: &Path, id: u64, editor: &Editor) -> io::Result<()> {
    atomic(&dir.join("view.json"), |out| {
        serde_json::to_writer(
            out,
            &Snapshot {
                version: 1,
                id,
                editor,
            },
        )?;
        Ok(())
    })
}

fn valid(e: &Editor, count: usize) -> bool {
    e.start <= e.end
        && e.end < count
        && e.index <= e.end - e.start
        && (1..=24).contains(&e.fps)
        && (25..=500).contains(&e.zoom)
        && e.rotation < 4
        && e.fit < 3
        && e.mode < 3
        && (0..=255).contains(&e.threshold)
        && e.offset.0.is_finite()
        && e.offset.1.is_finite()
}

fn number(input: &mut impl Read) -> Option<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes).ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_session(dir: &Path) -> Option<(Editor, u64)> {
    let file = File::open(dir.join("session.bin")).ok()?;
    let size = file.metadata().ok()?.len();
    let mut input = BufReader::new(file);
    let len = number(&mut input)? as usize;
    if len > 16384 {
        return None;
    }
    let mut header = vec![0; len];
    input.read_exact(&mut header).ok()?;
    let saved: Snapshot<Editor> = serde_json::from_slice(&header).ok()?;
    let count = number(&mut input)? as usize;
    if saved.version != 1 || !(1..=240).contains(&count) || !valid(&saved.editor, count) {
        return None;
    }
    let mut editor = saved.editor;
    if let Ok(file) = File::open(dir.join("view.json")) {
        if let Ok(view) = serde_json::from_reader::<_, Snapshot<Editor>>(file.take(16384)) {
            if view.version == 1 && view.id == saved.id && valid(&view.editor, count) {
                editor = view.editor;
            }
        }
    }
    let mut remaining = size.checked_sub(8 + len as u64)?;
    for _ in 0..count {
        let w = number(&mut input)?;
        let h = number(&mut input)?;
        let bytes = (w as usize).checked_mul(h as usize)?.checked_mul(2)?;
        if bytes == 0 || bytes > 256 * 1024 * 1024 {
            return None;
        }
        remaining = remaining.checked_sub(8 + bytes as u64)?;
        let mut raw = vec![0; bytes];
        input.read_exact(&mut raw).ok()?;
        editor.source.push(GrayAlphaImage::from_raw(w, h, raw)?);
    }
    if remaining != 0 {
        return None;
    }
    editor.refresh();
    Some((editor, saved.id))
}

// Older versions kept only packed OLED pixels. Recover them losslessly rather
// than treating a frame as an editable copy of the original colour image.
pub fn restore(dir: &Path, published: &Clip) -> (Editor, Option<u64>) {
    if let Some((editor, id)) = read_session(dir) {
        return (editor, Some(id));
    }
    let mut editor = Editor::new();
    if dir.join("animation.bin").exists() || dir.join("saved_logo.dat").exists() {
        editor.source = published.binary[1..]
            .chunks_exact(FRAME)
            .map(|data| {
                GrayAlphaImage::from_fn(128, 64, |x, y| {
                    let i = (y * 128 + x) as usize;
                    let lit = data[i / 8] & (128 >> (i % 8)) != 0;
                    image::LumaA([if lit { 255 } else { 0 }, 255])
                })
            })
            .collect();
        editor.name = "С дисплея · 128 × 64".into();
        editor.fps = published.binary[0] as i32;
        editor.end = editor.source.len() - 1;
        editor.playing = editor.end > 0;
        editor.refresh();
    }
    (editor, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Sandbox(std::path::PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!("oled-{}-{unique}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn gif_restores_deleted_source_and_trim_without_overwriting_board() {
        let folder = Sandbox::new();
        let dir = &folder.0;
        let path = dir.join("Прыжок.gif");
        {
            let mut gif = image::codecs::gif::GifEncoder::new(File::create(&path).unwrap());
            for n in 0..4 {
                let pixels = image::RgbaImage::from_fn(160, 80, |x, y| {
                    let v = ((x + n * 55 + y) % 256) as u8;
                    image::Rgba([v, v, v, 255])
                });
                gif.encode_frame(image::Frame::from_parts(
                    pixels,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
            }
        }
        let media = crate::media::load(&path).unwrap();
        let mut e = Editor::new();
        e.source = media.frames;
        e.name = "Прыжок.gif".into();
        e.end = e.source.len() - 1;
        e.playing = true;
        e.fps = media.fps;
        e.refresh();
        let id = save(dir, &e).unwrap();
        fs::remove_file(path).unwrap();
        let old = Editor::new().clip();
        fs::write(dir.join("animation.bin"), &old.binary).unwrap();
        e.start = 1;
        e.end = 2;
        e.flip = [true, false];
        e.fps = 13;
        e.offset = (3.5, -4.);
        e.zoom = 140;
        e.mode = 1;
        e.threshold = 160;
        e.rotation = 1;
        e.invert = true;
        e.white = true;
        e.index = 1;
        e.playing = false;
        e.refresh();
        save_view(dir, id, &e).unwrap();
        let (restored, token) = restore(dir, &old);
        assert_eq!(token, Some(id));
        assert_eq!(restored.name, e.name);
        assert_eq!(restored.source, e.source);
        assert_eq!((restored.start, restored.end, restored.index), (1, 2, 1));
        assert!(!restored.playing);
        assert_eq!(restored.clip().binary, e.clip().binary);
        assert_eq!(fs::read(dir.join("animation.bin")).unwrap(), old.binary);
    }

    #[test]
    fn unsent_photo_survives_restart_and_ignores_stale_view() {
        let folder = Sandbox::new();
        let dir = &folder.0;
        let mut e = Editor::new();
        let old = e.clip();
        let path = dir.join("photo.png");
        e.preview().save(&path).unwrap();
        e.source = crate::media::load(&path).unwrap().frames;
        e.name = "photo.png".into();
        e.fps = 1;
        e.refresh();
        let id = save(dir, &e).unwrap();
        fs::remove_file(path).unwrap();
        e.zoom = 170;
        save_view(dir, id + 1, &e).unwrap();
        let (photo, _) = restore(dir, &old);
        assert_eq!(photo.name, "photo.png");
        assert_eq!(photo.zoom, 100);
        assert_eq!(photo.source, e.source);
        assert!(!dir.join("animation.bin").exists());
    }

    #[test]
    fn upgrade_preserves_published_frames_even_with_truncated_session() {
        let folder = Sandbox::new();
        let dir = &folder.0;
        let mut data = vec![15];
        data.extend((0..FRAME * 3).map(|i| (i * 17 + i / FRAME) as u8));
        let clip = Clip::new(data).unwrap();
        fs::write(dir.join("animation.bin"), &clip.binary).unwrap();
        for broken in [false, true] {
            if broken {
                fs::write(dir.join("session.bin"), b"bad").unwrap();
            }
            let (editor, _) = restore(dir, &clip);
            assert!(editor.playing);
            assert_eq!(editor.clip().binary, clip.binary);
        }
    }
}
