//! Windows notification-area icon and menu.

use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, AtomicPtr, Ordering},
        Mutex,
    },
};
use crate::{app_icons::tray_ico, config::AppIcon};
use windows::{
    core::{w, Error, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, SetLastError, ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
            RPC_E_CHANGED_MODE, WPARAM,
        },
        System::{
            Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Shell::{
                ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP,
                NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{
                AppendMenuW, ChangeWindowMessageFilterEx, CreateIconFromResourceEx, CreatePopupMenu,
                CreateWindowExW, LR_DEFAULTCOLOR,
                DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
                GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, KillTimer,
                LoadImageW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
                RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
                TrackPopupMenu, TranslateMessage, UnregisterClassW, GWLP_USERDATA, HICON,
                IDI_APPLICATION, IDNO, IDYES, IMAGE_ICON, LR_SHARED, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION,
                MB_SETFOREGROUND, MB_YESNO, MB_YESNOCANCEL, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW,
                SM_CXSMICON, SM_CYSMICON, SW_SHOWNORMAL, TPM_NONOTIFY, TPM_RETURNCMD,
                TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL,
                WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
            },
        },
    },
};

const WINDOW_CLASS: PCWSTR = w!("TapamoriTrayWindow");
const TITLE: PCWSTR = w!("Tapamori");
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_EVENT: u32 = WM_APP + 2;
const WM_SET_ICON: u32 = WM_APP + 3;
const WM_SET_UPDATING: u32 = WM_APP + 4;
const ICON_RETRY_TIMER: usize = 1;
const ICON_RETRY_INTERVAL_MS: u32 = 2_000;

/// The running tray window, for `request_quit` from other threads.
static WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
/// The version being downloaded; the handler reads it so no pointer crosses `PostMessageW`.
static UPDATING: Mutex<Option<String>> = Mutex::new(None);

