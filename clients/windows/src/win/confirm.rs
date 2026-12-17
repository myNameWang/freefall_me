//! Consent belongs to the person at the desktop. A missing window, a changed
//! target, an expired timer or any response other than Yes means no.
use std::cell::Cell;
use std::time::{Duration, Instant};

use freefall_client_core::privacy::TargetBinding;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EndDialog, EnumThreadWindows, GetClassNameW, GetWindowTextW, IDNO, IDYES, KillTimer, MB_DEFBUTTON2, MB_ICONWARNING,
    MB_SETFOREGROUND, MB_TOPMOST, MB_YESNOCANCEL, MessageBoxW, SetTimer,
};
use windows::core::{BOOL, HSTRING};

use super::{input, probe};

thread_local! {
    static TIMER: Cell<usize> = const { Cell::new(0) };
}

// The timer runs in the modal loop. Scan only this worker's windows, so the
// deadline still applies after the user switches to another application.
unsafe extern "system" fn expire(_: HWND, _: u32, id: usize, _: u32) {
    if TIMER.get() != id || id == 0 {
        return;
    }
    // SAFETY: the callback borrows no state and enumerates this thread only.
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(close_prompt), LPARAM(0));
    }
}

const TITLE: &str = "Freefall · 确认单次操作";

unsafe extern "system" fn close_prompt(hwnd: HWND, _: LPARAM) -> BOOL {
    let mut title = [0_u16; 64];
    let mut class = [0_u16; 32];
    // SAFETY: both buffers are local. EndDialog only targets our dialog,
    // identified by the worker thread, standard dialog class and exact title.
    unsafe {
        let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
        let m = GetWindowTextW(hwnd, &mut title).max(0) as usize;
        if class[..n].iter().copied().eq("#32770".encode_utf16()) && title[..m].iter().copied().eq(TITLE.encode_utf16())
        {
            let _ = EndDialog(hwnd, IDNO.0 as isize);
            return BOOL(0);
        }
    }
    BOOL(1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Control(isize),
    Horizon(super::horizon::Surface, isize),
}

fn destination(target: TargetBinding, horizon: bool) -> Result<Destination, String> {
    if horizon {
        let surface = super::horizon::Surface::bind(target)?;
        surface.check(true)?;
        Ok(Destination::Horizon(surface, surface.keyboard_focus()?))
    } else {
        Ok(Destination::Control(input::focus_window(target)?.0 as isize))
    }
}

pub fn ask(app: &str, target: TargetBinding, summary: &str, timeout: Duration) -> bool {
    show(app, target, summary, timeout, false)
}

pub fn ask_horizon(app: &str, target: TargetBinding, summary: &str, timeout: Duration) -> bool {
    show(app, target, summary, timeout, true)
}

fn show(app: &str, target: TargetBinding, summary: &str, timeout: Duration, horizon: bool) -> bool {
    if app.chars().any(char::is_control) || app.len() > 128 || timeout < Duration::from_millis(100) {
        return false;
    }
    let Ok(before) = destination(target, horizon) else {
        eprintln!("ff-local: no_verified_destination");
        return false;
    };
    let notice = if horizon {
        "Horizon 虚拟桌面  ·  vmware-remotemks\n请核对远端光标位置，系统无法读取虚拟机内的焦点。\n"
    } else {
        ""
    };
    let text = HSTRING::from(format!(
        "{notice}仅允许本次操作？\n应用  {app}    PID  {}\n\n操作内容\n{summary}\n\n请核对目标窗口与操作。默认拒绝，{} 秒内未确认将取消。",
        target.pid,
        timeout.as_secs().max(1)
    ));
    let start = Instant::now();
    // SAFETY: a thread timer has no window owner and is always cancelled on
    // return. Both UTF-16 buffers live for the full synchronous call.
    let answer = unsafe {
        let id = SetTimer(None, 0, timeout.as_millis().min(60_000) as u32, Some(expire));
        if id == 0 {
            return false;
        }
        TIMER.set(id);
        let answer = MessageBoxW(
            None,
            &text,
            &HSTRING::from(TITLE),
            MB_YESNOCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        );
        TIMER.set(0);
        let _ = KillTimer(None, id);
        answer
    };
    let elapsed = start.elapsed();
    eprintln!(
        "ff-local: answered_yes={} elapsed_ms={} expired={}",
        answer == IDYES,
        elapsed.as_millis(),
        elapsed >= timeout
    );
    if answer != IDYES || elapsed >= timeout {
        return false;
    }
    // Dismissing a modal dialog may briefly leave the target's GUI thread
    // without focus. Wait only for the original handle on the same instance.
    let until = timeout.min(elapsed + Duration::from_millis(800));
    loop {
        if probe::start_time(target.pid) != Some(target.start_time) {
            eprintln!("ff-local: instance_changed");
            return false;
        }
        if destination(target, horizon).is_ok_and(|after| before == after) && start.elapsed() < until {
            eprintln!("ff-local: original_local_focus_verified");
            return true;
        }
        if start.elapsed() >= until {
            eprintln!("ff-local: original_local_focus_lost");
            return false;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}
