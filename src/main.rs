#![windows_subsystem = "windows"]
//! Rusteria: native Win32 interface + WebView2.
//! Rule: never keep APP borrowed during a COM/Win32 call, it can call back into this file.

mod guard;
mod paint;
mod settings;
mod store;
mod url;

use std::{cell::RefCell, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use paint::*;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::*, Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::*, Threading::*},
        UI::{Controls::{Dialogs::*, *}, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, Shell::{DefSubclassProc, FOLDERID_Downloads, IsUserAnAdmin, KF_FLAG_DEFAULT, SHCreateMemStream, SHGetKnownFolderPath, SetWindowSubclass}, WindowsAndMessaging::*},
    },
    core::{BOOL, Error, HSTRING, Interface, PCWSTR, PCSTR, PWSTR, Result, s, w},
};

/// Saves memory without giving up protection: every site keeps its own sandboxed process, Windows logins are never sent on their own.
/// LocalNetworkAccessChecks: websites must ask before they reach this computer or the home network, as in Chrome.
/// Never add --disable-component-update or --disable-background-networking: they stop the lists of revoked certificates and trackers.
const BROWSER_ARGS: &str = "--renderer-process-limit=1 --enable-low-end-device-mode --site-per-process --no-pings --disable-domain-reliability --auth-server-allowlist=_ --enable-features=msWebViewAllowLocalNetworkAccessChecks,LocalNetworkAccessChecks:LocalNetworkAccessChecksWarn/false,LocalNetworkAccessChecksWebSockets,LocalNetworkAccessChecksWebTransport";
/// Our own page; the real address behind it cannot exist on the internet (.invalid).
const SETTINGS: &str = "rusteria://settings";
const SETTINGS_REAL: &str = "https://rusteria.invalid/";
const RIGHTS: [(&str, COREWEBVIEW2_PERMISSION_KIND); 12] = [
    ("site.camera", COREWEBVIEW2_PERMISSION_KIND_CAMERA), ("site.microphone", COREWEBVIEW2_PERMISSION_KIND_MICROPHONE),
    ("site.location", COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION), ("site.notifications", COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS),
    ("site.clipboard", COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ), ("site.sensors", COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS),
    ("site.autoplay", COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY), ("site.downloads", COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS),
    ("site.files", COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE), ("site.fonts", COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS),
    ("site.midi", COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES), ("site.windows", COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT),
];
/// Page with unsaved text? Then only suspend it, never unload it.
const DIRTY_JS: &str = "[...document.querySelectorAll('input,textarea')].some(e=>e.type!='hidden'&&(e.value!==e.defaultValue||e.checked!==e.defaultChecked)&&(e.type||'')!='')||!!document.activeElement?.isContentEditable";

const NEW: u32 = 1;
const CLOSE: u32 = 2;
const BACK: u32 = 3;
const FORWARD: u32 = 4;
const RELOAD: u32 = 5;
const STAR: u32 = 6;
const MENU: u32 = 7;
const FOCUS: u32 = 8;
const NEXT: u32 = 9;
const PREV: u32 = 10;
const OPEN_SETTINGS: u32 = 11;
const TAB_1: u32 = 20;
const TILE_1: u32 = 40;
const TILES: usize = 10;
const M_CLEAR: u32 = 100;
const M_BOOKMARK: u32 = 1000;
const M_HISTORY: u32 = 5000;
const WM_CLOSE_TAB: u32 = WM_APP;
const WM_ENGINE_DIED: u32 = WM_APP + 1;
const WM_ASK_DOWNLOAD: u32 = WM_APP + 2;
const WM_UPGRADE: u32 = WM_APP + 3;
const WM_ASK_HTTP: u32 = WM_APP + 4;
const WM_INFECTED: u32 = WM_APP + 5;


const BUTTONS: [(u32, PCWSTR, &str); 6] = [
    (BACK, w!("Back"), "\u{E76B}"), (FORWARD, w!("Forward"), "\u{E76C}"), (RELOAD, w!("Reload"), "\u{E72C}"),
    (STAR, w!("Bookmark"), "\u{E734}"), (NEW, w!("New tab"), "\u{E710}"), (MENU, w!("Menu"), "\u{E700}"),
];
/// Height of tabs and address bar together.
const BAR: i32 = 84;

#[derive(Clone)]
struct View { ctl: ICoreWebView2Controller, wv: ICoreWebView2 }

#[derive(Default)]
struct Tab {
    id: u32,
    url: String,
    title: String,
    view: Option<View>,
    creating: bool,
    hidden: Option<Instant>,
    dirty: bool,
    /// Unencrypted address that is being tried with HTTPS first.
    upgrade: Option<String>,
    /// Still loading: suspend only afterwards, or the page stays half loaded.
    loading: bool,
    /// Tab that opened this popup; it must stay awake (login windows, for example).
    opener: Option<u32>,
}

struct Popup { args: ICoreWebView2NewWindowRequestedEventArgs, deferral: ICoreWebView2Deferral }

#[derive(Default)]
struct App {
    hwnd: HWND,
    strip: HWND,
    edit: HWND,
    font: HFONT,
    icons: HFONT,
    small_icons: HFONT,
    big: HFONT,
    medium: HFONT,
    tiles: Vec<(String, String)>,
    field: HBRUSH,
    starred: bool,
    /// Control under the mouse: button or tab strip, plus the position inside it.
    hover: HWND,
    mouse: POINT,
    tabs: Vec<Tab>,
    cur: usize,
    next_id: u32,
    env: Option<ICoreWebView2Environment>,
    env_loading: bool,
    waiting: Vec<u32>,
    /// Hosts the user allowed without encryption, until the program ends.
    http_ok: Vec<String>,
    downloads: Vec<(ICoreWebView2DownloadStartingEventArgs, ICoreWebView2Deferral)>,
}

thread_local!(static APP: RefCell<App> = RefCell::default());

fn app<R>(f: impl FnOnce(&mut App) -> R) -> R { APP.with(|a| f(&mut a.borrow_mut())) }
fn tab<R>(id: u32, f: impl FnOnce(&mut Tab) -> R) -> Option<R> {
    app(|a| a.tabs.iter_mut().find(|t| t.id == id).map(f))
}
fn cur<R>(f: impl FnOnce(&mut Tab) -> R) -> Option<R> { app(|a| { let i = a.cur; a.tabs.get_mut(i).map(f) }) }
fn cur_view() -> Option<View> { cur(|t| t.view.clone()).flatten() }
fn hwnd() -> HWND { app(|a| a.hwnd) }

fn get_str(f: impl FnOnce(*mut PWSTR) -> Result<()>) -> String {
    let mut p = PWSTR::null();
    if f(&mut p).is_err() { return String::new() }
    CoTaskMemPWSTR::from(p).to_string()
}
fn get_bool(f: impl FnOnce(*mut BOOL) -> Result<()>) -> bool {
    let mut b = BOOL(0);
    f(&mut b).is_ok() && b.as_bool()
}
fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize { unsafe { SendMessageW(h, msg, Some(WPARAM(w)), Some(LPARAM(l))).0 } }
fn set_text(h: HWND, s: &str) { unsafe { let _ = SetWindowTextW(h, &HSTRING::from(s)); } }
fn error(text: &str) { unsafe { MessageBoxW(Some(hwnd()), &HSTRING::from(text), w!("Rusteria"), MB_ICONERROR); } }

// ---------- Tabs ----------