/// Quits through the tray's own Quit path (icon removed, pairing flushed), now or as soon as the tray
/// loop is free again: a modal loop (menu, message box) swallows the wake-up but not the flag.
pub fn request_quit() {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
    let hwnd = WINDOW.load(Ordering::SeqCst);
    if !hwnd.is_null() {
        let _ = unsafe { PostMessageW(Some(HWND(hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

/// Swaps the tray icon from any thread; a no-op before the tray window exists (`run` takes the start icon).
pub fn set_icon(icon: AppIcon) {
    let hwnd = WINDOW.load(Ordering::SeqCst);
    let index = AppIcon::ALL.iter().position(|&i| i == icon).unwrap_or(0);
    if !hwnd.is_null() {
        let _ = unsafe { PostMessageW(Some(HWND(hwnd)), WM_SET_ICON, WPARAM(index), LPARAM(0)) };
    }
}

/// Tells the user, from any thread, that an update is downloading (`None` restores the normal tooltip).
pub fn set_updating(version: Option<&str>) {
    *UPDATING.lock().unwrap_or_else(|e| e.into_inner()) = version.map(str::to_owned);
    let hwnd = WINDOW.load(Ordering::SeqCst);
    if !hwnd.is_null() {
        let _ = unsafe { PostMessageW(Some(HWND(hwnd)), WM_SET_UPDATING, WPARAM(0), LPARAM(0)) };
    }
}

/// The tooltip and, while updating, the balloon `(title, text)`.
fn updating_texts(base_tip: &str, version: Option<&str>) -> (String, Option<(String, String)>) {
    match version {
        Some(v) => (
            format!("Tapamori – downloading v{v}…"),
            Some((
                "Updating Tapamori".into(),
                format!("Downloading v{v}. Tapamori restarts when it is ready."),
            )),
        ),
        None => (base_tip.into(), None),
    }
}

/// Truncating UTF-16 copy that leaves room for the terminating NUL.
fn copy_wide(dst: &mut [u16], s: &str) {
    let mut offset = 0;
    for character in s.chars() {
        let end = offset + character.len_utf16();
        if end >= dst.len() {
            break;
        }
        character.encode_utf16(&mut dst[offset..end]);
        offset = end;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    ShowConnect = 1,
    NewCode,
    EditButtons,
    EditToml,
    OpenLog,
    ToggleAutostart,
    CheckUpdates,
    Quit,
    OpenApp,
}

const MENU: [(Command, PCWSTR); 9] = [
    (Command::OpenApp, w!("Open Tapamori")),
    (Command::ShowConnect, w!("Show address / QR code")),
    (Command::NewCode, w!("New pairing code…")),
    (Command::EditButtons, w!("Edit buttons")),
    (Command::EditToml, w!("Edit tapamori.toml")),
    (Command::OpenLog, w!("Open log")),
    (Command::ToggleAutostart, w!("Start with Windows")),
    (Command::CheckUpdates, w!("Check for updates…")),
    (Command::Quit, w!("Quit")),
];

fn separator_before(c: Command) -> bool {
    matches!(c, Command::ToggleAutostart | Command::CheckUpdates)
}

impl Command {
    fn id(self) -> u32 {
        self as u32
    }

    fn from_id(id: u32) -> Option<Self> {
        MENU.iter()
            .map(|&(command, _)| command)
            .find(|command| command.id() == id)
    }
}

pub fn run(
    tooltip: &str,
    start_icon: AppIcon,
    autostart_checked: &dyn Fn() -> bool,
    on_command: &mut dyn FnMut(Command),
) -> Result<(), String> {
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map_err(|error| format!("could not get Tapamori's module handle: {error}"))?;
    let instance = HINSTANCE(module.0);
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if taskbar_created == 0 {
        return Err(last_error("register TaskbarCreated"));
    }
    let small_icon = match SmallIcon::from_ico(tray_ico(start_icon)) {
        Ok(icon) => icon,
        Err(error) => {
            logln!("[tray] {error}");
            SmallIcon::load(instance)?
        }
    };

    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: WINDOW_CLASS,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(last_error("register the tray window class"));
    }

    // A hidden top-level window receives Explorer's TaskbarCreated broadcast.
    let window = unsafe {
        CreateWindowExW(
            Default::default(),
            WINDOW_CLASS,
            TITLE,
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    };
    let hwnd = match window {
        Ok(hwnd) => hwnd,
        Err(error) => {
            let _ = unsafe { UnregisterClassW(WINDOW_CLASS, Some(instance)) };
            return Err(format!("could not create the tray window: {error}"));
        }
    };
    // Let Explorer's TaskbarCreated broadcast reach the window even when Tapamori is elevated.
    let _ = unsafe { ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None) };

    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        ..Default::default()
    };
    copy_wide(&mut icon.szTip, tooltip);

    let state = TrayState {
        instance,
        taskbar_created,
        icon,
        tip: tooltip.to_owned(),
        small_icon: RefCell::new(small_icon),
        icon_state: Cell::new(IconState::Pending),
        autostart_checked,
        on_command: RefCell::new(on_command),
    };
    // The pointer is used only on this window's thread and cleared before state is dropped.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let previous =
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &state as *const TrayState<'_> as isize);
        if previous == 0 && GetLastError() != ERROR_SUCCESS {
            return Err(last_error("set tray window data"));
        }
    }
    state.try_add_icon(false);
    WINDOW.store(hwnd.0, Ordering::SeqCst);
    state.message_loop()
}

struct SmallIcon {
    handle: HICON,
    owned: bool,
}

impl SmallIcon {
    fn load(instance: HINSTANCE) -> Result<Self, String> {
        unsafe {
            let width = GetSystemMetrics(SM_CXSMICON);
            let height = GetSystemMetrics(SM_CYSMICON);
            // winresource 0.1.34's set_icon() embeds the application icon as resource ID 1.
            if let Ok(handle) = LoadImageW(
                Some(instance),
                PCWSTR(1 as _),
                IMAGE_ICON,
                width,
                height,
                Default::default(),
            ) {
                return Ok(Self {
                    handle: HICON(handle.0),
                    owned: true,
                });
            }
            let handle = LoadImageW(None, IDI_APPLICATION, IMAGE_ICON, width, height, LR_SHARED)
                .map_err(|error| format!("could not load a tray icon: {error}"))?;
            Ok(Self {
                handle: HICON(handle.0),
                owned: false,
            })
        }
    }

    /// The small-icon-sized entry of a file-format ICO (our embedded tray ICOs).
    fn from_ico(bytes: &[u8]) -> Result<Self, String> {
        unsafe {
            let width = GetSystemMetrics(SM_CXSMICON);
            let height = GetSystemMetrics(SM_CYSMICON);
            let (_, image) = ico_entry(bytes, width.max(1) as u32)
                .ok_or_else(|| format!("no usable entry for a {width}x{height} tray icon"))?;
            let handle = CreateIconFromResourceEx(image, true, 0x0003_0000, width, height, LR_DEFAULTCOLOR)
                .map_err(|error| format!("could not make the tray icon: {error}"))?;
            Ok(Self { handle, owned: true })
        }
    }
}

/// The `(width, image bytes)` entry of a file-format ICO for a `size` px icon: the exact width,
/// else the smallest wider one, else the largest. (`LookupIconIdFromDirectoryEx` wants the resource format.)
fn ico_entry(ico: &[u8], size: u32) -> Option<(u32, &[u8])> {
    let count = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?) as usize;
    let entries = (0..count).filter_map(|i| {
        let entry = ico.get(6 + i * 16..6 + i * 16 + 16)?;
        let width = if entry[0] == 0 { 256 } else { entry[0] as u32 };
        let le32 = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
        let (len, start) = (le32(8), le32(12));
        Some((width, ico.get(start..start.checked_add(len)?)?))
    });
    let (wider, smaller): (Vec<_>, Vec<_>) = entries.partition(|&(width, _)| width >= size);
    wider.into_iter().min_by_key(|&(width, _)| width)
        .or_else(|| smaller.into_iter().max_by_key(|&(width, _)| width))
}

impl Drop for SmallIcon {
    fn drop(&mut self) {
        if self.owned {
            let _ = unsafe { DestroyIcon(self.handle) };
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum IconState {
    Pending,
    Adding,
    Added,
    Stopped,
}

impl IconState {
    fn needs_add(self, taskbar_created: bool) -> bool {
        match self {
            Self::Pending => true,
            Self::Added => taskbar_created,
            Self::Adding | Self::Stopped => false,
        }
    }
}

struct TrayState<'a> {
    instance: HINSTANCE,
    taskbar_created: u32,
    /// Template without `hIcon`; `data()` adds the current handle for each call.
    icon: NOTIFYICONDATAW,
    /// The start tooltip, restored when an update ends.
    tip: String,
    /// Never borrowed across a Win32 call: Shell_NotifyIconW can re-enter the window proc.
    small_icon: RefCell<SmallIcon>,
    icon_state: Cell<IconState>,
    autostart_checked: &'a dyn Fn() -> bool,
    on_command: RefCell<&'a mut dyn FnMut(Command)>,
}

impl TrayState<'_> {
    fn message_loop(&self) -> Result<(), String> {
        let mut message = MSG::default();
        loop {
            // Checked before every wait, so a request made before the loop or during a modal loop still quits.
            if QUIT_REQUESTED.load(Ordering::SeqCst) {
                self.remove_icon();
                (self.on_command.borrow_mut())(Command::Quit);
                return Ok(());
            }
            match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
                -1 => return Err(last_error("read a tray window message")),
                0 => return Ok(()),
                _ => {}
            }
            if message.hwnd != self.icon.hWnd || message.message != WM_TRAY_EVENT {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                continue;
            }
            if self.icon_state.get() == IconState::Stopped {
                continue;
            }

            let command = match message.lParam.0 as u32 {
                WM_LBUTTONUP => Some(Command::OpenApp),
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    popup_menu(self.icon.hWnd, (self.autostart_checked)())
                }
                WM_CLOSE => Some(Command::Quit),
                _ => None,
            };
            if let Some(command) = command {
                if command == Command::Quit {
                    self.remove_icon();
                }
                (self.on_command.borrow_mut())(command);
                if command == Command::Quit {
                    unsafe { PostQuitMessage(0) };
                }
            }
        }
    }

    fn try_add_icon(&self, taskbar_created: bool) {
        if !self.icon_state.get().needs_add(taskbar_created) {
            return;
        }
        // Shell_NotifyIconW can dispatch a nested TaskbarCreated during the attempt.
        self.icon_state.set(IconState::Adding);
        let hwnd = Some(self.icon.hWnd);
        if unsafe { Shell_NotifyIconW(NIM_ADD, &self.data()) }.as_bool() {
            self.icon_state.set(IconState::Added);
            let _ = unsafe { KillTimer(hwnd, ICON_RETRY_TIMER) };
        } else {
            self.icon_state.set(IconState::Pending);
            unsafe { SetTimer(hwnd, ICON_RETRY_TIMER, ICON_RETRY_INTERVAL_MS, None) };
        }
    }

    /// Also carries the downloading tooltip, so an icon change or an Explorer restart keeps it.
    fn data(&self) -> NOTIFYICONDATAW {
        let version = UPDATING.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut data = NOTIFYICONDATAW {
            hIcon: self.small_icon.borrow().handle,
            szTip: [0; 128],
            ..self.icon
        };
        copy_wide(&mut data.szTip, &updating_texts(&self.tip, version.as_deref()).0);
        data
    }

    /// On error the old icon stays.
    fn swap_icon(&self, icon: AppIcon) {
        let new = match SmallIcon::from_ico(tray_ico(icon)) {
            Ok(new) => new,
            Err(error) => return logln!("[tray] {error}"),
        };
        // The old handle stays alive until the shell has the new one.
        let _old = self.small_icon.replace(new);
        if self.icon_state.get() == IconState::Added
            && !unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data()) }.as_bool()
        {
            logln!("[tray] could not change the tray icon");
        }
    }

    fn show_updating(&self) {
        if self.icon_state.get() != IconState::Added {
            return;
        }
        let version = UPDATING.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (_, balloon) = updating_texts(&self.tip, version.as_deref());
        let mut data = self.data();
        if let Some((title, text)) = balloon {
            data.uFlags |= NIF_INFO;
            copy_wide(&mut data.szInfoTitle, &title);
            copy_wide(&mut data.szInfo, &text);
            data.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
        }
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            logln!("[tray] could not update the tray tooltip");
        }
    }

    fn remove_icon(&self) {
        let previous = self.icon_state.replace(IconState::Stopped);
        if previous == IconState::Stopped {
            return;
        }
        let _ = unsafe { KillTimer(Some(self.icon.hWnd), ICON_RETRY_TIMER) };
        if previous == IconState::Added {
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.icon) };
        }
    }
}

