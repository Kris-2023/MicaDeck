//! The low-level mouse hook runs on a dedicated message thread. The UI receives
//! only the location of a completed hold. No mouse history is retained.

use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM},
    Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
        TokenIntegrityLevel, SECURITY_MAX_SID_SIZE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{
            GetCurrentProcess, GetCurrentThreadId, GetExitCodeThread, OpenProcess,
            OpenProcessToken, OpenThread, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
            THREAD_QUERY_LIMITED_INFORMATION,
        },
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const WM_SHOW_PANEL: u32 = WM_APP + 7;
pub const WM_DISMISS_PANEL: u32 = WM_APP + 11;
pub const WM_SLIDE_END: u32 = WM_APP + 14;
const CONFIGURE: u32 = WM_APP + 8;
const BUSY: u32 = WM_APP + 9;
const REPLAY_MSG: u32 = WM_APP + 15;
// Windows silently removes a low-level hook whose callback overruns
// LowLevelHooksTimeout, with no notification. Reinstalling on a timer while
// idle bounds the outage to one interval instead of until restart.
const WATCHDOG_MS: u32 = 30_000;
const INTEGRITY_TTL: Duration = Duration::from_secs(5);
const REPLAY: usize = 0x4b515052;
const DRAG_DOWN: usize = 0x4b515044;

type Point = (i32, i32);

#[derive(Clone, Copy, Debug)]
struct Press {
    origin: Point,
    started: Instant,
    hold: Duration,
    tolerance: u32,
}

impl Press {
    fn moved(self, to: Point) -> bool {
        let dx = self.origin.0.abs_diff(to.0) as u64;
        let dy = self.origin.1.abs_diff(to.1) as u64;
        let radius = self.tolerance as u64;
        dx > radius || dy > radius || dx * dx + dy * dy > radius * radius
    }
}

#[derive(Default, Clone, Copy, Debug)]
enum Gesture {
    #[default]
    Idle,
    Pending(Press),
    // The panel has already opened. Even if the UI pauses input, the matching
    // release belongs to us; forwarding it could open the underlying menu.
    AwaitRelease,
}

#[derive(Clone, Copy)]
enum Event {
    Down(Press),
    Move(Point),
    Up(Point),
    Timer,
    Cancel,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Pass,
    Eat,
    Arm(Duration),
    RestoreDown,
    RestoreClick,
    Show(Point),
}

impl Gesture {
    fn step(&mut self, event: Event, now: Instant) -> Action {
        match (*self, event) {
            (Self::Idle, Event::Down(p)) => {
                *self = Self::Pending(p);
                Action::Arm(p.hold)
            }
            (Self::Idle, _) => Action::Pass,
            (_, Event::Down(_)) => Action::Eat,
            (Self::AwaitRelease, Event::Up(_)) => {
                *self = Self::Idle;
                Action::Eat
            }
            (Self::AwaitRelease, _) => Action::Pass,
            (Self::Pending(p), Event::Move(to)) if !p.moved(to) => Action::Pass,
            (Self::Pending(_), Event::Move(_) | Event::Cancel) => {
                *self = Self::Idle;
                Action::RestoreDown
            }
            (Self::Pending(p), Event::Up(to)) => {
                *self = Self::Idle;
                // WM_TIMER is low priority; a release may arrive before it.
                if !p.moved(to) && now.duration_since(p.started) >= p.hold {
                    Action::Show(p.origin)
                } else {
                    Action::RestoreClick
                }
            }
            (Self::Pending(p), Event::Timer) => {
                let remaining = p.hold.saturating_sub(now.duration_since(p.started));
                if remaining.is_zero() {
                    *self = Self::AwaitRelease;
                    Action::Show(p.origin)
                } else {
                    Action::Arm(remaining)
                }
            }
        }
    }
}

pub struct Hook {
    inner: RefCell<Inner>,
}

struct Inner {
    target: usize,
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
    // Last requested state, reapplied if the hook thread has to be rebuilt.
    delay: u32,
    tolerance: u32,
    busy: bool,
}