fn add_tab(url: String, opener: Option<u32>) -> u32 {
    let (id, index, strip) = app(|a| {
        a.next_id += 1;
        a.tabs.push(Tab { id: a.next_id, url, opener, ..Default::default() });
        (a.next_id, a.tabs.len() - 1, a.strip)
    });
    let mut text: Vec<u16> = "New tab\0".encode_utf16().collect();
    let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
    send(strip, TCM_INSERTITEMW, index, &item as *const _ as isize);
    layout();
    id
}

fn new_tab(url: String) { add_tab(url, None); activate(app(|a| a.tabs.len() - 1)); }

fn activate(index: usize) {
    let old = app(|a| {
        if index >= a.tabs.len() { return None }
        let old = (a.cur != index).then(|| a.tabs.get(a.cur).map(|t| t.id)).flatten();
        a.cur = index;
        a.tabs[index].hidden = None;
        old
    });
    if let Some(id) = old { sleep(id) }
    let (strip, edit) = app(|a| (a.strip, a.edit));
    send(strip, TCM_SETCURSEL, index, 0);
    load_tiles();
    refresh();
    let Some((id, url, view, creating)) = cur(|t| (t.id, t.url.clone(), t.view.clone(), t.creating)) else { return };
    set_text(edit, &url);
    show_title();
    show_star();
    match view {
        Some(v) => wake(&v),
        None if url.is_empty() => unsafe { let _ = SetFocus(Some(edit)); }, // an empty tab needs no engine
        None if !creating => spawn(id, None),
        None => {}
    }
}

fn wake(v: &View) {
    update_guard();
    guard::expect_load();
    unsafe {
        if let Ok(w) = v.wv.cast::<ICoreWebView2_19>() { let _ = w.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL); }
        let _ = v.ctl.SetBounds(page_rect());
        let _ = v.ctl.SetIsVisible(true);
        let _ = v.ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
    }
}

/// Hides a tab and suspends its engine process. Sound and downloads prevent the suspension by themselves.
fn sleep(id: u32) {
    let Some(Some(v)) = tab(id, |t| { t.hidden.get_or_insert_with(Instant::now); t.view.clone() }) else { return };
    unsafe {
        let _ = v.ctl.SetIsVisible(false);
        SetTimer(Some(hwnd()), 1, 60_000, None);
        if app(|a| a.tabs.iter().any(|t| t.opener == Some(id) || t.id == id && t.loading)) { return }
        if let Ok(w) = v.wv.cast::<ICoreWebView2_19>() { let _ = w.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW); }
        let wv = v.wv.clone();
        let _ = v.wv.ExecuteScript(&HSTRING::from(DIRTY_JS), &ExecuteScriptCompletedHandler::create(Box::new(move |_, r| {
            let hidden = tab(id, |t| { t.dirty = r != "false"; t.hidden.is_some() });
            if hidden == Some(true) && let Ok(w) = wv.cast::<ICoreWebView2_3>() {
                let _ = w.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))));
            }
            Ok(())
        })));
    }
}

fn tick() {
    let m: u64 = settings::get("discard").parse().unwrap_or(5);
    let hidden: Vec<_> = app(|a| a.tabs.iter()
        .filter_map(|t| Some((t.id, t.view.clone()?, t.hidden?.elapsed(), t.dirty))).collect());
    if hidden.is_empty() { unsafe { let _ = KillTimer(Some(hwnd()), 1); } }
    for (id, v, age, dirty) in hidden {
        let suspended = v.wv.cast::<ICoreWebView2_3>().is_ok_and(|w| get_bool(|b| unsafe { w.IsSuspended(b) }));
        if !suspended { sleep(id) }
        else if m > 0 && age >= Duration::from_secs(m * 60) && !dirty { drop_view(id) }
    }
}

fn drop_view(id: u32) {
    if let Some(Some(v)) = tab(id, |t| t.view.take()) { unsafe { let _ = v.ctl.Close(); } }
    // Without a live page the engine exits; the old environment is useless then.
    app(|a| if a.tabs.iter().all(|t| t.view.is_none() && !t.creating) { a.env = None });
    update_guard();
}

fn close_tab(index: usize) {
    let Some(id) = app(|a| a.tabs.get(index).map(|t| t.id)) else { return };
    drop_view(id);
    let (strip, left, next) = app(|a| {
        a.tabs.remove(index);
        if index < a.cur || a.cur == a.tabs.len() { a.cur = a.cur.saturating_sub(1) }
        (a.strip, a.tabs.len(), a.cur)
    });
    send(strip, TCM_DELETEITEM, index, 0);
    unsafe {
        if left == 0 { let _ = DestroyWindow(hwnd()); return }
    }
    layout();
    activate(next);
}

fn go(target: String) {
    let Some((id, view, creating)) = cur(|t| { t.url = target.clone(); (t.id, t.view.clone(), t.creating) }) else { return };
    match view {
        Some(v) => unsafe {
            if v.wv.Navigate(&HSTRING::from(real_url(&target))).is_err() { error("This address is not valid."); return }
            let _ = v.ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        },
        None if !creating => spawn(id, None),
        None => {}
    }
}

fn real_url(url: &str) -> &str { if url == SETTINGS { SETTINGS_REAL } else { url } }

fn show_title() {
    let Some((h, title)) = app(|a| a.tabs.get(a.cur).map(|t| (a.hwnd, t.title.clone()))) else { return };
    set_text(h, &if title.is_empty() { "Rusteria".into() } else { format!("{title} – Rusteria") });
}

fn set_title(id: u32, title: String) {
    let Some((strip, i, is_cur)) = app(|a| {
        let i = a.tabs.iter().position(|t| t.id == id)?;
        a.tabs[i].title = title.clone();
        Some((a.strip, i, i == a.cur))
    }) else { return };
    let mut text: Vec<u16> = title.chars().take(80).collect::<String>().encode_utf16().chain([0]).collect();
    let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
    send(strip, TCM_SETITEMW, i, &item as *const _ as isize);
    if is_cur { show_title() }
}

// ---------- Engine ----------

fn spawn(id: u32, popup: Option<Popup>) {
    tab(id, |t| t.creating = true);
    refresh();
    let (env, h) = app(|a| (a.env.clone(), a.hwnd));
    let Some(env) = env else {
        let start = app(|a| { a.waiting.push(id); !std::mem::replace(&mut a.env_loading, true) });
        if start && let Err(e) = start_engine() { engine_failed(e) }
        return;
    };
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |r, ctl| {
        if let Err(e) = r.and_then(|_| view_ready(id, ctl.ok_or_else(Error::empty)?, popup)) {
            tab(id, |t| t.creating = false);
            error(&format!("The page could not be created: {e}"));
        }
        Ok(())
    }));
    if let Err(e) = unsafe { env.CreateCoreWebView2Controller(h, &done) } {
        tab(id, |t| t.creating = false);
        error(&format!("The page could not be created: {e}"));
    }
}

fn start_engine() -> Result<()> {
    let options = CoreWebView2EnvironmentOptions::default();
    let mut args = BROWSER_ARGS.to_string();
    if !settings::on("jit") { args += " --js-flags=--jitless" }
    if !settings::on("gpu") { args += " --disable-gpu" }
    match settings::get("proxy").as_str() {
        "" => {}
        "direct" => args += " --no-proxy-server",
        p => args += &format!(" --proxy-server={p}"),
    }
    unsafe {
        options.set_additional_browser_arguments(args);
        options.set_language(settings::get("language"));
    }
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(|r, env| {
        match r.and_then(|_| env.ok_or_else(Error::empty)) {
            Ok(env) => {
                if let Ok(e) = env.cast::<ICoreWebView2Environment8>() {
                    unsafe { let _ = e.add_ProcessInfosChanged(&ProcessInfosChangedEventHandler::create(Box::new(|_, _| { update_guard(); Ok(()) })), &mut 0); }
                }
                let ids = app(|a| { a.env = Some(env); a.env_loading = false; std::mem::take(&mut a.waiting) });
                for id in ids { spawn(id, None) }
            }
            Err(e) => engine_failed(e),
        }
        Ok(())
    }));
    unsafe { CreateCoreWebView2EnvironmentWithOptions(None, &HSTRING::from(store::dir().join("engine").as_path()), &options, &done) }
}

