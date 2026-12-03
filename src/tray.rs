//! Windows notification-area icon and menu.

use std::{
    cell::{Cell, RefCell},
    mem::size_of,
};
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
                ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
                NIM_DELETE, NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
                DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW,
                LoadIconW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
                RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu,
                TranslateMessage, UnregisterClassW, GWLP_USERDATA, IDI_APPLICATION, IDYES,
                MB_ICONERROR, MB_ICONQUESTION, MB_YESNO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG,
                SW_SHOWNORMAL, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE,
                WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
            },
        },
    },
};

const WINDOW_CLASS: PCWSTR = w!("TapamoriTrayWindow");
const TITLE: PCWSTR = w!("Tapamori");
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_EVENT: u32 = WM_APP + 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    ShowConnect = 1,
    NewCode,
    EditButtons,
    OpenLog,
    ToggleAutostart,
    Quit,
}

const MENU: [(Command, PCWSTR); 6] = [
    (Command::ShowConnect, w!("Show address / QR code")),
    (Command::NewCode, w!("New pairing code…")),
    (Command::EditButtons, w!("Edit buttons")),
    (Command::OpenLog, w!("Open log")),
    (Command::ToggleAutostart, w!("Start with Windows")),
    (Command::Quit, w!("Quit")),
];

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

#[allow(dead_code)]
pub fn run(
    tooltip: &str,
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
    let icon_handle = unsafe {
        LoadIconW(Some(instance), PCWSTR(1 as _)).or_else(|_| LoadIconW(None, IDI_APPLICATION))
    }
    .map_err(|error| format!("could not load a tray icon: {error}"))?;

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

    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon_handle,
        ..Default::default()
    };
    let mut offset = 0;
    for character in tooltip.chars() {
        let end = offset + character.len_utf16();
        if end >= icon.szTip.len() {
            break;
        }
        character.encode_utf16(&mut icon.szTip[offset..end]);
        offset = end;
    }

    let state = TrayState {
        instance,
        taskbar_created,
        icon,
        icon_added: Cell::new(false),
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
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &state.icon) }.as_bool() {
        return Err("could not add the Tapamori tray icon".into());
    }
    state.icon_added.set(true);
    state.message_loop()
}

struct TrayState<'a> {
    instance: HINSTANCE,
    taskbar_created: u32,
    icon: NOTIFYICONDATAW,
    icon_added: Cell<bool>,
    autostart_checked: &'a dyn Fn() -> bool,
    on_command: RefCell<&'a mut dyn FnMut(Command)>,
}

impl TrayState<'_> {
    fn message_loop(&self) -> Result<(), String> {
        let mut message = MSG::default();
        loop {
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
            if !self.icon_added.get() {
                continue;
            }

            let command = match message.lParam.0 as u32 {
                WM_LBUTTONUP => Some(Command::ShowConnect),
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    popup_menu(self.icon.hWnd, (self.autostart_checked)())?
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

    fn remove_icon(&self) {
        if self.icon_added.replace(false) {
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.icon) };
        }
    }
}

impl Drop for TrayState<'_> {
    fn drop(&mut self) {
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
        if message == state.taskbar_created && state.icon_added.get() {
            let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &state.icon) };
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

fn popup_menu(hwnd: HWND, autostart_checked: bool) -> Result<Option<Command>, String> {
    let menu = unsafe { CreatePopupMenu() }
        .map_err(|error| format!("could not create the tray menu: {error}"))?;
    let selection = (|| unsafe {
        for (command, label) in MENU {
            if matches!(command, Command::ToggleAutostart | Command::Quit) {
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
    selection.map_err(|error: Error| format!("could not show the tray menu: {error}"))
}

#[allow(dead_code)]
pub fn confirm(text: &str) -> bool {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            TITLE,
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }
}

#[allow(dead_code)]
pub fn error_box(text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), TITLE, MB_ICONERROR) };
}

#[allow(dead_code)]
pub fn open(target: &str) -> bool {
    if target.contains('\0') {
        return false;
    }
    let target: Vec<u16> = target.encode_utf16().chain([0]).collect();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com.is_err() && com != RPC_E_CHANGED_MODE {
        return false;
    }
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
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
    fn command_ids_round_trip() {
        for command in [
            Command::ShowConnect,
            Command::NewCode,
            Command::EditButtons,
            Command::OpenLog,
            Command::ToggleAutostart,
            Command::Quit,
        ] {
            assert_eq!(Command::from_id(command.id()), Some(command));
        }
        assert_eq!(Command::from_id(0), None);
        assert_eq!(Command::from_id(99), None);
    }
}
