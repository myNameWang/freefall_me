//! A VMware Horizon window is a local frame with an embedded remote display.
//! Never expand application capture to the renderer. Only the exact window
//! pinned at attach time is eligible. Drive additionally requires native
//! session consent and a one-use grant for the exact command.
use super::{input, probe};
use crate::{
    background::{self, Msg},
    keys, winlist,
};
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use std::path::Path;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, MAPVK_VK_TO_VSC, MapVirtualKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, IsChild, WindowFromPoint,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    pub(super) client: TargetBinding,
    renderer: TargetBinding,
    root: isize,
    canvas: isize,
    center: (i32, i32),
    focus: Option<isize>,
}

fn paired(client: &Path, renderer: &Path) -> bool {
    client.is_absolute()
        && renderer.is_absolute()
        && client.parent() == renderer.parent()
        && client
            .file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case("vmware-view.exe"))
        && renderer
            .file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case("vmware-remotemks.exe"))
}

impl Surface {
    pub fn bind(client: TargetBinding) -> Result<Self, String> {
        Self::attach(client, false)
    }

    /// Called only at initial attachment, never on a user takeover.
    /// Do not restore, reposition, inject keys or bypass a foreground refusal.
    pub fn activate_and_bind(client: TargetBinding) -> Result<Self, String> {
        Self::attach(client, true)
    }

    fn attach(client: TargetBinding, activate: bool) -> Result<Self, String> {
        let frames = winlist::paint_order(&probe::windows(), client);
        // A full-screen Horizon session has a separate connection bar.
        // Count verified remote canvases rather than unrelated UI chrome.
        let mut canvases = frames
            .into_iter()
            .filter_map(|(root, rect)| Self::candidate(client, root, rect).ok());
        let mut bound = canvases.next().ok_or("horizon: no visible verified remote canvas")?;
        if canvases.next().is_some() {
            return Err("horizon: ambiguous remote canvases".into());
        }
        let root = bound.root;
        if activate {
            use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
            // SAFETY: this exact frame and its renderer were verified above.
            // Windows can decline the request. Recheck the foreground below.
            unsafe {
                if GetForegroundWindow() != probe::hwnd(root) {
                    let _ = SetForegroundWindow(probe::hwnd(root));
                }
            }
            for _ in 0..20 {
                if bound.keyboard_focus().is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(35));
            }
        }
        bound.focus = Some(bound.keyboard_focus()?);
        Ok(bound)
    }

    fn candidate(client: TargetBinding, root: isize, [x, y, w, h]: [f64; 4]) -> Result<Self, String> {
        let center = ((x + w / 2.0) as i32, (y + h / 2.0) as i32);
        // SAFETY: read-only hit-test; verify the window hierarchy before
        // looking up the renderer. Never inspect an unrelated application.
        let canvas = unsafe {
            let hit = WindowFromPoint(POINT {
                x: center.0,
                y: center.1,
            });
            if hit.0.is_null()
                || !IsChild(probe::hwnd(root), hit).as_bool()
                || GetAncestor(hit, GA_ROOT) != probe::hwnd(root)
            {
                return Err("horizon: remote canvas unavailable or obscured".into());
            }
            hit
        };
        let pid = probe::pid_of(canvas);
        let renderer = TargetBinding {
            pid,
            start_time: probe::start_time(pid).ok_or("horizon: renderer exited")?,
        };
        let a = probe::image_path(client.pid).ok_or("horizon: missing client path")?;
        let b = probe::image_path(pid).ok_or("horizon: missing renderer path")?;
        if client.pid == pid || !paired(Path::new(&a), Path::new(&b)) {
            return Err("horizon: unexpected renderer or installation directory".into());
        }
        let bound = Self {
            client,
            renderer,
            root,
            canvas: canvas.0 as isize,
            center,
            focus: None,
        };
        bound.check(false)?;
        Ok(bound)
    }

    pub(super) fn check(self, foreground: bool) -> Result<(), String> {
        let root = probe::hwnd(self.root);
        let canvas = probe::hwnd(self.canvas);
        if !input::owned_by(root, self.client) || !input::owned_by(canvas, self.renderer) {
            return Err("horizon: process instance changed".into());
        }
        // SAFETY: read-only queries against the two pinned handles.
        unsafe {
            if foreground && GetForegroundWindow() != root {
                return Err("horizon: client is not foreground".into());
            }
            if GetAncestor(canvas, GA_ROOT) != root
                || !IsChild(root, canvas).as_bool()
                || WindowFromPoint(POINT {
                    x: self.center.0,
                    y: self.center.1,
                }) != canvas
            {
                return Err("horizon: remote canvas changed or obscured".into());
            }
        }
        Ok(())
    }

    pub(super) fn check_point(self, x: f64, y: f64) -> Result<(), String> {
        self.keyboard_focus()?;
        let p = POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        };
        // SAFETY: the exact click must hit the pinned child, never the frame,
        // toolbar, an overlay or an unrelated window at the same position.
        if !x.is_finite() || !y.is_finite() || unsafe { WindowFromPoint(p) } != probe::hwnd(self.canvas) {
            return Err("off_target_window".into());
        }
        Ok(())
    }

    pub fn keyboard_focus(self) -> Result<isize, String> {
        use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetGUIThreadInfo};
        self.check(true)?;
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: thread zero means the actual foreground thread. An active
        // frame with no keyboard focus cannot receive a Drive grant.
        unsafe {
            let root = probe::hwnd(self.root);
            if GetGUIThreadInfo(0, &mut gui).is_err()
                || gui.hwndActive != root
                || gui.hwndFocus.0.is_null()
                || GetAncestor(gui.hwndFocus, GA_ROOT) != root
                || !(input::owned_by(gui.hwndFocus, self.client) || input::owned_by(gui.hwndFocus, self.renderer))
                || !gui.hwndMenuOwner.0.is_null()
                || !gui.hwndMoveSize.0.is_null()
            {
                return Err("horizon: no keyboard focus in the bound foreground frame".into());
            }
        }
        let handle = gui.hwndFocus.0 as isize;
        if self.focus.is_some_and(|original| original != handle) {
            return Err("horizon: keyboard focus changed since attach".into());
        }
        Ok(handle)
    }

    pub(super) fn post(self, events: &[PlannedEvent], drive: bool) -> Result<&'static str, String> {
        self.check(true)?;
        let canvas = probe::hwnd(self.canvas);
        // SAFETY: pure mapping with the keyboard layout of the renderer.
        let layout = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(canvas, None)) };
        let messages = key_messages(background::messages(events)?, input::layout_fn(layout))?;
        let mut planned = Vec::with_capacity(messages.len());
        for (msg, vk) in messages {
            // SAFETY: no input is sent by this layout lookup.
            let scan = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, Some(layout)) };
            if scan == 0 {
                return Err("horizon: unmapped virtual key".into());
            }
            planned.push((
                msg,
                vk,
                background::key_lparam(msg, scan, keys::EXTENDED_VKS.contains(&vk)),
            ));
        }
        if drive {
            use keys::{KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, Record};
            let focus = self.keyboard_focus()?;
            if planned.is_empty()
                || planned.len() > 1536
                || planned.len() % 2 != 0
                || !planned.chunks_exact(2).all(|p| {
                    p[0].0 == background::WM_KEYDOWN
                        && p[1].0 == background::WM_KEYUP
                        && p[0].1 == p[1].1
                        && !keys::MODIFIER_VKS.contains(&p[0].1)
                })
            {
                return Err("horizon: expected complete plain key pairs".into());
            }
            let records: Vec<_> = planned
                .iter()
                .map(|&(msg, vk, bits)| {
                    let flags = if msg == background::WM_KEYUP {
                        KEYEVENTF_KEYUP
                    } else {
                        0
                    } | if keys::EXTENDED_VKS.contains(&vk) {
                        KEYEVENTF_EXTENDEDKEY
                    } else {
                        0
                    };
                    Record::Key {
                        vk,
                        scan: ((bits >> 16) & 255) as u16,
                        flags,
                    }
                })
                .collect();
            // SAFETY: read only. Send the bounded sequence in one serialized
            // batch, with no sleep, mouse record, held key or clipboard access.
            if keys::MODIFIER_VKS
                .iter()
                .any(|&v| unsafe { GetAsyncKeyState(v as i32) } < 0)
                || self.keyboard_focus()? != focus
            {
                return Err("horizon: foreground focus or modifiers changed".into());
            }
            let sent = input::send(&records);
            if sent != records.len() {
                if sent % 2 == 1 {
                    input::send(&records[sent..sent + 1]);
                }
                return Err("horizon: incomplete foreground input, inspect the guest before any retry".into());
            }
            eprintln!("ff-local: foreground_keys_sent_guest_unverified");
            return Ok("horizon-foreground-unverified");
        }
        for (msg, vk, bits) in planned {
            self.check(true)?;
            // SAFETY: modifier states are read only. Never synthesize a shortcut.
            if keys::MODIFIER_VKS
                .iter()
                .any(|&v| unsafe { GetAsyncKeyState(v as i32) } < 0)
            {
                return Err("horizon: release modifiers first".into());
            }
            input::post(canvas, msg, vk as usize, bits)?;
        }
        eprintln!("ff-local: posted_to_renderer_guest_unverified");
        Ok("horizon-window-messages-unverified")
    }
}