fn engine_failed(e: Error) {
    app(|a| { a.env_loading = false; a.waiting.clear(); for t in &mut a.tabs { t.creating = false } });
    error(&format!("WebView2 could not start: {e}"));
}

fn view_ready(id: u32, ctl: ICoreWebView2Controller, popup: Option<Popup>) -> Result<()> {
    unsafe {
        let wv = ctl.CoreWebView2()?;
        let Some(url) = tab(id, |t| t.url.clone()) else {
            // The tab was closed in the meantime.
            if let Some(p) = popup { p.args.SetHandled(true)?; p.deferral.Complete()?; }
            return ctl.Close();
        };
        listen(id, &ctl, &wv)?;
        apply_settings(&ctl, &wv);
        update_guard();
        serve_settings(&wv)?;
        // Dark until the first content, or it flashes white. White afterwards: pages without a background expect it.
        set_page_color(&ctl, 20);
        let c = ctl.clone();
        wv.add_ContentLoading(&ContentLoadingEventHandler::create(Box::new(move |_, _| { set_page_color(&c, 255); Ok(()) })), &mut 0)?;
        let v = View { ctl, wv };
        tab(id, |t| { t.view = Some(v.clone()); t.creating = false; t.loading = true });
        match popup {
            Some(p) => { p.args.SetNewWindow(&v.wv)?; p.args.SetHandled(true)?; p.deferral.Complete()? }
            None => if v.wv.Navigate(&HSTRING::from(real_url(&url))).is_err() { error("This address is not valid.") },
        }
        if cur(|t| t.id) == Some(id) && !IsIconic(hwnd()).as_bool() { wake(&v) } else { sleep(id) }
        Ok(())
    }
}

/// Applies the settings to a page. Whatever the installed WebView2 version does not know is skipped.
fn apply_settings(ctl: &ICoreWebView2Controller, wv: &ICoreWebView2) {
    let on = settings::on;
    unsafe {
        let _ = ctl.SetZoomFactor(settings::get("zoom").parse::<f64>().unwrap_or(100.0) / 100.0);
        if let Ok(s) = wv.Settings() {
            let _ = s.SetAreHostObjectsAllowed(false);
            let _ = s.SetIsStatusBarEnabled(on("status_bar"));
            let _ = s.SetAreDevToolsEnabled(on("devtools"));
            let _ = s.SetIsZoomControlEnabled(on("zoom_keys"));
            if let Ok(s) = s.cast::<ICoreWebView2Settings4>() {
                let _ = s.SetIsPasswordAutosaveEnabled(on("passwords"));
                let _ = s.SetIsGeneralAutofillEnabled(on("autofill"));
            }
            if let Ok(s) = s.cast::<ICoreWebView2Settings5>() { let _ = s.SetIsPinchZoomEnabled(on("pinch")); }
            if let Ok(s) = s.cast::<ICoreWebView2Settings6>() { let _ = s.SetIsSwipeNavigationEnabled(on("swipe")); }
            if let Ok(s) = s.cast::<ICoreWebView2Settings8>() { let _ = s.SetIsReputationCheckingRequired(on("smartscreen")); }
        }
        let Ok(p) = wv.cast::<ICoreWebView2_13>().and_then(|w| w.Profile()) else { return };
        let _ = p.SetPreferredColorScheme(match settings::get("theme").as_str() {
            "light" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            "auto" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
            _ => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        });
        if let Ok(p) = p.cast::<ICoreWebView2Profile3>() {
            let _ = p.SetPreferredTrackingPreventionLevel(match settings::get("tracking").as_str() {
                "off" => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE,
                "basic" => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC,
                "balanced" => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
                _ => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
            });
        }
        // The profile remembers the folder for good, so the default must be set explicitly too.
        let mut folder = settings::get("folder");
        if folder.is_empty() && let Ok(d) = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) { folder = CoTaskMemPWSTR::from(d).to_string() }
        if !folder.is_empty() { let _ = p.SetDefaultDownloadFolderPath(&HSTRING::from(folder)); }
    }
}

/// Serves the settings page and accepts messages from it alone.
unsafe fn serve_settings(wv: &ICoreWebView2) -> Result<()> {
    let t = &mut 0i64;
    unsafe {
        #[allow(deprecated)]
        wv.AddWebResourceRequestedFilter(&HSTRING::from(format!("{SETTINGS_REAL}*")), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        wv.add_WebResourceRequested(&WebResourceRequestedEventHandler::create(Box::new(|_, args| {
            let (Some(args), Some(env)) = (args, app(|a| a.env.clone())) else { return Ok(()) };
            let page = include_str!("settings.html").replace("/*VALUES*/{}/*END*/", &settings::json());
            let headers = w!("Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; frame-ancestors 'none'");
            args.SetResponse(&env.CreateWebResourceResponse(SHCreateMemStream(Some(page.as_bytes())).as_ref(), 200, w!("OK"), headers)?)
        })), t)?;
        wv.add_WebMessageReceived(&WebMessageReceivedEventHandler::create(Box::new(|wv, args| {
            let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
            let source = get_str(|p| args.Source(p));
            if source.split('#').next() != Some(SETTINGS_REAL) { return Ok(()) }
            let text = get_str(|p| args.TryGetWebMessageAsString(p));
            let parts: Vec<&str> = text.split('\t').collect();
            match parts[..] {
                ["!reset"] => { settings::reset(); apply_everywhere(); wv.Reload() }
                ["!clear", hours, kinds] => clear_data(wv, hours.parse().unwrap_or(1), kinds),
                [key, value] => {
                    let ok = settings::set(key, value);
                    if ok { apply_everywhere() }
                    reply(&wv, key, ok)
                }
                _ => Ok(()),
            }
        })), t)
    }
}

fn reply(wv: &ICoreWebView2, key: &str, ok: bool) -> Result<()> {
    unsafe { wv.PostWebMessageAsString(&HSTRING::from(format!("{key}\t{}", ok as u8))) }
}

fn apply_everywhere() {
    update_guard();
    for v in app(|a| a.tabs.iter().filter_map(|t| t.view.clone()).collect::<Vec<_>>()) { apply_settings(&v.ctl, &v.wv) }
}

fn clear_data(wv: ICoreWebView2, hours: u64, kinds: &str) -> Result<()> {
    let mut bits = 0;
    let mut ok = true;
    for k in kinds.split(',') {
        bits |= match k {
            "history" => { ok &= store::clear_history(hours); COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY.0 }
            "cookies" => COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_DOM_STORAGE.0,
            "cache" => COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE.0,
            "passwords" => COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE.0,
            "autofill" => COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL.0,
            "site" => COREWEBVIEW2_BROWSING_DATA_KINDS_SETTINGS.0,
            _ => 0,
        };
    }
    let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS(bits);
    unsafe {
        let profile = wv.cast::<ICoreWebView2_13>()?.Profile()?.cast::<ICoreWebView2Profile2>()?;
        let page = wv.clone();
        let done = ClearBrowsingDataCompletedHandler::create(Box::new(move |r| reply(&page, "!clear", ok && r.is_ok())));
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        if hours == 0 { profile.ClearBrowsingData(kinds, &done) }
        else { profile.ClearBrowsingDataInTimeRange(kinds, now - hours as f64 * 3600.0, now, &done) }
    }
}

/// "Save as" for a waiting download.
fn ask_download() {
    while let Some((args, deferral)) = app(|a| a.downloads.pop()) {
        unsafe {
            let mut path: Vec<u16> = get_str(|p| args.ResultFilePath(p)).encode_utf16().collect();
            path.resize(path.len().max(1023) + 1, 0);
            let mut dialog = OPENFILENAMEW {
                lStructSize: size_of::<OPENFILENAMEW>() as u32, hwndOwner: hwnd(), lpstrFile: PWSTR(path.as_mut_ptr()), nMaxFile: path.len() as u32,
                Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR, ..Default::default()
            };
            let _ = if GetSaveFileNameW(&mut dialog).as_bool() { args.SetResultFilePath(PCWSTR(path.as_ptr())) } else { args.SetCancel(true) };
            let _ = deferral.Complete();
        }
    }
}

/// The page does not answer with encryption. Going on without it is the user's decision.
fn ask_http(id: u32) {
    let Some(Some(url)) = tab(id, |t| t.upgrade.take()) else { return };
    let Some(host) = url::insecure_host(&url) else { return };
    let text = format!("{host} does not offer a secure connection.\n\nOthers on the network could read or change what you see and type. Open it anyway?");
    if unsafe { MessageBoxW(Some(hwnd()), &HSTRING::from(text), w!("Rusteria"), MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2) } != IDYES { return }
    app(|a| a.http_ok.push(host));
    if let Some(Some(v)) = tab(id, |t| t.view.clone()) { unsafe { let _ = v.wv.Navigate(&HSTRING::from(url)); } }
}

fn set_page_color(ctl: &ICoreWebView2Controller, v: u8) {
    if let Ok(c) = ctl.cast::<ICoreWebView2Controller2>() {
        unsafe { let _ = c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: v, G: v, B: v }); }
    }
}

