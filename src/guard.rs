//! Background work that must not block the window: the memory limit and the virus scan of downloads.
use std::{path::Path, sync::{Mutex, OnceLock, atomic::{AtomicBool, AtomicU32, Ordering::Relaxed}}, thread, time::Duration};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, ProcessStatus::*, Threading::*},
        UI::{Shell::{AttachmentServices, IAttachmentExecute}, WindowsAndMessaging::PostMessageW},
    },
    core::{GUID, HSTRING},
};

/// The limit is 50 MB for all processes together; trimming starts earlier because pages grow in between.
const TRIM_ABOVE: usize = 18 << 20;

static ENGINE: Mutex<Vec<u32>> = Mutex::new(vec![]);
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Rounds left at the fastest pace, set when a page loads or a tab is shown.
static BUSY: AtomicU32 = AtomicU32::new(0);
static THREAD: OnceLock<thread::Thread> = OnceLock::new();
static INFECTED: Mutex<Vec<String>> = Mutex::new(vec![]);

/// Sets the engine processes to watch. Without any, the thread sleeps and costs nothing.
pub fn watch(pids: Vec<u32>, limit: bool) {
    ACTIVE.store(limit && !pids.is_empty(), Relaxed);
    *ENGINE.lock().unwrap() = pids;
    THREAD.get_or_init(|| thread::spawn(run).thread().clone()).unpark();
}

pub fn expect_load() {
    BUSY.store(1200, Relaxed);
    if let Some(t) = THREAD.get() { t.unpark() }
}

fn run() {
    // Pages grow by up to 80 MB within a few hundredths of a second; the guard must not wait behind them.
    unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST); }
    loop {
        if !ACTIVE.load(Relaxed) { thread::park(); continue }
        let pids = ENGINE.lock().unwrap().clone();
        let used = memory(&pids).unwrap_or(0);
        if used > TRIM_ABOVE { pids.iter().for_each(|p| trim(*p)) }
        // Even a quiet page can suddenly grow, so the idle pace stays short; one check costs about 0.05 ms.
        let busy = BUSY.load(Relaxed);
        if busy > 0 { BUSY.store(busy - 1, Relaxed) }
        // sleep is precise to about a millisecond, park_timeout only to 16; but only the latter can be woken early.
        if busy > 0 { thread::sleep(Duration::from_millis(3)) }
        else { thread::park_timeout(Duration::from_millis(10)) }
    }
}

/// Memory of the given processes plus our own, in bytes. Windows can report it since 11 22H2.
pub fn memory(engine: &[u32]) -> Option<usize> {
    let mut total = 0;
    for pid in engine.iter().copied().chain([std::process::id()]) {
        unsafe {
            // A process may have just ended.
            let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            let mut m = PROCESS_MEMORY_COUNTERS_EX2::default();
            let ok = GetProcessMemoryInfo(p, &mut m as *mut _ as _, size_of_val(&m) as u32);
            let _ = CloseHandle(p);
            ok.ok()?;
            total += m.PrivateWorkingSetSize;
        }
    }
    Some(total)
}

/// Hands memory that is not in use right now back to Windows. What a page still needs returns on access.
fn trim(pid: u32) {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, false, pid) else { return };
        let _ = EmptyWorkingSet(p);
        let _ = CloseHandle(p);
    }
}

/// Has the installed virus scanner check a finished download, the same way Chrome does it.
pub fn scan(window: isize, message: u32, file: String, source: String) {
    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let check = || -> windows::core::Result<()> {
            let a: IAttachmentExecute = CoCreateInstance(&AttachmentServices, None, CLSCTX_INPROC_SERVER)?;
            a.SetClientGuid(&GUID::from_u128(0x5b1c7d0e_93a4_4f0b_8a57_2f6de1c04b9a))?;
            a.SetLocalPath(&HSTRING::from(&file))?;
            a.SetSource(&HSTRING::from(if source.starts_with("http") { &source } else { "about:internet" }))?;
            a.Save()
        };
        let result = check();
        // Virus found (0xE1, 0xE2) or refused as dangerous. Any other error says nothing about the file, so it stays.
        let bad = result.is_err_and(|e| [0x800700E1, 0x800700E2, 0x800C000E].contains(&(e.code().0 as u32)));
        if bad || !Path::new(&file).exists() {
            let _ = std::fs::remove_file(&file);
            INFECTED.lock().unwrap().push(file);
            let _ = PostMessageW(Some(HWND(window as _)), message, WPARAM(0), LPARAM(0));
        }
        CoUninitialize();
    });
}

pub fn take_infected() -> Vec<String> { std::mem::take(&mut INFECTED.lock().unwrap()) }