impl Drop for TrayState<'_> {
    fn drop(&mut self) {
        WINDOW.store(null_mut(), Ordering::SeqCst);
        unsafe { SetWindowLongPtrW(self.icon.hWnd, GWLP_USERDATA, 0) };
        self.remove_icon();
        let _ = unsafe { DestroyWindow(self.icon.hWnd) };
        let _ = unsafe { UnregisterClassW(WINDOW_CLASS, Some(self.instance)) };
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TrayState<'_>;
    if let Some(state) = unsafe { state.as_ref() } {
        let taskbar_created = message == state.taskbar_created;
        if taskbar_created || (message == WM_TIMER && wparam.0 == ICON_RETRY_TIMER) {
            state.try_add_icon(taskbar_created);
            return LRESULT(0);
        }
        if message == WM_SET_UPDATING {
            state.show_updating();
            return LRESULT(0);
        }
        if message == WM_SET_ICON {
            if let Some(&icon) = AppIcon::ALL.get(wparam.0) {
                state.swap_icon(icon);
            }
            return LRESULT(0);
        }

        // Run Rust callbacks in the outer loop, outside the Win32 window procedure.
        let event = match message {
            WM_TRAY_CALLBACK => Some(lparam),
            WM_CONTEXTMENU | WM_CLOSE => Some(LPARAM(message as isize)),
            _ => None,
        };
        if let Some(event) = event {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_TRAY_EVENT, WPARAM(0), event) };
            return LRESULT(0);
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn popup_menu(hwnd: HWND, autostart_checked: bool) -> Option<Command> {
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    let selection: windows::core::Result<_> = (|| unsafe {
        for (command, label) in MENU {
            if separator_before(command) {
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
            }
            let mut flags = MF_STRING;
            if command == Command::ToggleAutostart && autostart_checked {
                flags |= MF_CHECKED;
            }
            AppendMenuW(menu, flags, command.id() as usize, label)?;
        }

        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor)?;
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            cursor.x,
            cursor.y,
            None,
            hwnd,
            None,
        );
        // Windows expects a posted message after a notification-area menu closes.
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        Ok(Command::from_id(id.0 as u32))
    })();
    let _ = unsafe { DestroyMenu(menu) };
    selection.ok().flatten()
}