unsafe fn listen(id: u32, ctl: &ICoreWebView2Controller, wv: &ICoreWebView2) -> Result<()> {
    let t = &mut 0i64;
    unsafe {
        wv.add_SourceChanged(&SourceChangedEventHandler::create(Box::new(move |wv, _| {
            let Some(wv) = wv else { return Ok(()) };
            let mut url = get_str(|p| wv.Source(p));
            if url.starts_with(SETTINGS_REAL) { url = SETTINGS.into() }
            tab(id, |t| t.url = url.clone());
            let (is_cur, edit) = app(|a| (a.tabs.get(a.cur).is_some_and(|t| t.id == id), a.edit));
            if is_cur {
                if GetFocus() != edit { set_text(edit, &url) }
                show_star();
            }
            Ok(())
        })), t)?;
        wv.add_DocumentTitleChanged(&DocumentTitleChangedEventHandler::create(Box::new(move |wv, _| {
            if let Some(wv) = wv { set_title(id, get_str(|p| wv.DocumentTitle(p))) }
            Ok(())
        })), t)?;
        wv.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |wv, args| {
            let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
            let uri = get_str(|p| args.Uri(p));
            let own = uri.starts_with(SETTINGS_REAL);
            let mut kind = COREWEBVIEW2_NAVIGATION_KIND::default();
            if let Ok(a) = args.cast::<ICoreWebView2NavigationStartingEventArgs3>() { a.NavigationKind(&mut kind)? }
            let again = kind == COREWEBVIEW2_NAVIGATION_KIND_RELOAD || kind == COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD;
            // Only the user may open the settings, never a web page.
            if own && !again && tab(id, |t| t.url == SETTINGS) != Some(true) || url::is_network_file(&uri) { return args.SetCancel(true) }
            if settings::on("https_only") && let Some(host) = url::insecure_host(&uri) && !app(|a| a.http_ok.contains(&host)) {
                args.SetCancel(true)?;
                // Same address again: HTTPS led back to HTTP, so ask instead of looping.
                let tried = tab(id, |t| t.upgrade.replace(uri.clone())).flatten().is_some_and(|old| old == uri);
                return PostMessageW(Some(hwnd()), if tried { WM_ASK_HTTP } else { WM_UPGRADE }, WPARAM(id as usize), LPARAM(0));
            }
            tab(id, |t| t.loading = true);
            guard::expect_load();
            let s = wv.Settings()?;
            s.SetIsWebMessageEnabled(own)?;
            s.SetIsScriptEnabled(own || settings::on("javascript"))?;
            Ok(())
        })), t)?;
        wv.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            update_guard(); // a page can move to a new process while loading
            let ok = get_bool(|b| args.IsSuccess(b));
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            args.WebErrorStatus(&mut status)?;
            if ok { tab(id, |t| t.upgrade = None); }
            else if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED && tab(id, |t| t.upgrade.is_some()) == Some(true) {
                PostMessageW(Some(hwnd()), WM_ASK_HTTP, WPARAM(id as usize), LPARAM(0))?;
            }
            if ok
                && let Some((title, url)) = tab(id, |t| (t.title.clone(), t.url.clone()))
                && url.starts_with("http") { store::visit(&title, &url) }
            if tab(id, |t| { t.loading = false; t.hidden.is_some() }) == Some(true) { sleep(id) }
            Ok(())
        })), t)?;
        wv.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            if !get_bool(|b| args.IsUserInitiated(b)) && !settings::on("popups") { return args.SetHandled(true) } // popup blocker
            let real_popup = args.WindowFeatures().is_ok_and(|f| get_bool(|b| f.HasSize(b)));
            let deferral = args.GetDeferral()?;
            // Never take the address from the page: only a loaded page may appear in the address bar.
            let new = add_tab("about:blank".into(), real_popup.then_some(id));
            spawn(new, Some(Popup { args, deferral }));
            activate(app(|a| a.tabs.len() - 1));
            Ok(())
        })), t)?;
        wv.add_PermissionRequested(&PermissionRequestedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            args.PermissionKind(&mut kind)?;
            let state = match RIGHTS.iter().find(|r| r.1 == kind).map(|r| settings::get(r.0)).as_deref() {
                Some("allow") => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                Some("block") => COREWEBVIEW2_PERMISSION_STATE_DENY,
                _ => return Ok(()), // the engine asks
            };
            // Do not remember it per site, or a later change of the setting would have no effect.
            if let Ok(a) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() { a.SetSavesInProfile(false)? }
            args.SetState(state)
        })), t)?;
        wv.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&DownloadStartingEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let h = hwnd().0 as isize;
            args.DownloadOperation()?.add_StateChanged(&StateChangedEventHandler::create(Box::new(move |op, _| {
                let Some(op) = op else { return Ok(()) };
                let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                op.State(&mut state)?;
                if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED { guard::scan(h, WM_INFECTED, get_str(|p| op.ResultFilePath(p)), get_str(|p| op.Uri(p))) }
                Ok(())
            })), &mut 0)?;
            if settings::on("ask_download") {
                let deferral = args.GetDeferral()?;
                app(|a| a.downloads.push((args, deferral)));
                PostMessageW(Some(hwnd()), WM_ASK_DOWNLOAD, WPARAM(0), LPARAM(0))?;
            }
            Ok(())
        })), t)?;
        if let Ok(w) = wv.cast::<ICoreWebView2_18>() {
            w.add_LaunchingExternalUriScheme(&LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                let scheme = get_str(|p| args.Uri(p)).split(':').next().unwrap_or("").to_ascii_lowercase();
                // Windows' own schemes (ms-msdt, search-ms, ...) have been a way out of the browser more than once.
                let risky = scheme.starts_with("ms-") || scheme.starts_with("search") || ["file", "shell", "ldap", "hcp", "jar", "res"].contains(&&*scheme);
                if risky || settings::get("external") == "block" || !get_bool(|b| args.IsUserInitiated(b)) { args.SetCancel(true)? }
                Ok(())
            })), t)?;
        }
        // Close after the event, or the page would destroy itself inside its own callback.
        wv.add_WindowCloseRequested(&WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            PostMessageW(Some(hwnd()), WM_CLOSE_TAB, WPARAM(id as usize), LPARAM(0))
        })), t)?;
        wv.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(|_, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            if let Some(a) = args { a.ProcessFailedKind(&mut kind)? }
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                PostMessageW(Some(hwnd()), WM_ENGINE_DIED, WPARAM(0), LPARAM(0))?;
            }
            Ok(())
        })), t)?;
        ctl.add_AcceleratorKeyPressed(&AcceleratorKeyPressedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let (mut kind, mut vk) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0);
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vk)?;
            if (kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN)
                && let Some(cmd) = shortcut(vk as u16) {
                args.SetHandled(true)?;
                PostMessageW(Some(hwnd()), WM_COMMAND, WPARAM(cmd as usize), LPARAM(0))?;
            }
            Ok(())
        })), t)
    }
}