impl Hook {
    /// Starts in pass-through mode until configure() enables the gesture.
    pub fn start(hwnd: HWND) -> Result<Self, String> {
        let target = hwnd as usize;
        let (thread_id, worker) = spawn(target)?;
        Ok(Self {
            inner: RefCell::new(Inner {
                target,
                thread_id,
                worker: Some(worker),
                delay: 0,
                tolerance: 0,
                busy: false,
            }),
        })
    }

    pub fn configure(&self, enabled: bool, hold_ms: u32, tolerance: u32) {
        let mut inner = self.inner.borrow_mut();
        inner.delay = if enabled { hold_ms.clamp(200, 1000) } else { 0 };
        inner.tolerance = tolerance.clamp(2, 32);
        let (delay, tolerance) = (inner.delay, inner.tolerance);
        inner.post(CONFIGURE, delay as usize, tolerance as isize);
    }

    pub fn set_busy(&self, busy: bool) {
        let mut inner = self.inner.borrow_mut();
        inner.busy = busy;
        inner.post(BUSY, busy as usize, 0);
    }
}

impl Inner {
    fn post(&mut self, message: u32, w: usize, l: isize) {
        if unsafe { PostThreadMessageW(self.thread_id, message, w, l) } != 0 {
            return;
        }
        // A full queue drops one update; the next change resends the state.
        // Only a dead thread needs rebuilding, otherwise two hooks would run.
        if !thread_exited(self.thread_id) {
            return;
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Ok((thread_id, worker)) = spawn(self.target) {
            self.thread_id = thread_id;
            self.worker = Some(worker);
            unsafe {
                PostThreadMessageW(
                    self.thread_id,
                    CONFIGURE,
                    self.delay as usize,
                    self.tolerance as isize,
                );
                PostThreadMessageW(self.thread_id, BUSY, self.busy as usize, 0);
            }
        }
    }
}

fn thread_exited(thread_id: u32) -> bool {
    unsafe {
        let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread_id);
        if thread.is_null() {
            return true;
        }
        let exited = WaitForSingleObject(thread, 0) == WAIT_OBJECT_0;
        let mut code = 0;
        let known = GetExitCodeThread(thread, &mut code) != 0;
        CloseHandle(thread);
        exited && known
    }
}

fn spawn(target: usize) -> Result<(u32, JoinHandle<()>), String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("micadeck-mouse".into())
        .spawn(move || unsafe {
            // Force creation of our message queue before publishing its ID.
            let mut message: MSG = zeroed();
            PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
            WORKER.with(|w| {
                let mut state = w.borrow_mut();
                state.target = target as HWND;
                state.integrity = process_integrity(GetCurrentProcess());
                state.install();
                state.watchdog = SetTimer(null_mut(), 0, WATCHDOG_MS, None);
            });
            let installed = WORKER.with(|w| !w.borrow().hook.is_null());
            if !installed {
                let _ = tx.send(Err(std::io::Error::last_os_error().to_string()));
                return;
            }
            if tx.send(Ok(GetCurrentThreadId())).is_ok() {
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                    WORKER.with(|w| w.borrow_mut().message(&message));
                }
            }
            WORKER.with(|w| {
                let mut state = w.borrow_mut();
                state.handle(Event::Cancel);
                if state.watchdog != 0 {
                    KillTimer(null_mut(), state.watchdog);
                    state.watchdog = 0;
                }
                if !state.hook.is_null() {
                    UnhookWindowsHookEx(state.hook);
                    state.hook = null_mut();
                }
            });
        })
        .map_err(|e| e.to_string())?;
    let thread_id = rx.recv().map_err(|e| e.to_string())??;
    Ok((thread_id, worker))
}

