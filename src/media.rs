use image::{imageops::FilterType, AnimationDecoder, GrayAlphaImage, GrayImage};
use std::{fs::File, io::BufReader, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    core::{Result as WinResult, PCWSTR},
    Win32::{Media::MediaFoundation::*, System::Com::*},
};

pub struct Media {
    pub frames: Vec<GrayAlphaImage>,
    pub fps: i32,
    pub limited: bool,
}

fn thumbnail(img: image::DynamicImage) -> GrayAlphaImage {
    if img.width() > 512 || img.height() > 512 {
        img.resize(512, 512, FilterType::Triangle)
            .into_luma_alpha8()
    } else {
        img.into_luma_alpha8()
    }
}

pub fn load(path: &Path) -> Result<Media, String> {
    match path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "gif" => gif(path),
        "mp4" | "avi" | "wmv" | "mov" | "m4v" | "mkv" | "webm" => video(path),
        _ => image::open(path)
            .map(|img| Media {
                frames: vec![img.into_luma_alpha8()],
                fps: 1,
                limited: false,
            })
            .map_err(|e| e.to_string()),
    }
}

fn gif(path: &Path) -> Result<Media, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let decoder =
        image::codecs::gif::GifDecoder::new(BufReader::new(file)).map_err(|e| e.to_string())?;
    let mut frames = Vec::new();
    let mut elapsed = 0.;
    let mut limited = false;
    for frame in decoder.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        let (num, den) = frame.delay().numer_denom_ms();
        elapsed += if num == 0 {
            100.
        } else {
            num as f64 / den as f64
        };
        let pixels = thumbnail(frame.into_buffer().into());
        frames.push((elapsed, pixels));
        if frames.len() == 240 || elapsed >= 10000. {
            limited = true;
            break;
        }
    }
    if frames.is_empty() {
        return Err("Пустой GIF".into());
    }
    let fps = (1000. * frames.len() as f64 / elapsed)
        .round()
        .clamp(1., 24.) as i32;
    let count = (fps as f64 * elapsed / 1000.).round().clamp(1., 240.) as usize;
    let sampled = (0..count)
        .map(|i| {
            let time = i as f64 * elapsed / count as f64;
            frames[frames.partition_point(|(end, _)| *end <= time)]
                .1
                .clone()
        })
        .collect();
    Ok(Media {
        frames: sampled,
        fps,
        limited,
    })
}

fn video(path: &Path) -> Result<Media, String> {
    let url: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| e.to_string())?;
        let result = MFStartup(MF_VERSION, 0).and_then(|_| {
            let decoded = decode(PCWSTR(url.as_ptr()));
            let _ = MFShutdown();
            decoded
        });
        CoUninitialize();
        result.map_err(|e| format!("Windows не смогла прочитать видео: {e}"))
    }
}

unsafe fn decode(url: PCWSTR) -> WinResult<Media> {
    let reader = MFCreateSourceReaderFromURL(url, None)?;
    let id = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
    reader.SetStreamSelection(id, true)?;
    let output = MFCreateMediaType()?;
    output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    // NV12 stores the luminance plane first, so colour conversion is unnecessary.
    output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
    reader.SetCurrentMediaType(id, None, &output)?;
    let mut frames = vec![];
    let mut origin = None;
    let mut limited = false;
    for _ in 0..1200 {
        let (mut flags, mut time, mut sample) = (0, 0, None);
        reader.ReadSample(
            id,
            0,
            None,
            Some(&mut flags),
            Some(&mut time),
            Some(&mut sample),
        )?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        let Some(sample) = sample else { continue };
        let tick = (time - *origin.get_or_insert(time)) * 24 / 10_000_000;
        if tick >= 240 {
            limited = true;
            break;
        }
        if tick < frames.len() as i64 {
            continue;
        }
        let format = reader.GetCurrentMediaType(id)?;
        let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (w, h) = ((size >> 32) as u32, size as u32);
        let stride = format.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w);
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0;
        buffer.Lock(&mut ptr, None, Some(&mut len))?;
        if w == 0 || h == 0 || stride < w || stride as u64 * h as u64 > len as u64 || ptr.is_null()
        {
            buffer.Unlock()?;
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        let bytes = std::slice::from_raw_parts(ptr, len as usize);
        // Sample luma directly from the locked decoder surface. Avoid allocating
        // a full-resolution intermediate image for each video frame.
        let step = w.max(h).div_ceil(512);
        let gray = GrayImage::from_fn(w.div_ceil(step), h.div_ceil(step), |x, y| {
            let mut sum = 0u32;
            for dy in [step / 4, step * 3 / 4] {
                for dx in [step / 4, step * 3 / 4] {
                    let row = (y * step + dy).min(h - 1);
                    let col = (x * step + dx).min(w - 1);
                    sum += bytes[(row * stride + col) as usize] as u32;
                }
            }
            image::Luma([(((sum / 4).saturating_sub(16) * 255 / 219).min(255)) as u8])
        });
        buffer.Unlock()?;
        let frame = image::DynamicImage::from(gray).into_luma_alpha8();
        while frames.len() < tick as usize {
            frames.push(frames.last().unwrap_or(&frame).clone());
        }
        frames.push(frame);
    }
    if frames.is_empty() {
        return Err(windows::Win32::Foundation::E_FAIL.into());
    }
    Ok(Media {
        frames,
        fps: 24,
        limited,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn gif_cycle() {
        let mut bytes = vec![];
        {
            let mut gif = image::codecs::gif::GifEncoder::new(&mut bytes);
            for color in [0, 255] {
                let pixels =
                    image::RgbaImage::from_pixel(128, 64, image::Rgba([color, color, color, 255]));
                gif.encode_frame(image::Frame::from_parts(
                    pixels,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
            }
        }
        let path = std::env::temp_dir().join(format!("studio-{}.gif", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let data = super::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.frames.len(), 2);
        assert_eq!(data.fps, 10);
        assert_ne!(data.frames[0], data.frames[1]);
    }
    #[test]
    #[ignore = "Set STUDIO_TEST_VIDEO to a local video fixture"]
    fn local_video() {
        let path = std::env::var_os("STUDIO_TEST_VIDEO").expect("Missing video fixture");
        let data = super::load(std::path::Path::new(&path)).unwrap();
        assert!(data.frames.len() > 1 && data.frames.len() <= 240);
    }
}