// ---------- Controls ----------

fn shortcut(vk: u16) -> Option<u32> {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
    Some(match (ctrl, alt, VIRTUAL_KEY(vk)) {
        (true, false, VK_T) => NEW,
        (true, false, VK_W) => CLOSE,
        (true, false, VK_L) | (false, true, VK_D) => FOCUS,
        (true, false, VK_D) => STAR,
        (true, false, VK_R) | (false, false, VK_F5) => RELOAD,
        (true, false, VK_H) => MENU,
        (true, false, VK_OEM_COMMA) => OPEN_SETTINGS,
        (true, false, VK_TAB) => if shift { PREV } else { NEXT },
        (true, false, VIRTUAL_KEY(n @ 0x31..=0x39)) => TAB_1 + (n - 0x31) as u32,
        (false, true, VK_LEFT) => BACK,
        (false, true, VK_RIGHT) => FORWARD,
        _ => return None,
    })
}

fn command(cmd: u32) {
    let (index, count, edit) = app(|a| (a.cur, a.tabs.len(), a.edit));
    if count == 0 { return }
    unsafe {
        match cmd {
            NEW => new_tab(String::new()),
            CLOSE => close_tab(index),
            BACK => if let Some(v) = cur_view() { let _ = v.wv.GoBack(); },
            FORWARD => if let Some(v) = cur_view() { let _ = v.wv.GoForward(); },
            RELOAD => match cur_view() { Some(v) => { let _ = v.wv.Reload(); } None => activate(index) },
            STAR => if let Some((title, url)) = cur(|t| (t.title.clone(), t.url.clone())) && !url.is_empty() {
                store::toggle_bookmark(&title, &url);
                show_star();
            },
            MENU => menu(),
            OPEN_SETTINGS => match app(|a| a.tabs.iter().position(|t| t.url == SETTINGS)) {
                Some(i) => activate(i),
                None => new_tab(SETTINGS.into()),
            },
            FOCUS => { let _ = SetFocus(Some(edit)); send(edit, EM_SETSEL, 0, -1); }
            NEXT => activate((index + 1) % count),
            PREV => activate((index + count - 1) % count),
            TILE_1..50 => if let Some((_, url)) = app(|a| a.tiles.get((cmd - TILE_1) as usize).cloned()) { go(url) },
            28 => activate(count - 1), // Ctrl+9 = last tab
            TAB_1..28 => activate((cmd - TAB_1) as usize),
            _ => {}
        }
    }
}

/// Filled star = the page is bookmarked.
fn show_star() {
    let Some(url) = cur(|t| t.url.clone()) else { return };
    let on = store::read(store::BOOKMARKS).iter().any(|(_, u)| *u == url);
    if app(|a| std::mem::replace(&mut a.starred, on)) != on && let Ok(b) = unsafe { GetDlgItem(Some(hwnd()), STAR as i32) } {
        set_text(b, if on { "Remove bookmark" } else { "Bookmark" });
        unsafe { let _ = InvalidateRect(Some(b), None, false); }
    }
}