// Validate the whole line before posting any part. Never substitute a
// different character for text not represented by a plain physical key.
fn key_messages(messages: Vec<Msg>, layout: impl Fn(char) -> Option<i16>) -> Result<Vec<(u32, u16)>, String> {
    let mut keys = Vec::new();
    for m in messages {
        match m {
            Msg::Char { unit } => {
                let vk = char::from_u32(unit as u32)
                    .filter(|c| c.is_ascii() && !c.is_control())
                    .and_then(&layout)
                    .filter(|k| (1..=254).contains(k))
                    .ok_or("horizon: plain unmodified keys only")? as u16;
                keys.push((background::WM_KEYDOWN, vk));
                keys.push((background::WM_KEYUP, vk));
            }
            Msg::Key { msg, vk } => keys.push((msg, vk)),
            _ => return Err("horizon: keyboard input only".into()),
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_same_installation_horizon_pair() {
        let a = Path::new(r"C:\VDI\vmware-view.exe");
        assert!(paired(a, Path::new(r"C:\VDI\vmware-remotemks.exe")));
        for path in [
            r"C:\other\vmware-remotemks.exe",
            r"C:\VDI\copy.exe",
            r"vmware-remotemks.exe",
        ] {
            assert!(!paired(a, Path::new(path)));
        }
    }

    #[test]
    fn translate_characters_and_reject_partial_or_modified_input() {
        let ch = Msg::Char { unit: 'd' as u16 };
        assert_eq!(
            key_messages(vec![ch.clone()], |_| Some(68)).unwrap(),
            vec![(0x100, 68), (0x101, 68)]
        );
        for invalid in [-1, 0, 0x141, 0x241] {
            assert!(key_messages(vec![ch.clone()], |_| Some(invalid)).is_err());
        }
        assert!(key_messages(vec![ch, Msg::Char { unit: 0xd800 }], |_| Some(68)).is_err());
        assert!(key_messages(vec![Msg::Sleep { ms: 30 }], |_| None).is_err());
    }
}