impl Drop for Hook {
    fn drop(&mut self) {
        let mut inner = self.inner.borrow_mut();
        if unsafe { PostThreadMessageW(inner.thread_id, WM_QUIT, 0, 0) } != 0 {
            if let Some(worker) = inner.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

thread_local! {
    static WORKER: RefCell<Worker> = RefCell::new(Worker::default());
    // The injected down can be observed reentrantly inside SendInput.
    static HANDOFF_PENDING: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
struct Worker {
    target: HWND,
    integrity: Option<u32>,
    gesture: Gesture,
    timer: usize,
    watchdog: usize,
    hook: HHOOK,
    // (pid, integrity level, checked at); keeps OpenProcess out of the
    // hook callback for repeated clicks in the same application.
    cache: Option<(u32, Option<u32>, Instant)>,
    delay: u32,
    tolerance: u32,
    busy: bool,
}

impl Worker {
    fn message(&mut self, msg: &MSG) {
        match msg.message {
            CONFIGURE => {
                self.handle(Event::Cancel);
                self.delay = msg.wParam as u32;
                self.tolerance = msg.lParam as u32;
            }
            BUSY => {
                self.busy = msg.wParam != 0;
                if self.busy {
                    self.handle(Event::Cancel);
                }
            }
            WM_TIMER if self.watchdog != 0 && msg.wParam == self.watchdog => {
                // Reinstall while idle so a hook the system silently
                // removed (callback timeout) heals within one interval.
                // Mid-gesture the next tick retries instead.
                if matches!(self.gesture, Gesture::Idle) {
                    if !self.hook.is_null() {
                        unsafe { UnhookWindowsHookEx(self.hook) };
                        self.hook = null_mut();
                    }
                    self.install();
                }
            }
            WM_TIMER if self.timer != 0 && msg.wParam == self.timer => {
                self.handle(Event::Timer);
            }
            REPLAY_MSG => {
                replay(msg.wParam != 0);
            }
            #[cfg(test)]
            TEST_DOWN => {
                self.handle(Event::Down(Press {
                    origin: (msg.wParam as i32, msg.lParam as i32),
                    started: Instant::now(),
                    hold: Duration::from_millis(200),
                    tolerance: 8,
                }));
            }
            _ => {}
        }
    }

    fn install(&mut self) {
        self.hook =
            unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0) };
    }

    fn can_replay(&mut self, point: POINT) -> bool {
        let Some(own) = self.integrity else {
            return false;
        };
        let mut pid = 0;
        if unsafe { GetWindowThreadProcessId(WindowFromPoint(point), &mut pid) } == 0 {
            return false;
        }
        if let Some((cached_pid, level, at)) = self.cache {
            if cached_pid == pid && at.elapsed() < INTEGRITY_TTL {
                return level.is_some_and(|level| level <= own);
            }
        }
        let level = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                None
            } else {
                let level = process_integrity(process);
                CloseHandle(process);
                level
            }
        };
        self.cache = Some((pid, level, Instant::now()));
        level.is_some_and(|level| level <= own)
    }

    // SendInput belongs in the message loop, not the hook callback: the
    // callback has a system timeout, and overrunning it removes the hook.
    fn defer_replay(&self, released: bool) {
        let posted =
            unsafe { PostThreadMessageW(GetCurrentThreadId(), REPLAY_MSG, released as usize, 0) };
        if posted == 0 {
            replay(released);
        }
    }