fn menu() {
    let h = hwnd();
    let marks = store::read(store::BOOKMARKS);
    let mut history = store::read(store::HISTORY);
    history.reverse();
    history.truncate(30);
    let label = |(title, url): &(String, String)| {
        let s: String = if title.is_empty() { url } else { title }.chars().take(60).collect();
        HSTRING::from(s.replace('&', "&&"))
    };
    let pick = unsafe {
        let (Ok(main), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else { return };
        for (i, m) in marks.iter().take(100).enumerate() { let _ = AppendMenuW(main, MF_STRING, M_BOOKMARK as usize + i, &label(m)); }
        if marks.is_empty() { let _ = AppendMenuW(main, MF_GRAYED, 0, w!("No bookmarks (Ctrl+D)")); }
        for (i, m) in history.iter().enumerate() { let _ = AppendMenuW(sub, MF_STRING, M_HISTORY as usize + i, &label(m)); }
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(sub, MF_STRING, M_CLEAR as usize, w!("Clear history"));
        let _ = AppendMenuW(main, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(main, MF_POPUP, sub.0 as usize, w!("History"));
        let _ = AppendMenuW(main, MF_STRING, OPEN_SETTINGS as usize, w!("Settings\tCtrl+,"));
        let mut r = RECT::default();
        if let Ok(b) = GetDlgItem(Some(h), MENU as i32) { let _ = GetWindowRect(b, &mut r); }
        let pick = TrackPopupMenu(main, TPM_RETURNCMD | TPM_RIGHTALIGN, r.right, r.bottom, None, h, None).0 as u32;
        let _ = DestroyMenu(main);
        pick
    };
    let hit = match pick {
        M_CLEAR => { store::clear_history(0); return }
        OPEN_SETTINGS => return command(OPEN_SETTINGS),
        M_HISTORY.. => history.get((pick - M_HISTORY) as usize),
        M_BOOKMARK.. => marks.get((pick - M_BOOKMARK) as usize),
        _ => None,
    };
    if let Some((_, url)) = hit { go(url.clone()) }
}

// ---------- Window ----------

fn px(v: i32) -> i32 { v * unsafe { GetDpiForWindow(hwnd()) } as i32 / 96 }

fn page_rect() -> RECT {
    let mut r = RECT::default();
    unsafe { let _ = GetClientRect(hwnd(), &mut r); }
    r.top = px(BAR).min(r.bottom);
    r
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT { RECT { left: x, top: y, right: x + w, bottom: y + h } }
fn width(r: &RECT) -> i32 { r.right - r.left }

/// Empty tab: the program draws the start page itself instead of loading a web page.
fn is_start() -> bool { cur(|t| t.url.is_empty() && t.view.is_none() && !t.creating) == Some(true) }

fn load_tiles() {
    let mut all = if is_start() && settings::on("show_bookmarks") { store::read(store::BOOKMARKS) } else { vec![] };
    all.truncate(TILES);
    for (i, (title, _)) in all.iter().enumerate() {
        if let Ok(b) = unsafe { GetDlgItem(Some(hwnd()), (TILE_1 as usize + i) as i32) } { set_text(b, title) }
    }
    app(|a| a.tiles = all);
}

fn refresh() {
    layout();
    unsafe {
        let _ = InvalidateRect(Some(hwnd()), None, false);
        // Memory figure: only measure while the start page is visible.
        if is_start() && settings::on("show_memory") { SetTimer(Some(hwnd()), 2, 5000, None); } else { let _ = KillTimer(Some(hwnd()), 2); }
    }
}

/// Process ids of the engine.
fn engine_processes() -> Vec<u32> {
    let Some(env) = app(|a| a.env.clone()) else { return vec![] };
    let list = || -> Result<Vec<u32>> {
        unsafe {
            let list = env.cast::<ICoreWebView2Environment8>()?.GetProcessInfos()?;
            let (mut n, mut all) = (0, vec![]);
            list.Count(&mut n)?;
            for i in 0..n {
                let mut pid = 0;
                list.GetValueAtIndex(i)?.ProcessId(&mut pid)?;
                all.push(pid as u32);
            }
            Ok(all)
        }
    };
    list().unwrap_or_default()
}

/// Tells the memory guard which processes exist and whether it should act.
fn update_guard() { guard::watch(engine_processes(), settings::on("memory_limit")) }

/// Start page: left edge, width and top of the search field. Everything aligns to this edge.
fn start_column() -> (i32, i32, i32) {
    let p = page_rect();
    let w = (p.right - px(48)).clamp(0, px(640));
    let head = if settings::on("show_memory") { px(104) } else { 0 };
    ((p.right - w) / 2, w, p.top + ((p.bottom - p.top - px(440)) / 3).max(px(24)) + head)
}

/// Round frame of the address bar, the input field sits inside. Larger and centred on the start page.
fn field_rect() -> RECT {
    if is_start() {
        let (x, w, y) = start_column();
        rect(x, y, w, px(48))
    } else { rect(px(120), px(44), (page_rect().right - px(204)).max(0), px(32)) }
}

fn layout() {
    let (h, strip, edit, n) = app(|a| (a.hwnd, a.strip, a.edit, a.tabs.len().max(1) as i32));
    let r = page_rect();
    let tab_w = ((r.right - px(60)) / n).clamp(px(48), px(210));
    let strip_w = (tab_w * n + px(8)).min(r.right - px(48)).max(0);
    send(strip, TCM_SETITEMSIZE, 0, (px(32) << 16 | tab_w) as isize);
    unsafe {
        let _ = MoveWindow(strip, px(4), px(4), strip_w, px(36), true);
        let place = |id: u32, x: i32, y: i32| if let Ok(b) = GetDlgItem(Some(h), id as i32) { let _ = MoveWindow(b, x, y, px(32), px(32), true); };
        place(BACK, px(8), px(44));
        place(FORWARD, px(44), px(44));
        place(RELOAD, px(80), px(44));
        place(STAR, r.right - px(76), px(44));
        place(MENU, r.right - px(40), px(44));
        let start = is_start();
        for id in [BACK, FORWARD, RELOAD, STAR] { if let Ok(b) = GetDlgItem(Some(h), id as i32) { let _ = ShowWindow(b, if start { SW_HIDE } else { SW_SHOW }); } }
        let (x, w, y) = start_column();
        let (half, count) = ((w - px(8)) / 2, app(|a| a.tiles.len()));
        for i in 0..TILES {
            let Ok(b) = GetDlgItem(Some(h), (TILE_1 as usize + i) as i32) else { continue };
            let top = y + px(108) + (i / 2) as i32 * px(40);
            let _ = MoveWindow(b, x + (i % 2) as i32 * (half + px(8)), top, half, px(36), true);
            let _ = ShowWindow(b, if start && i < count && top + px(36) <= r.bottom { SW_SHOW } else { SW_HIDE });
        }
        place(NEW, px(8) + strip_w, px(4));
        let f = field_rect();
        let (left, high) = if start { (px(48), px(24)) } else { (px(12), px(20)) };
        send(edit, WM_SETFONT, app(|a| if start { a.medium } else { a.font }).0 as usize, 1);
        let _ = MoveWindow(edit, f.left + left, (f.top + f.bottom - high) / 2, (width(&f) - left - px(20)).max(0), high, true);
    }
    if let Some(v) = cur_view() { unsafe { let _ = v.ctl.SetBounds(r); } }
}

fn set_font() {
    unsafe {
        let make = |size: i32, name: PCWSTR, q: FONT_QUALITY| CreateFontW(-px(size), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, q, 0, name);
        let new = [
            make(14, w!("Segoe UI"), CLEARTYPE_QUALITY),
            // Icons and large type without ClearType: no coloured edges.
            make(16, w!("Segoe MDL2 Assets"), ANTIALIASED_QUALITY),
            make(10, w!("Segoe MDL2 Assets"), ANTIALIASED_QUALITY),
            make(48, w!("Segoe UI"), ANTIALIASED_QUALITY),
            make(16, w!("Segoe UI"), CLEARTYPE_QUALITY),
        ];
        let old = app(|a| [
            std::mem::replace(&mut a.font, new[0]), std::mem::replace(&mut a.icons, new[1]),
            std::mem::replace(&mut a.small_icons, new[2]), std::mem::replace(&mut a.big, new[3]),
            std::mem::replace(&mut a.medium, new[4]),
        ]);
        layout(); // gives the input field the new font
        for f in old { let _ = DeleteObject(f.into()); }
    }
}

// ---------- Looks ----------

/// Dark title bar in the colour of the gradient and dark menus. Older Windows versions ignore it.
fn dark_window(h: HWND) {
    unsafe {
        // Loaded by hand from System32: as a normal import, a planted dwmapi.dll next to the exe would win.
        let system = |name: PCWSTR| LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32);
        type Set = extern "system" fn(HWND, u32, *const u32, u32) -> i32;
        let dwm: Option<Set> = system(w!("dwmapi.dll")).ok().and_then(|l| GetProcAddress(l, s!("DwmSetWindowAttribute"))).map(|f| std::mem::transmute(f));
        let set = |a: DWMWINDOWATTRIBUTE, v: u32| if let Some(f) = dwm { f(h, a.0 as u32, &v, 4); };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        set(DWMWA_CAPTION_COLOR, colorref(TOP).0);
        set(DWMWA_TEXT_COLOR, colorref(SECOND).0);
        // Undocumented, but the only way to dark Win32 menus: SetPreferredAppMode(ForceDark).
        if let Ok(lib) = system(w!("uxtheme.dll")) && let Some(f) = GetProcAddress(lib, PCSTR(135 as _)) {
            let f: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(2);
        }
    }
}

fn backdrop(c: &mut Canvas) {
    let mut r = RECT::default();
    unsafe { let _ = GetClientRect(hwnd(), &mut r); }
    c.background(r.bottom);
}

fn paint_window(h: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(h, &mut ps) };
    let (font, big, icons, edit) = app(|a| (a.font, a.big, a.icons, a.edit));
    let (page, field, start) = (page_rect(), field_rect(), is_start());
    let focus = unsafe { GetFocus() } == edit;
    let (used, marks) = (start && settings::on("show_memory"), app(|a| !a.tiles.is_empty()));
    let used = if used { guard::memory(&engine_processes()) } else { None };
    let open = app(|a| a.tabs.iter().filter(|t| t.view.is_some()).count());
    paint(dc, POINT { x: ps.rcPaint.left, y: ps.rcPaint.top }, ps.rcPaint, |c| {
        backdrop(c);
        // Hairline, in the accent colour when focused
        c.round(rect(field.left - px(1), field.top - px(1), width(&field) + px(2), field.bottom - field.top + px(2)), px(if start { 11 } else { 9 }),
            if focus { ACCENT } else { LIGHT }, if focus { 1.0 } else { 0.08 });
        c.round(field, px(if start { 10 } else { 8 }), FIELD, 1.0);
        if !start {
            c.round(rect(0, px(BAR) - 1, page.right, 1), 0, LIGHT, 0.08);
            return c.text(font, "Loading page", page, SECOND, DT_CENTER);
        }
        let (x, w, y) = start_column();
        if let Some(bytes) = used {
            c.text(big, &format!("{:.1} MB", bytes as f64 / 1048576.0), rect(x - px(2), y - px(104), w, px(56)), TEXT, DT_LEFT);
            let what = match open { 0 => "Memory in use, no page loaded".into(), 1 => "Memory in use, 1 page loaded".into(), n => format!("Memory in use, {n} pages loaded") };
            c.text(font, &what, rect(x, y - px(44), w, px(20)), SECOND, DT_LEFT);
        }
        c.text(icons, "\u{E721}", rect(field.left + px(16), field.top, px(20), px(48)), MUTED, DT_LEFT);
        if !settings::on("show_bookmarks") { return }
        c.text(font, if marks { "Bookmarks" } else { "No bookmarks yet" }, rect(x, y + px(80), w, px(20)), if marks { SECOND } else { TEXT }, DT_LEFT);
        if !marks { c.text(font, "Ctrl+D on a page puts it here", rect(x, y + px(104), w, px(20)), MUTED, DT_LEFT) }
    });
    unsafe { let _ = EndPaint(h, &ps); }
}

fn paint_button(d: &DRAWITEMSTRUCT) {
    if (TILE_1..TILE_1 + TILES as u32).contains(&d.CtlID) { return paint_tile(d) }
    let Some((_, _, icon)) = BUTTONS.iter().find(|b| b.0 == d.CtlID) else { return };
    let (font, hover, starred) = app(|a| (a.icons, a.hover == d.hwndItem, a.starred && d.CtlID == STAR));
    let r = in_window(d.hwndItem);
    paint(d.hDC, POINT::default(), r, |c| {
        backdrop(c);
        let pressed = d.itemState.0 & ODS_SELECTED.0 != 0;
        if hover || pressed { c.round(r, px(8), LIGHT, if pressed { 0.12 } else { 0.08 }) }
        c.text(font, if starred { "\u{E735}" } else { icon }, r, if starred { ACCENT } else { SECOND }, DT_CENTER);
    });
}

/// Row of the bookmark list: title on the left, address muted on the right.
fn paint_tile(d: &DRAWITEMSTRUCT) {
    let i = (d.CtlID - TILE_1) as usize;
    let Some(((title, url), font, hover)) = app(|a| Some((a.tiles.get(i)?.clone(), a.font, a.hover == d.hwndItem))) else { return };
    let r = in_window(d.hwndItem);
    let host = url.split("://").nth(1).unwrap_or(&url).split('/').next().unwrap_or("").trim_start_matches("www.");
    paint(d.hDC, POINT::default(), r, |c| {
        backdrop(c);
        c.round(r, px(8), LIGHT, if d.itemState.0 & ODS_SELECTED.0 != 0 { 0.12 } else if hover { 0.08 } else { 0.04 });
        let middle = r.left + width(&r) * 6 / 10;
        c.text(font, &title, RECT { left: r.left + px(12), right: middle - px(8), ..r }, TEXT, DT_END_ELLIPSIS);
        c.text(font, host, RECT { left: middle, right: r.right - px(12), ..r }, MUTED, DT_RIGHT | DT_END_ELLIPSIS);
    });
}

fn in_window(child: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(child, &mut r);
        let mut p = POINT::default();
        let _ = MapWindowPoints(Some(child), Some(hwnd()), std::slice::from_mut(&mut p));
        rect(p.x, p.y, r.right, r.bottom)
    }
}

