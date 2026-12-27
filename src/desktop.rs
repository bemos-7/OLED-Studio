use crate::{
    editor::Editor,
    panel::{self, Action, Area, DISPLAY, HEIGHT, WIDTH},
    Shared,
};
use std::{
    cell::RefCell,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::{
    w,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::Dialogs::*,
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
};

const TRAY: u32 = WM_APP + 1;
const SHOW: u32 = WM_APP + 2;
const CLASS: *const u16 = w!("OLEDStudioNative");

pub struct App {
    pub editor: Editor,
    session_id: Option<u64>,
    pub status: String,
    pub port: u16,
    pub online: bool,
    pub hover: Option<Action>,
    loading: Option<(
        PathBuf,
        std::sync::mpsc::Receiver<Result<crate::media::Media, String>>,
    )>,
    pub fades: Vec<(Action, f32)>,
    pub press: Option<(Action, std::time::Instant)>,
    pub hits: Vec<(Area, Action)>,
    shared: Shared,
    drag: Option<(Action, i32, i32)>,
    restart: u32,
    pub icon: HICON,
}

// Only the window thread owns the editor. Network threads see published clips only.
thread_local! {static STATE: RefCell<Option<App>> = const {RefCell::new(None)};}
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    STATE.with(|cell| f(cell.borrow_mut().as_mut().unwrap()))
}

impl App {
    // The initial demo and frames recovered from v0.1.0 have no draft yet.
    fn edited(&mut self) {
        if self.session_id.is_some() {
            self.save_view();
            return;
        }
        match crate::session::save(&crate::directory(), &self.editor) {
            Ok(id) => self.session_id = Some(id),
            Err(err) => self.status = format!("Ошибка автосохранения: {err}"),
        }
    }

    fn save_view(&mut self) {
        if let Some(id) = self.session_id {
            if let Err(err) = crate::session::save_view(&crate::directory(), id, &self.editor) {
                self.status = format!("Ошибка автосохранения: {err}");
            }
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<Action> {
        self.hits
            .iter()
            .find(|(area, _)| area.contains(x, y))
            .map(|(_, a)| *a)
    }
    fn adjust(&mut self, action: Action, x: i32, y: i32) {
        use Action::*;
        let e = &mut self.editor;
        if action == Move {
            if let Some((_, a, b)) = self.drag {
                e.offset.0 += (x - a) as f32 / 5.;
                e.offset.1 += (y - b) as f32 / 5.;
            }
        } else {
            let Some((area, _)) = self.hits.iter().find(|(_, a)| *a == action) else {
                return;
            };
            let t = Area(area.0 + 6, area.1, area.2 - 12, area.3).fraction(x);
            match action {
                Zoom => e.zoom = 25 + (475. * t).round() as i32,
                Threshold => e.threshold = (255. * t).round() as i32,
                Speed => e.fps = 1 + (23. * t).round() as i32,
                Start | End => {
                    let pos = (t * (e.source.len() - 1) as f32).round() as usize;
                    if action == Start {
                        e.start = pos;
                        e.end = e.end.max(pos);
                    } else {
                        e.end = pos;
                        e.start = e.start.min(pos);
                    }
                    e.index = 0;
                    e.playing = e.start != e.end;
                }
                Frame => {
                    e.playing = false;
                    e.index = (t * (e.frames.len() - 1) as f32).round() as usize;
                }
                _ => return,
            }
        }
        self.drag = Some((action, x, y));
        if !matches!(action, Speed | Frame) {
            e.refresh();
        }
        self.status.clear();
    }

    fn click(&mut self, action: Action, x: i32, y: i32) {
        use Action::*;
        let e = &mut self.editor;
        self.status.clear();
        match action {
            Play => {
                e.playing = e.frames.len() > 1 && !e.playing;
                return;
            }
            Send => {
                self.status = match crate::publish(e.clip(), &self.shared) {
                    Ok(()) if self.online => "Кадры отправляются на дисплей".into(),
                    Ok(()) => "Сохранено для ESP8266".into(),
                    Err(err) => format!("Ошибка сохранения: {err}"),
                };
                return;
            }
            Move | Zoom | Speed | Threshold | Frame => return self.adjust(action, x, y),
            Fit(i) => {
                e.fit = i;
                e.zoom = 100;
                e.offset = (0., 0.);
            }
            Rotate => e.rotation = (e.rotation + 1) % 4,
            Flip(i) => e.flip[i] = !e.flip[i],
            Center => e.offset = (0., 0.),
            Reset => e.reset(),
            Dither(i) => e.mode = i,
            Invert => e.invert = !e.invert,
            White => e.white = !e.white,
            Start | End => return self.adjust(action, x, y),
            Open | Save => return,
        }
        e.refresh();
    }

    fn open(&mut self, path: PathBuf) {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let file = path.clone();
        std::thread::spawn(move || {
            let _ = sender.send(crate::media::load(&file));
        });
        self.loading = Some((path, receiver));
        self.status = "Чтение файла…".into();
    }

    fn finish_open(&mut self) -> bool {
        let Some((_, receiver)) = &self.loading else {
            return true;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(_) => Err("Ошибка декодирования".into()),
        };
        let (path, _) = self.loading.take().unwrap();
        match result {
            Ok(img) => {
                let e = &mut self.editor;
                e.name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                e.source = img.frames;
                e.start = 0;
                e.end = e.source.len() - 1;
                e.index = 0;
                e.playing = e.end > 0;
                e.fps = img.fps;
                e.reset();
                e.refresh();
                self.session_id = match crate::session::save(&crate::directory(), e) {
                    Ok(id) => Some(id),
                    Err(err) => {
                        self.status = format!("Ошибка автосохранения: {err}");
                        return true;
                    }
                };
                self.status = if img.limited {
                    "Загружено начало файла (до 10 с или 240 кадров)".into()
                } else {
                    "".into()
                };
            }
            Err(err) => self.status = format!("Ошибка чтения: {err}"),
        }
        true
    }
}

pub fn error(text: &str) {
    let message: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            w!("OLED Studio"),
            MB_ICONERROR,
        );
    }
}