    fn on_mouse(&mut self, message: u32, point: POINT) -> bool {
        // Only the private test queue drives the message smoke test.
        if cfg!(test) && self.delay == 0 {
            return false;
        }
        if self.busy
            && matches!(
                message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            )
        {
            // Foreground activation may be denied. Keep the outside click
            // native, and don't dismiss for our own popups or file picker.
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(WindowFromPoint(point), &mut pid);
                if pid != std::process::id() {
                    PostMessageW(self.target, WM_DISMISS_PANEL, 0, 0);
                }
            }
        }
        let pos = (point.x, point.y);
        if matches!(self.gesture, Gesture::Idle) {
            if message != WM_RBUTTONDOWN || self.delay == 0 || self.busy {
                return false;
            }
            // Leave swapped primary buttons, modified clicks and inaccessible
            // windows alone. Windows can block replay to elevated processes.
            if chord() || unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 || !self.can_replay(point)
            {
                return false;
            }
            return self.handle(Event::Down(Press {
                origin: pos,
                started: Instant::now(),
                hold: Duration::from_millis(self.delay.into()),
                tolerance: self.tolerance,
            }));
        }
        match message {
            WM_RBUTTONDOWN => true,
            WM_RBUTTONUP => self.handle(Event::Up(pos)),
            WM_MOUSEMOVE => self.handle(Event::Move(pos)),
            WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                self.handle(Event::Cancel)
            }
            _ => false,
        }
    }

    /// Returns true only when the physical event should be consumed.
    fn handle(&mut self, event: Event) -> bool {
        let action = self.gesture.step(event, Instant::now());
        if self.timer != 0
            && (!matches!(self.gesture, Gesture::Pending(_)) || matches!(action, Action::Arm(_)))
        {
            unsafe { KillTimer(null_mut(), self.timer) };
            self.timer = 0;
        }
        match action {
            Action::Pass => false,
            Action::Eat => {
                if let Event::Up((x, y)) = event {
                    if !chord() {
                        unsafe {
                            PostMessageW(self.target, WM_SLIDE_END, x as usize, y as isize);
                        }
                    }
                }
                true
            }
            Action::Arm(delay) => {
                self.timer = unsafe { SetTimer(null_mut(), 0, delay.as_millis() as u32, None) };
                if self.timer == 0 {
                    // A failed re-arm already owns a delayed button-down.
                    if matches!(event, Event::Timer) {
                        self.defer_replay(false);
                    }
                    self.gesture = Gesture::Idle;
                    return false;
                }
                true
            }
            Action::RestoreDown => {
                self.defer_replay(false);
                false
            }
            Action::RestoreClick => {
                // Eat the release; the replayed click follows from the
                // message loop a moment later.
                self.defer_replay(true);
                true
            }
            Action::Show((x, y)) => {
                if (cfg!(test) || !chord())
                    && unsafe { PostMessageW(self.target, WM_SHOW_PANEL, x as usize, y as isize) }
                        != 0
                {
                    return true;
                }
                let released = matches!(self.gesture, Gesture::Idle);
                self.gesture = Gesture::Idle;
                self.defer_replay(released);
                released
            }
        }
    }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        let event = &*(l as *const MSLLHOOKSTRUCT);
        let injected = event.flags & LLMHF_INJECTED != 0;
        if delayed_release(w as u32, injected, event.dwExtraInfo) && replay_up() {
            return 1;
        }
        // Do not re-process our own replay, accessibility tools or synthetic
        // input. In case of reentrancy, always let Windows process the event.
        if !injected
            && !matches!(event.dwExtraInfo, REPLAY | DRAG_DOWN)
            && WORKER.with(|state| {
                state
                    .try_borrow_mut()
                    .is_ok_and(|mut worker| worker.on_mouse(w as u32, event.pt))
            })
        {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

// If the hardware release races ahead of the restored down, queue a release
// behind that down. Otherwise Windows could finish the drag with right held.
// This single SendInput stays in the callback: deferring it would let later
// physical events overtake the release and break the ordering it protects.
fn delayed_release(message: u32, injected: bool, tag: usize) -> bool {
    if message == WM_RBUTTONDOWN && (tag == DRAG_DOWN || !injected) {
        HANDOFF_PENDING.set(false);
    }
    message == WM_RBUTTONUP && !injected && HANDOFF_PENDING.replace(false)
}

fn chord() -> bool {
    [
        VK_LBUTTON,
        VK_MBUTTON,
        VK_XBUTTON1,
        VK_XBUTTON2,
        VK_SHIFT,
        VK_CONTROL,
        VK_MENU,
        VK_LWIN,
        VK_RWIN,
    ]
    .iter()
    .any(|&key| unsafe { GetAsyncKeyState(key as i32) < 0 })
}

// Compare actual integrity levels. A boolean "elevated" flag would exclude
// the entire desktop on some machines even at the same privilege level.
unsafe fn process_integrity(process: HANDLE) -> Option<u32> {
    let mut token = null_mut();
    if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
        return None;
    }
    #[repr(C)]
    struct Buffer {
        label: TOKEN_MANDATORY_LABEL,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut buf: Buffer = zeroed();
    let mut len = 0;
    let ok = GetTokenInformation(
        token,
        TokenIntegrityLevel,
        (&mut buf as *mut Buffer).cast(),
        size_of::<Buffer>() as u32,
        &mut len,
    );
    CloseHandle(token);
    let sid = buf.label.Label.Sid;
    if ok == 0 || sid.is_null() || IsValidSid(sid) == 0 {
        return None;
    }
    let index = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
    Some(*GetSidSubAuthority(sid, index.into()))
}

fn button(flags: u32, tag: usize) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: tag,
            },
        },
    }
}