fn tab_rect(strip: HWND, i: usize) -> RECT {
    let mut r = RECT::default();
    send(strip, TCM_GETITEMRECT, i, &mut r as *mut _ as isize);
    rect(r.left, 0, width(&r) - px(4), px(32))
}
/// Close box in the tab; very narrow tabs have none (middle click and Ctrl+W still work).
fn close_rect(t: RECT) -> RECT { if width(&t) < px(80) { RECT::default() } else { rect(t.right - px(28), t.top + px(6), px(20), px(20)) } }
fn inside(r: RECT, p: POINT) -> bool { unsafe { PtInRect(&r, p).as_bool() } }

fn paint_tabs(strip: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(strip, &mut ps) };
    let (font, icons, cur, titles, mouse) = app(|a| (a.font, a.small_icons, a.cur,
        a.tabs.iter().map(|t| t.title.clone()).collect::<Vec<_>>(), (a.hover == strip).then_some(a.mouse)));
    let at = in_window(strip);
    let shift = |r: RECT| rect(r.left + at.left, r.top + at.top, width(&r), r.bottom - r.top);
    paint(dc, POINT::default(), at, |c| {
        backdrop(c);
        for (i, title) in titles.iter().enumerate() {
            let (t, over) = (tab_rect(strip, i), mouse.is_some_and(|m| inside(tab_rect(strip, i), m)));
            let (x, close) = (shift(t), close_rect(t));
            if i == cur { c.round(x, px(8), LIGHT, 0.10) } else if over { c.round(x, px(8), LIGHT, 0.05) }
            let has_close = width(&close) > 0;
            let label = RECT { left: x.left + px(12), right: x.right - px(if has_close { 32 } else { 6 }), ..x };
            c.text(font, if title.is_empty() { "New tab" } else { title }, label, if i == cur { TEXT } else { SECOND }, DT_END_ELLIPSIS);
            if has_close && (i == cur || over) {
                if mouse.is_some_and(|m| inside(close, m)) { c.round(shift(close), px(4), LIGHT, 0.12) }
                c.text(icons, "\u{E8BB}", shift(close), SECOND, DT_CENTER);
            }
        }
    });
    unsafe { let _ = EndPaint(strip, &ps); }
}

/// Adds hover to buttons and tab strip; the tab strip is drawn entirely by us.
extern "system" fn control_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    let strip = app(|a| a.strip);
    unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT if h == strip => { paint_tabs(h); return LRESULT(0) }
            WM_LBUTTONDOWN if h == strip => {
                let hit = app(|a| a.tabs.iter().map(|t| t.id).collect::<Vec<_>>()).into_iter().enumerate()
                    .find(|(i, _)| inside(close_rect(tab_rect(h, *i)), point(l)));
                if let Some((_, id)) = hit {
                    let _ = PostMessageW(Some(hwnd()), WM_CLOSE_TAB, WPARAM(id as usize), LPARAM(0));
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let entered = app(|a| { a.mouse = point(l); std::mem::replace(&mut a.hover, h) }) != h;
                if entered {
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 });
                }
                if entered || h == strip { let _ = InvalidateRect(Some(h), None, false); }
            }
            WM_MOUSELEAVE => {
                app(|a| if a.hover == h { a.hover = HWND::default() });
                let _ = InvalidateRect(Some(h), None, false);
            }
            _ => {}
        }
        DefSubclassProc(h, msg, w, l)
    }
}

fn point(l: LPARAM) -> POINT { POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16) as i16 as i32 } }