pub fn confirm(text: &str) -> bool {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            TITLE,
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        ) == IDYES
    }
}

/// Yes/No/Cancel: Some(true) for Yes, Some(false) for No, None for Cancel.
pub fn confirm_cancel(text: &str) -> Option<bool> {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let answer = unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            TITLE,
            MB_YESNOCANCEL | MB_ICONQUESTION | MB_SETFOREGROUND,
        )
    };
    match answer {
        IDYES => Some(true),
        IDNO => Some(false),
        _ => None,
    }
}

pub fn error_box(text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            TITLE,
            MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
}

pub fn info_box(text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            TITLE,
            MB_ICONINFORMATION | MB_SETFOREGROUND,
        )
    };
}

pub fn open(target: &str) -> bool {
    shell_open(target, None)
}

/// Opens `program` with `arg` as one quoted argument.
pub fn open_with(program: &str, arg: &str) -> bool {
    shell_open(program, Some(&format!("\"{arg}\"")))
}

fn shell_open(file: &str, parameters: Option<&str>) -> bool {
    if file.contains('\0') || parameters.is_some_and(|p| p.contains('\0')) {
        return false;
    }
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let file = wide(file);
    let parameters = parameters.map(wide);
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com.is_err() && com != RPC_E_CHANGED_MODE {
        return false;
    }
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            parameters
                .as_ref()
                .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    result.0 as isize > 32
}