fn replay_up() -> bool {
    let up = button(MOUSEEVENTF_RIGHTUP, REPLAY);
    cfg!(test) || unsafe { SendInput(1, &up, size_of::<INPUT>() as i32) == 1 }
}

// Inject only the delayed button transitions. Do not reposition the cursor.
// Returning false on partial delivery lets the hardware release through.
fn replay(released: bool) -> bool {
    if cfg!(test) {
        return true;
    }
    let size = size_of::<INPUT>() as i32;
    if !released {
        let down = button(MOUSEEVENTF_RIGHTDOWN, DRAG_DOWN);
        HANDOFF_PENDING.set(true);
        let sent = unsafe { SendInput(1, &down, size) } == 1;
        if !sent {
            HANDOFF_PENDING.set(false);
            return false;
        }
        // The replay is deferred to the message loop, so the hardware
        // release may already have passed through. If the button is no
        // longer held, close the click now instead of leaving it stuck.
        if HANDOFF_PENDING.get() && unsafe { GetAsyncKeyState(VK_RBUTTON as i32) } >= 0 {
            HANDOFF_PENDING.set(false);
            replay_up();
        }
        return true;
    }
    let click = [
        button(MOUSEEVENTF_RIGHTDOWN, REPLAY),
        button(MOUSEEVENTF_RIGHTUP, REPLAY),
    ];
    match unsafe { SendInput(2, click.as_ptr(), size) } {
        2 => true,
        1 => replay_up(),
        _ => false,
    }
}