unsafe fn choose(hwnd: HWND, save: bool) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut dialog: OPENFILENAMEW = zeroed();
    dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = hwnd;
    dialog.lpstrFile = buffer.as_mut_ptr();
    dialog.nMaxFile = buffer.len() as u32;
    dialog.Flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST;
    let ok = if save {
        dialog.Flags |= OFN_OVERWRITEPROMPT;
        dialog.lpstrFilter = w!("PNG\0*.png\0");
        dialog.lpstrDefExt = w!("png");
        GetSaveFileNameW(&mut dialog)
    } else {
        dialog.Flags |= OFN_FILEMUSTEXIST;
        dialog.lpstrFilter = w!("Изображения и видео\0*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif;*.mp4;*.mov;*.avi;*.m4v;*.wmv;*.mkv;*.webm\0");
        GetOpenFileNameW(&mut dialog)
    };
    if ok == 0 {
        return None;
    }
    let len = buffer.iter().position(|&n| n == 0)?;
    Some(std::ffi::OsString::from_wide(&buffer[..len]).into())
}

unsafe fn tray(hwnd: HWND, operation: u32) -> bool {
    let mut info: NOTIFYICONDATAW = zeroed();
    info.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    info.hWnd = hwnd;
    info.uID = 1;
    info.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    info.uCallbackMessage = TRAY;
    info.hIcon = with_app(|app| app.icon);
    for (i, c) in "OLED Studio".encode_utf16().enumerate() {
        info.szTip[i] = c;
    }
    Shell_NotifyIconW(operation, &info) != 0
}

unsafe fn playback(hwnd: HWND) {
    KillTimer(hwnd, 1);
    KillTimer(hwnd, 4);
    if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
        SetTimer(hwnd, 4, 750, None);
        with_app(|app| {
            if app.editor.playing {
                SetTimer(hwnd, 1, 1000 / app.editor.fps as u32, None);
            }
        });
    }
}
unsafe fn show(hwnd: HWND) {
    ShowWindow(hwnd, SW_RESTORE);
    SetForegroundWindow(hwnd);
    playback(hwnd);
}