fn last_error(action: &str) -> String {
    format!("could not {action}: {}", Error::from_thread())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updating_texts_rules() {
        let base = "Tapamori – http://x";
        assert_eq!(
            updating_texts(base, Some("0.25.0")),
            (
                "Tapamori – downloading v0.25.0…".into(),
                Some((
                    "Updating Tapamori".into(),
                    "Downloading v0.25.0. Tapamori restarts when it is ready.".into()
                ))
            )
        );
        assert_eq!(updating_texts(base, None), (base.into(), None));
    }

    #[test]
    fn icon_registration_retries_until_added_or_stopped() {
        assert!(IconState::Pending.needs_add(false));
        assert!(IconState::Pending.needs_add(true));
        assert!(!IconState::Adding.needs_add(false));
        assert!(!IconState::Adding.needs_add(true));
        assert!(!IconState::Added.needs_add(false));
        assert!(IconState::Added.needs_add(true));
        assert!(!IconState::Stopped.needs_add(false));
        assert!(!IconState::Stopped.needs_add(true));
    }

    #[test]
    fn command_ids_round_trip() {
        for command in [
            Command::OpenApp,
            Command::ShowConnect,
            Command::NewCode,
            Command::EditButtons,
            Command::EditToml,
            Command::OpenLog,
            Command::ToggleAutostart,
            Command::CheckUpdates,
            Command::Quit,
        ] {
            assert_eq!(Command::from_id(command.id()), Some(command));
        }
        assert_eq!(Command::from_id(0), None);
        assert_eq!(Command::from_id(99), None);
    }

    #[test]
    fn menu_starts_with_open_tapamori() {
        let (command, label) = MENU[0];
        assert_eq!(command, Command::OpenApp);
        assert_eq!(unsafe { label.to_string() }.unwrap(), "Open Tapamori");
        assert!(!separator_before(command));
    }

    #[test]
    fn menu_lists_edit_toml_after_edit_buttons() {
        let position = |wanted| MENU.iter().position(|&(command, _)| command == wanted).unwrap();
        assert_eq!(position(Command::EditToml), position(Command::EditButtons) + 1);
        assert_eq!(MENU.len(), 9);
    }

    #[test]
    fn menu_puts_check_for_updates_right_before_quit() {
        let position = |wanted| MENU.iter().position(|&(command, _)| command == wanted).unwrap();
        assert_eq!(position(Command::CheckUpdates), position(Command::Quit) - 1);
        assert_eq!(MENU.len(), 9);
        let label = MENU[position(Command::CheckUpdates)].1;
        assert_eq!(unsafe { label.to_string() }.unwrap(), "Check for updates…");
    }

    #[test]
    fn every_tray_ico_makes_an_icon() {
        for icon in AppIcon::ALL {
            let small = SmallIcon::from_ico(tray_ico(icon)).unwrap();
            assert!(!small.handle.is_invalid(), "{}", icon.as_str());
        }
    }

    #[test]
    fn ico_entry_picks_exact_then_next_wider_then_largest() {
        for icon in AppIcon::ALL {
            let ico = tray_ico(icon);
            for size in [16, 20, 24, 32, 40, 48] {
                let (width, image) = ico_entry(ico, size).unwrap();
                assert_eq!(width, size, "{} {size}", icon.as_str());
                assert_eq!(&image[..8], b"\x89PNG\r\n\x1a\n", "{} {size}", icon.as_str());
            }
            assert_eq!(ico_entry(ico, 18).unwrap().0, 20, "{}", icon.as_str());
            assert_eq!(ico_entry(ico, 64).unwrap().0, 48, "{}", icon.as_str());
        }
    }

    #[test]
    fn separators_before_autostart_and_updates() {
        assert!(separator_before(Command::ToggleAutostart));
        assert!(separator_before(Command::CheckUpdates));
        assert!(!separator_before(Command::Quit));
        assert!(!separator_before(Command::OpenLog));
    }
}