#[cfg(test)]
const TEST_DOWN: u32 = WM_APP + 10;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrity_level_is_available_in_own_session() {
        let level = unsafe { process_integrity(GetCurrentProcess()) };
        assert!(level.is_some());
        let mut worker = Worker::default();
        assert!(!worker.can_replay(POINT { x: 0, y: 0 }));
    }

    fn press() -> Press {
        Press {
            origin: (-400, 15),
            started: Instant::now(),
            hold: Duration::from_millis(350),
            tolerance: 8,
        }
    }

    #[test]
    fn short_click_is_returned_once() {
        let p = press();
        let mut g = Gesture::Idle;
        assert_eq!(g.step(Event::Down(p), p.started), Action::Arm(p.hold));
        assert_eq!(g.step(Event::Down(p), p.started), Action::Eat);
        let early = p.started + Duration::from_millis(349);
        assert_eq!(g.step(Event::Up(p.origin), early), Action::RestoreClick);
        assert_eq!(g.step(Event::Timer, early), Action::Pass);
        assert_eq!(g.step(Event::Up(p.origin), early), Action::Pass);
    }

    #[test]
    fn long_hold_consumes_only_the_corresponding_release_even_when_paused() {
        let p = press();
        let mut g = Gesture::Pending(p);
        let due = p.started + p.hold;
        assert_eq!(g.step(Event::Timer, due), Action::Show(p.origin));
        assert_eq!(g.step(Event::Timer, due), Action::Pass);
        assert_eq!(g.step(Event::Cancel, due), Action::Pass);
        assert_eq!(g.step(Event::Move((100, 60)), due), Action::Pass);
        assert_eq!(g.step(Event::Up((100, 60)), due), Action::Eat);
        assert_eq!(g.step(Event::Up((100, 60)), due), Action::Pass);
    }

    #[test]
    fn early_timer_rearms_and_late_timer_does_not_miss_hold() {
        let p = press();
        let mut g = Gesture::Pending(p);
        let due = p.started + p.hold;
        assert_eq!(
            g.step(Event::Timer, due - Duration::from_millis(15)),
            Action::Arm(Duration::from_millis(15))
        );
        assert_eq!(g.step(Event::Up(p.origin), due), Action::Show(p.origin));
        assert_eq!(g.step(Event::Timer, due), Action::Pass);
    }

    #[test]
    fn crossing_motion_threshold_restores_drag_even_if_returning_inside() {
        let p = press();
        let mut g = Gesture::Pending(p);
        assert_eq!(g.step(Event::Move((-408, 15)), p.started), Action::Pass);
        assert_eq!(
            g.step(Event::Move((-406, 21)), p.started),
            Action::RestoreDown
        );
        assert_eq!(g.step(Event::Move(p.origin), p.started), Action::Pass);
        assert_eq!(g.step(Event::Timer, p.started + p.hold), Action::Pass);
        assert_eq!(g.step(Event::Up(p.origin), p.started), Action::Pass);
    }

    #[test]
    fn release_outside_without_intermediate_motion_does_not_open_panel() {
        let p = press();
        let mut g = Gesture::Pending(p);
        assert_eq!(
            g.step(Event::Up((i32::MAX, i32::MIN)), p.started + p.hold),
            Action::RestoreClick
        );
    }

    #[test]
    fn chord_or_pause_restores_only_the_missing_down() {
        let p = press();
        let mut g = Gesture::Pending(p);
        assert_eq!(g.step(Event::Cancel, p.started), Action::RestoreDown);
        assert_eq!(g.step(Event::Cancel, p.started), Action::Pass);
        assert_eq!(g.step(Event::Up(p.origin), p.started), Action::Pass);
    }

    #[test]
    fn rapid_drag_queues_release_only_when_hardware_beats_restored_down() {
        HANDOFF_PENDING.set(true);
        assert!(!delayed_release(WM_RBUTTONUP, true, REPLAY));
        assert!(delayed_release(WM_RBUTTONUP, false, 0));
        assert!(!delayed_release(WM_RBUTTONUP, false, 0));
        HANDOFF_PENDING.set(true);
        assert!(!delayed_release(WM_RBUTTONDOWN, true, DRAG_DOWN));
        assert!(!delayed_release(WM_RBUTTONUP, false, 0));
    }

    #[test]
    fn disabled_or_busy_never_intercepts() {
        let mut worker = Worker::default();
        for busy in [false, true] {
            worker.delay = if busy { 350 } else { 0 };
            worker.busy = busy;
            for msg in [WM_RBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONUP] {
                assert!(!worker.on_mouse(msg, POINT { x: -2000, y: 200 }));
            }
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn window_message_smoke() {
        // Exercise the real message thread, hook installation, timer, signed
        // coordinates and teardown. The test never sends any mouse input.
        unsafe {
            let class = windows_sys::core::w!("STATIC");
            let hwnd = CreateWindowExW(
                0,
                class,
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!hwnd.is_null());
            let hook = Hook::start(hwnd).unwrap();
            let start = Instant::now();
            assert_ne!(
                PostThreadMessageW(
                    hook.inner.borrow().thread_id,
                    TEST_DOWN,
                    (-1000i32) as usize,
                    -21
                ),
                0
            );
            let mut msg = zeroed();
            while PeekMessageW(&mut msg, hwnd, WM_SHOW_PANEL, WM_SHOW_PANEL, PM_REMOVE) == 0 {
                assert!(start.elapsed() < Duration::from_secs(3));
                thread::sleep(Duration::from_millis(10));
            }
            assert!(start.elapsed() >= Duration::from_millis(200));
            assert_eq!((msg.wParam as i32, msg.lParam as i32), (-1000, -21));
            drop(hook);
            DestroyWindow(hwnd);
        }
    }
}