unsafe fn menu(hwnd: HWND) {
    let popup = CreatePopupMenu();
    AppendMenuW(popup, MF_STRING, 1, w!("Открыть OLED Studio"));
    AppendMenuW(popup, MF_SEPARATOR, 0, null());
    AppendMenuW(popup, MF_STRING, 2, w!("Выход"));
    let mut pt = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let command = TrackPopupMenu(
        popup,
        TPM_RIGHTBUTTON | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    DestroyMenu(popup);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    match command {
        1 => show(hwnd),
        2 => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe fn position(hwnd: HWND, l: LPARAM) -> (i32, i32) {
    let mut r = zeroed();
    GetClientRect(hwnd, &mut r);
    (
        (l as i16 as i32) * WIDTH / r.right.max(1),
        ((l >> 16) as i16 as i32) * HEIGHT / r.bottom.max(1),
    )
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => with_app(|app| panel::paint(hwnd, app)),
        WM_ERASEBKGND => return 1,
        WM_ENDSESSION if w != 0 => with_app(App::save_view),
        WM_CLOSE => {
            with_app(App::save_view);
            // Never strand a hidden window if Explorer lost the tray icon.
            if tray(hwnd, NIM_MODIFY) || tray(hwnd, NIM_ADD) {
                ShowWindow(hwnd, SW_HIDE);
                KillTimer(hwnd, 4);
                KillTimer(hwnd, 2);
                KillTimer(hwnd, 1);
            } else {
                error("Значок трея недоступен. Окно останется открытым.");
            }
        }
        WM_DESTROY => {
            with_app(App::save_view);
            KillTimer(hwnd, 1);
            tray(hwnd, NIM_DELETE);
            PostQuitMessage(0);
        }
        TRAY => match l as u32 {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => show(hwnd),
            WM_RBUTTONUP => menu(hwnd),
            _ => {}
        },
        SHOW => show(hwnd),
        WM_SIZE => {
            playback(hwnd);
            InvalidateRect(hwnd, null(), 0);
        }
        WM_TIMER if w == 4 => {
            let online = crate::ONLINE.load(std::sync::atomic::Ordering::Relaxed);
            if with_app(|app| std::mem::replace(&mut app.online, online) != online) {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_TIMER if w == 3 => {
            if with_app(App::finish_open) {
                KillTimer(hwnd, 3);
                playback(hwnd);
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_TIMER if w == 2 => {
            let more = with_app(|app| {
                let mut active = false;
                for (id, value) in &mut app.fades {
                    let target = if Some(*id) == app.hover { 1. } else { 0. };
                    *value += (target - *value) * 0.34;
                    if (*value - target).abs() < 0.02 {
                        *value = target;
                    } else {
                        active = true;
                    }
                }
                app.fades.retain(|(_, value)| *value > 0.);
                if app
                    .press
                    .is_some_and(|(_, start)| start.elapsed().as_millis() >= 190)
                {
                    app.press = None;
                }
                active || app.press.is_some()
            });
            if !more {
                KillTimer(hwnd, 2);
            }
            InvalidateRect(hwnd, null(), 0);
        }
        0x02a3 => {
            with_app(|app| app.hover = None);
            SetTimer(hwnd, 2, 16, None);
        }
        WM_TIMER if w == 1 => {
            with_app(|app| {
                let e = &mut app.editor;
                if e.playing {
                    e.index = (e.index + 1) % e.frames.len();
                }
            });
            InvalidateRect(hwnd, null(), 0);
        }
        WM_DROPFILES => {
            SetTimer(hwnd, 3, 40, None);
            let drop = w as HDROP;
            let mut buffer = vec![0; 32768];
            let len = DragQueryFileW(drop, 0, buffer.as_mut_ptr(), buffer.len() as u32);
            DragFinish(drop);
            if len > 0 && len < buffer.len() as u32 {
                with_app(|app| {
                    app.open(std::ffi::OsString::from_wide(&buffer[..len as usize]).into())
                });
                playback(hwnd);
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT {
                x: l as i16 as i32,
                y: (l >> 16) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut pt);
            let (x, y) = position(hwnd, ((pt.y as u16 as isize) << 16) | pt.x as u16 as isize);
            if DISPLAY.contains(x, y) {
                with_app(|app| {
                    let e = &mut app.editor;
                    let old = e.zoom;
                    e.zoom = (old + if (w >> 16) as i16 > 0 { 10 } else { -10 }).clamp(25, 500);
                    let k = 1. - e.zoom as f32 / old as f32;
                    e.offset.0 += ((x - DISPLAY.0) as f32 / 5. - 64. - e.offset.0) * k;
                    e.offset.1 += ((y - DISPLAY.1) as f32 / 5. - 32. - e.offset.1) * k;
                    e.refresh();
                    app.status.clear();
                    app.edited();
                });
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = position(hwnd, l);
            if let Some(action) = with_app(|app| app.hit(x, y)) {
                with_app(|app| app.press = Some((action, std::time::Instant::now())));
                SetTimer(hwnd, 2, 16, None);
                if matches!(action, Action::Open | Action::Save) {
                    let save = action == Action::Save;
                    if let Some(path) = choose(hwnd, save) {
                        with_app(|app| {
                            if save {
                                app.status = match app
                                    .editor
                                    .preview()
                                    .save_with_format(path, image::ImageFormat::Png)
                                {
                                    Ok(()) => "Кадр сохранён".into(),
                                    Err(e) => e.to_string(),
                                };
                            } else {
                                SetTimer(hwnd, 3, 40, None);
                                app.open(path)
                            }
                        });
                    }
                } else {
                    with_app(|app| {
                        app.click(action, x, y);
                        if app.drag.is_none() && action != Action::Send {
                            app.edited();
                        }
                    });
                    if with_app(|app| app.drag.is_some()) {
                        SetCapture(hwnd);
                    }
                }
                playback(hwnd);
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = position(hwnd, l);
            let (hover, changed) = with_app(|app| {
                let hit = app.hit(x, y);
                let changed = hit != app.hover || app.drag.is_some();
                if hit != app.hover {
                    if let Some(id) = hit {
                        if !app.fades.iter().any(|(a, _)| *a == id) {
                            app.fades.push((id, 0.));
                        }
                    }
                    app.hover = hit;
                }
                if let Some((action, _, _)) = app.drag {
                    app.adjust(action, x, y);
                }
                (hit, changed)
            });
            if hover.is_some() {
                SetCursor(LoadCursorW(
                    null_mut(),
                    if hover == Some(Action::Move) {
                        IDC_SIZEALL
                    } else {
                        IDC_HAND
                    },
                ));
            }
            if changed && with_app(|app| app.drag.is_none()) {
                SetTimer(hwnd, 2, 16, None);
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
            if changed {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if with_app(|app| {
                let dragged = app.drag.take().is_some();
                if dragged {
                    app.edited();
                }
                dragged
            }) {
                ReleaseCapture();
                playback(hwnd);
            }
        }
        _ if msg >= 0xc000 && with_app(|app| msg == app.restart) => {
            if !tray(hwnd, NIM_ADD) {
                show(hwnd);
            }
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}

pub fn run() -> Result<(), String> {
    unsafe {
        let start_in_tray = std::env::args_os().any(|arg| arg == "--tray");
        let existing = FindWindowW(CLASS, null());
        if !existing.is_null() {
            if !start_in_tray {
                PostMessageW(existing, SHOW, 0, 0);
            }
            return Ok(());
        }
        let (port, shared) = crate::serve().map_err(|e| {
            format!("Не удалось открыть TCP-порт 8006. Закройте старую версию OLED Studio. {e}")
        })?;
        SetProcessDPIAware();
        let module = GetModuleHandleW(null());
        let icon = LoadIconW(module, 1usize as _);
        let (editor, session_id) =
            crate::session::restore(&crate::directory(), &shared.read().unwrap());
        let app = App {
            editor,
            session_id,
            status: "Перетащите фото, GIF или видео в окно".into(),
            port,
            online: false,
            shared,
            icon,
            hits: vec![],
            loading: None,
            hover: None,
            fades: vec![],
            press: None,
            drag: None,
            restart: RegisterWindowMessageW(w!("TaskbarCreated")),
        };
        STATE.with(|state| *state.borrow_mut() = Some(app));
        let class = WNDCLASSW {
            lpfnWndProc: Some(window),
            hInstance: module,
            lpszClassName: CLASS,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut work: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        let scale = ((work.right - work.left - 32) as f32 / WIDTH as f32)
            .min((work.bottom - work.top - 66) as f32 / HEIGHT as f32)
            .min(1.0);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: (WIDTH as f32 * scale) as i32,
            bottom: (HEIGHT as f32 * scale) as i32,
        };
        AdjustWindowRect(&mut rect, style, 0);
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let hwnd = CreateWindowExW(
            0,
            CLASS,
            w!("OLED Studio"),
            style,
            (work.right + work.left - width) / 2,
            (work.bottom + work.top - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let dark = 1i32;
        DwmSetWindowAttribute(hwnd, 20, (&dark as *const i32).cast(), 4);
        DragAcceptFiles(hwnd, 1);
        let tray_ready = tray(hwnd, NIM_ADD);
        if !start_in_tray || !tray_ready {
            ShowWindow(hwnd, SW_SHOW);
        }
        let mut msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}
