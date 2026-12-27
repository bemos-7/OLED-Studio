#![windows_subsystem = "windows"]
mod desktop;
mod editor;
mod media;
mod panel;
mod session;
use std::{
    env, fs,
    path::PathBuf,
    sync::{Arc, RwLock},
};
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

use std::sync::atomic::{AtomicBool, Ordering};
static ONLINE: AtomicBool = AtomicBool::new(false);

const FRAME: usize = 1024;
const MAX_SIZE: usize = 1 + 240 * FRAME;

struct Clip {
    binary: Vec<u8>,
}

impl Clip {
    fn new(binary: Vec<u8>) -> Option<Self> {
        if !(FRAME + 1..=MAX_SIZE).contains(&binary.len())
            || (binary.len() - 1) % FRAME != 0
            || !(1..=24).contains(&binary[0])
        {
            return None;
        }
        Some(Self { binary })
    }
}

fn directory() -> PathBuf {
    env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("OledStudio")
}

fn load() -> Clip {
    let dir = directory();
    if let Some(clip) = fs::read(dir.join("animation.bin")).ok().and_then(Clip::new) {
        return clip;
    }
    let mut data = vec![1];
    if let Ok(frame) = fs::read(dir.join("saved_logo.dat")) {
        data.extend(frame);
    }
    Clip::new(data).unwrap_or_else(|| Clip::new([&[1u8][..], &[0; FRAME]].concat()).unwrap())
}

type Shared = Arc<RwLock<Arc<Clip>>>;

fn publish(clip: Clip, shared: &Shared) -> std::io::Result<()> {
    let dir = directory();
    let tmp = dir.join("animation.tmp");
    fs::create_dir_all(&dir)?;
    fs::write(&tmp, &clip.binary)?;
    fs::rename(tmp, dir.join("animation.bin"))?;
    *shared.write().unwrap() = Arc::new(clip);
    Ok(())
}

// The ESP initiates a persistent connection so it only needs the PC address.
// Acknowledgements bound the number of frames queued on a slow display.
fn stream(mut socket: TcpStream, shared: &Shared) -> io::Result<()> {
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut hello = [0; 5];
    socket.read_exact(&mut hello)?;
    if &hello != b"OLED1" {
        return Ok(());
    }
    let mut current = None;
    let mut index = 0;
    let mut last = std::time::Instant::now();
    loop {
        let clip = shared.read().unwrap().clone();
        let changed = current.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &clip));
        if changed {
            current = Some(clip.clone());
            index = 0;
        }
        let count = (clip.binary.len() - 1) / FRAME;
        if count == 1 && !changed && last.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(40));
            continue;
        }
        let mut packet = [0u8; FRAME + 2];
        packet[0] = clip.binary[0];
        packet[1] = u8::from(changed);
        let start = 1 + index * FRAME;
        packet[2..].copy_from_slice(&clip.binary[start..start + FRAME]);
        socket.write_all(&packet)?;
        let mut ack = [0];
        socket.read_exact(&mut ack)?;
        if ack != [1] {
            return Ok(());
        }
        ONLINE.store(true, Ordering::Relaxed);
        index = (index + 1) % count;
        last = std::time::Instant::now();
    }
}

fn serve() -> io::Result<(u16, Shared)> {
    let listener = TcpListener::bind("0.0.0.0:8006")?;
    let shared = Arc::new(RwLock::new(Arc::new(load())));
    let device = shared.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let _ = stream(socket, &device);
            ONLINE.store(false, Ordering::Relaxed);
        }
    });
    Ok((8006, shared))
}

fn main() {
    if let Err(error) = desktop::run() {
        desktop::error(&error);
    }
}
#[test]
fn validate_clip() {
    assert!(Clip::new(vec![1; 1024]).is_none());
    assert!(Clip::new(vec![25; 1025]).is_none());
    assert!(Clip::new(vec![24; MAX_SIZE]).is_some());
    assert!(Clip::new(vec![1; MAX_SIZE + FRAME]).is_none());
}

#[test]
fn continuous_stream_switches_at_frame_boundary() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(server.local_addr().unwrap()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (socket, _) = server.accept().unwrap();
    let mut bytes = vec![24; FRAME * 2 + 1];
    bytes[FRAME + 1..].fill(42);
    let shared = Arc::new(RwLock::new(Arc::new(Clip::new(bytes).unwrap())));
    let device = shared.clone();
    let worker = std::thread::spawn(move || stream(socket, &device));
    client.write_all(b"OLED1").unwrap();
    let mut packet = [0; FRAME + 2];
    for (i, pixel) in [24, 42, 24, 7].into_iter().enumerate() {
        client.read_exact(&mut packet).unwrap();
        assert_eq!(packet[1], u8::from(i == 0 || i == 3));
        assert!(packet[2..].iter().all(|&b| b == pixel));
        if i == 2 {
            *shared.write().unwrap() = Arc::new(Clip::new(vec![7; FRAME + 1]).unwrap());
        }
        client.write_all(&[u8::from(i != 3)]).unwrap();
    }
    worker.join().unwrap().unwrap();
}