extern "system" fn wndproc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => paint_window(h),
            WM_ERASEBKGND => return LRESULT(1),
            WM_DRAWITEM => paint_button(&*(l.0 as *const DRAWITEMSTRUCT)),
            WM_CTLCOLOREDIT => {
                let dc = HDC(w.0 as _);
                SetTextColor(dc, colorref(TEXT));
                SetBkColor(dc, colorref(FIELD));
                return LRESULT(app(|a| a.field).0 as isize);
            }
            // Focus change in the input field: redraw the frame.
            WM_COMMAND if l.0 != 0 && HWND(l.0 as _) == app(|a| a.edit) => {
                if matches!((w.0 >> 16) as u32, EN_SETFOCUS | EN_KILLFOCUS) {
                    let mut f = field_rect();
                    let _ = InflateRect(&mut f, px(2), px(2));
                    let _ = InvalidateRect(Some(h), Some(&f), false);
                }
            }
            WM_COMMAND => command((w.0 & 0xffff) as u32),
            WM_NOTIFY if (*(l.0 as *const NMHDR)).code == TCN_SELCHANGE => {
                activate(send(app(|a| a.strip), TCM_GETCURSEL, 0, 0) as usize)
            }
            WM_SIZE if w.0 == SIZE_MINIMIZED as usize => { if let Some(id) = cur(|t| t.id) { sleep(id) } }
            WM_SIZE => {
                layout();
                // Back from minimised: wake up or reload.
                if cur(|t| t.hidden.is_some()) == Some(true) { activate(app(|a| a.cur)) }
            }
            WM_MOVE => if let Some(v) = cur_view() { let _ = v.ctl.NotifyParentWindowPositionChanged(); },
            WM_DPICHANGED => {
                let r = *(l.0 as *const RECT);
                set_font();
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_TIMER if w.0 == 2 => if !IsIconic(h).as_bool() {
                let (x, w, y) = start_column();
                let _ = InvalidateRect(Some(h), Some(&rect(x - px(2), y - px(104), w, px(80))), false);
            },
            WM_INFECTED => for file in guard::take_infected() { error(&format!("{file}\n\nThis download was blocked because the virus scanner found a threat in it.")) },
            WM_ASK_DOWNLOAD => ask_download(),
            WM_UPGRADE => if let Some((Some(url), Some(v))) = tab(w.0 as u32, |t| (t.upgrade.clone(), t.view.clone())) {
                let _ = v.wv.Navigate(&HSTRING::from(format!("https://{}", &url[7..])));
            },
            WM_ASK_HTTP => ask_http(w.0 as u32),
            WM_TIMER => tick(),
            WM_CLOSE_TAB => if let Some(i) = app(|a| a.tabs.iter().position(|t| t.id as usize == w.0)) { close_tab(i) },
            WM_ENGINE_DIED => {
                // Do not reload automatically: a crashing page would loop forever. F5 reloads.
                let dead = app(|a| {
                    if a.env.take().is_none() { return vec![] }
                    a.tabs.iter_mut().filter_map(|t| { t.creating = false; t.view.take() }).collect::<Vec<_>>()
                });
                update_guard();
                if !dead.is_empty() { drop(dead); error("The engine crashed. Press F5 to reload the page.") }
            }
            WM_DESTROY => {
                save_session();
                let views: Vec<_> = app(|a| a.tabs.drain(..).filter_map(|t| t.view).collect());
                for v in views { let _ = v.ctl.Close(); }
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(h, msg, w, l),
        }
    }
    LRESULT(0)
}

fn to_url(text: &str) -> String { url::to_url(text, &settings::get("search")) }

/// Only the first tab loads right away, the others when clicked.
fn open_start_pages() {
    let pages = match settings::get("start").as_str() {
        "last" => store::read(store::SESSION),
        "pages" => settings::get("start_pages").split_whitespace().map(|u| { let u = to_url(u); (u.clone(), u) }).collect(),
        _ => vec![],
    };
    if pages.is_empty() { return new_tab(String::new()) }
    for (title, url) in pages { let id = add_tab(url, None); set_title(id, title) }
    activate(0);
}

fn save_session() {
    let all: Vec<_> = app(|a| a.tabs.iter().filter(|t| !t.url.is_empty()).map(|t| (t.title.clone(), t.url.clone())).collect());
    // If every tab was closed one by one, the session is meant to be empty.
    store::write(store::SESSION, &all);
}

/// Closes ways to slip foreign code or engine parameters into the program. Runs before everything else.
fn harden() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        let policy = |kind, flags: u32| { let _ = SetProcessMitigationPolicy(kind, &flags as *const _ as _, 4); };
        policy(ProcessImageLoadPolicy, 0b111); // no DLLs from the network or low-trust sources, System32 first
        policy(ProcessExtensionPointDisablePolicy, 1); // no injected legacy hooks
        // WebView2 reads these and could be told to drop its sandbox. Debug builds keep them for the tests.
        #[cfg(not(debug_assertions))]
        for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_string_lossy().to_ascii_uppercase().starts_with("WEBVIEW2_")) { std::env::remove_var(name) }
    }
}

fn main() -> Result<()> {
    harden();
    unsafe {
        if IsUserAnAdmin().as_bool() && MessageBoxW(None, w!("Rusteria is running as administrator. A break-in through a web page would then control the whole computer.\n\nContinue anyway?"),
            w!("Rusteria"), MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2) != IDYES { return Ok(()) }
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("Rusteria");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class,
            hIcon: LoadIconW(Some(inst), PCWSTR(1 as _))?, hCursor: LoadCursorW(None, IDC_ARROW)?, style: CS_HREDRAW | CS_VREDRAW,
            ..Default::default()
        });
        let h = CreateWindowExW(Default::default(), class, w!("Rusteria"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, 1100, 750, None, None, Some(inst), None)?;
        let child = |class: PCWSTR, text: PCWSTR, style: u32, id: u32| CreateWindowExW(Default::default(), class, text,
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), 0, 0, 0, 0, Some(h), Some(HMENU(id as usize as _)), Some(inst), None);
        let strip = child(WC_TABCONTROLW, w!(""), WS_CLIPSIBLINGS.0 | TCS_FIXEDWIDTH, 0)?;
        for (id, text, _) in BUTTONS {
            let _ = SetWindowSubclass(child(w!("BUTTON"), text, WS_TABSTOP.0 | BS_OWNERDRAW as u32, id)?, Some(control_proc), 1, 0);
        }
        for i in 0..TILES as u32 {
            // Starts hidden; layout() shows the rows only on the start page.
            let _ = SetWindowSubclass(child(w!("BUTTON"), w!(""), WS_TABSTOP.0 | BS_OWNERDRAW as u32, TILE_1 + i)?, Some(control_proc), 1, 0);
        }
        let _ = SetWindowSubclass(strip, Some(control_proc), 1, 0);
        let edit = child(w!("EDIT"), w!(""), WS_TABSTOP.0 | ES_AUTOHSCROLL as u32, 0)?;
        app(|a| { a.hwnd = h; a.strip = strip; a.edit = edit; a.field = CreateSolidBrush(colorref(FIELD)) });
        send(edit, EM_SETCUEBANNER, 1, w!("Search or address").0 as isize);
        dark_window(h);
        let _ = SetWindowPos(h, None, 0, 0, px(1100), px(750), SWP_NOMOVE | SWP_NOZORDER);
        set_font();
        layout();
        let _ = ShowWindow(h, SW_SHOWDEFAULT);
        let start: Vec<String> = std::env::args().skip(1).map(|a| to_url(&a)).collect();
        for u in &start { new_tab(u.clone()) }
        if start.is_empty() { open_start_pages() }

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == WM_MBUTTONUP && m.hwnd == strip {
                let mut hit = TCHITTESTINFO { pt: point(m.lParam), ..Default::default() };
                let i = send(strip, TCM_HITTEST, 0, &mut hit as *mut _ as isize);
                if i >= 0 { close_tab(i as usize) }
                continue;
            }
            if m.message == WM_KEYDOWN || m.message == WM_SYSKEYDOWN {
                if m.hwnd == edit && m.wParam.0 == VK_RETURN.0 as usize {
                    let mut buf = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
                    let n = GetWindowTextW(edit, &mut buf) as usize;
                    let text = String::from_utf16_lossy(&buf[..n]);
                    if !text.trim().is_empty() { go(to_url(&text)) }
                    continue;
                }
                if let Some(cmd) = shortcut(m.wParam.0 as u16) { command(cmd); continue }
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}
