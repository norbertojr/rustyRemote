//! RDP inside a tab: hosts the Windows RDP ActiveX control (as mRemoteNG does) in a child window
//! that the UI positions over the tab area each frame.
use crate::model::{Quality, RdpOptions, Sound};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use std::{cell::Cell, ffi::c_void, sync::OnceLock};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW,
    RGN_DIFF, RedrawWindow, SetWindowRgn,
};
use windows::Win32::System::Com::{
    DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS,
    IDispatch,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Ole::{DISPID_PROPERTYPUT, OleInitialize};
use windows::Win32::System::Variant::{
    VARIANT, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_I2, VT_I4, VariantClear,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPSIBLINGS,
};
use windows::Win32::UI::WindowsAndMessaging::{WM_NCDESTROY, WM_SETCURSOR};
use windows::core::{
    BOOL, BSTR, Error, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Result, s, w,
};

/// "Microsoft RDP Client Control - version 10" (NotSafeForScripting variant, so the password can be set).
const RDP_CLSID: PCWSTR = w!("{8B918B82-7985-4C24-89DF-C33AD2BBFBCD}");
/// Wait for the window to stop changing size before asking the server for a new resolution.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(400);
const IID_NON_SCRIPTABLE3: GUID = GUID::from_u128(0xB3378D90_0728_45C7_8ED7_B6159FB92219);
/// vtable slot of IMsRdpClientNonScriptable3::put_EnableCredSspSupport (NLA); test checks it against the typelib.
const SLOT_ENABLE_CREDSSP: usize = 23;

type AtlAxGetControl = unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT;

fn atl() -> std::result::Result<AtlAxGetControl, String> {
    static ATL: OnceLock<std::result::Result<usize, String>> = OnceLock::new();
    let addr = ATL.get_or_init(|| unsafe {
        // Already initialized by winit is fine (S_FALSE).
        let _ = OleInitialize(None);
        // System32 only: avoids loading a planted atl.dll from the app folder.
        let lib = LoadLibraryExW(w!("atl.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|e| e.to_string())?;
        let init = GetProcAddress(lib, s!("AtlAxWinInit")).ok_or("AtlAxWinInit missing")?;
        let init: unsafe extern "system" fn() -> BOOL = std::mem::transmute(init);
        init().ok().map_err(|e| e.to_string())?;
        let get = GetProcAddress(lib, s!("AtlAxGetControl")).ok_or("AtlAxGetControl missing")?;
        Ok(get as usize)
    });
    addr.clone()
        .map(|a| unsafe { std::mem::transmute::<usize, AtlAxGetControl>(a) })
}

/// The RDP control's inner windows ask their parents for a cursor first, and winit (the main window)
/// answers with egui's last cursor (e.g. the sidebar's resize arrow), which then sticks over the
/// remote desktop. Answering "not handled" here lets the control show the remote cursor.
unsafe extern "system" fn own_cursor(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_SETCURSOR && wp.0 != hwnd.0 as usize {
            return LRESULT(0);
        }
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(own_cursor), id);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

enum Arg<'a> {
    Str(&'a str),
    Int(i32),
    Bool(bool),
}

fn variant(a: Arg) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        match a {
            Arg::Str(s) => {
                inner.vt = VT_BSTR;
                inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(s));
            }
            Arg::Int(i) => {
                inner.vt = VT_I4;
                inner.Anonymous.lVal = i;
            }
            Arg::Bool(b) => {
                inner.vt = VT_BOOL;
                inner.Anonymous.boolVal = VARIANT_BOOL(if b { -1 } else { 0 });
            }
        }
    }
    v
}

/// Late-bound IDispatch call. The caller owns the returned VARIANT and must VariantClear it.
fn invoke(d: &IDispatch, name: &str, flags: DISPATCH_FLAGS, args: Vec<Arg>) -> Result<VARIANT> {
    let name = HSTRING::from(name);
    let mut id = 0;
    let mut out = VARIANT::default();
    unsafe {
        d.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(name.as_ptr()), 1, 0, &mut id)?;
        // IDispatch takes positional arguments last-to-first.
        let mut args: Vec<VARIANT> = args.into_iter().rev().map(variant).collect();
        let mut named = DISPID_PROPERTYPUT;
        let put = flags == DISPATCH_PROPERTYPUT;
        let params = DISPPARAMS {
            rgvarg: args.as_mut_ptr(),
            rgdispidNamedArgs: if put {
                &mut named
            } else {
                std::ptr::null_mut()
            },
            cArgs: args.len() as u32,
            cNamedArgs: put as u32,
        };
        let r = d.Invoke(
            id,
            &GUID::zeroed(),
            0,
            flags,
            &params,
            Some(&mut out),
            None,
            None,
        );
        for a in &mut args {
            let _ = VariantClear(a);
        }
        r?;
    }
    Ok(out)
}

fn put(d: &IDispatch, name: &str, a: Arg) -> Result<()> {
    let mut v = invoke(d, name, DISPATCH_PROPERTYPUT, vec![a])?;
    unsafe { VariantClear(&mut v) }
}

fn call(d: &IDispatch, name: &str, args: Vec<Arg>) -> Result<()> {
    let mut v = invoke(d, name, DISPATCH_METHOD, args)?;
    unsafe { VariantClear(&mut v) }
}

fn get_int(d: &IDispatch, name: &str) -> Result<i32> {
    let mut v = invoke(d, name, DISPATCH_PROPERTYGET, vec![])?;
    unsafe {
        let inner = &*v.Anonymous.Anonymous;
        let n = match inner.vt {
            VT_I2 => inner.Anonymous.iVal as i32,
            VT_I4 => inner.Anonymous.lVal,
            _ => 0,
        };
        let _ = VariantClear(&mut v);
        Ok(n)
    }
}

fn get_dispatch(d: &IDispatch, name: &str) -> Result<IDispatch> {
    let mut v = invoke(d, name, DISPATCH_PROPERTYGET, vec![])?;
    unsafe {
        let inner = &*v.Anonymous.Anonymous;
        let disp = if inner.vt == VT_DISPATCH {
            (*inner.Anonymous.pdispVal).clone()
        } else {
            None
        };
        let _ = VariantClear(&mut v);
        disp.ok_or_else(|| Error::new(HRESULT(-1), format!("{name} is not an object")))
    }
}

/// Redirections and input options. Newer settings live on later interfaces; on an older control a
/// missing property is skipped so the connection still works (test checks the names exist).
fn apply_options(ctl: &IDispatch, adv: &IDispatch, o: &RdpOptions) {
    let adv9 = get_dispatch(ctl, "AdvancedSettings9").unwrap_or_else(|_| adv.clone());
    let _ = put(&adv9, "RedirectClipboard", Arg::Bool(o.clipboard));
    let _ = put(&adv9, "RedirectDrives", Arg::Bool(o.drives));
    let _ = put(&adv9, "RedirectPrinters", Arg::Bool(o.printers));
    let _ = put(&adv9, "ConnectToAdministerServer", Arg::Bool(o.console));
    if let Ok(sec) = get_dispatch(ctl, "SecuredSettings2") {
        // KeyboardHookMode: 0 = keep on this PC, 1 = always send to the remote session.
        let _ = put(&sec, "KeyboardHookMode", Arg::Int(o.key_combos as i32));
        // AudioRedirectionMode: 0 = play here, 1 = leave on the remote, 2 = do not play.
        let audio = match o.sound {
            Sound::Local => 0,
            Sound::Remote => 1,
            Sound::Off => 2,
        };
        let _ = put(&sec, "AudioRedirectionMode", Arg::Int(audio));
    }
    // NetworkConnectionType: 7 = detect, 2 = slow broadband, 6 = LAN. PerformanceFlags: 0x2F turns
    // off wallpaper, window drag, menu animation, themes and cursor shadow; 0x180 turns on font
    // smoothing and desktop composition.
    let (net, depth, flags) = match o.quality {
        Quality::Auto => (7, None, None),
        Quality::Speed => (2, Some(16), Some(0x2F)),
        Quality::Best => (6, Some(32), Some(0x180)),
    };
    let _ = put(&adv9, "NetworkConnectionType", Arg::Int(net));
    if let Some(d) = depth {
        let _ = put(ctl, "ColorDepth", Arg::Int(d));
    }
    if let Some(f) = flags {
        let _ = put(&adv9, "PerformanceFlags", Arg::Int(f));
    }
}

pub struct RdpSession {
    hwnd: HWND,
    ctl: IDispatch,
    last: Cell<Option<[i32; 4]>>,
    /// Remote desktop size last requested (physical pixels).
    size: Cell<(i32, i32)>,
    /// New size waiting for the debounce before it is sent to the server.
    pending: Cell<Option<(i32, i32, Instant)>>,
    /// Size to reconnect at once the resize disconnect completes.
    reconnect_to: Cell<Option<(i32, i32)>>,
    /// Areas (x, y, w, h in the session's pixels) hidden so egui can draw over them.
    holes: std::cell::RefCell<Vec<[i32; 4]>>,
    /// When the session was first seen connected since the last (re)connect, and refreshes done since.
    connected_at: Cell<Option<Instant>>,
    refreshed: Cell<usize>,
}

impl RdpSession {
    /// `parent` is the main window HWND, `rect` is [x, y, w, h] in physical pixels.
    pub fn connect(
        parent: isize,
        rect: [i32; 4],
        host: &str,
        port: u16,
        user: &str,
        domain: &str,
        pw: Option<&str>,
        opts: &RdpOptions,
    ) -> Result<Self> {
        let get_control = atl().map_err(|e| Error::new(HRESULT(-1), e))?;
        let [x, y, w, h] = rect;
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("AtlAxWin"),
                RDP_CLSID,
                WS_CHILD | WS_CLIPSIBLINGS,
                x,
                y,
                w,
                h,
                Some(HWND(parent as _)),
                None,
                None,
                None,
            )?;
            let _ = SetWindowSubclass(hwnd, Some(own_cursor), 1, 0);
            let mut raw = std::ptr::null_mut();
            if let Err(e) = get_control(hwnd, &mut raw).ok() {
                let _ = DestroyWindow(hwnd);
                return Err(e);
            }
            let unk = IUnknown::from_raw(raw);
            // From here Drop destroys the window on any error.
            let s = RdpSession {
                hwnd,
                ctl: unk.cast()?,
                last: Cell::new(None),
                size: Cell::new((w, h)),
                pending: Cell::new(None),
                reconnect_to: Cell::new(None),
                holes: Default::default(),
                connected_at: Cell::new(None),
                refreshed: Cell::new(0),
            };
            put(&s.ctl, "Server", Arg::Str(host))?;
            put(&s.ctl, "UserName", Arg::Str(user))?;
            if !domain.is_empty() {
                put(&s.ctl, "Domain", Arg::Str(domain))?;
            }
            put(&s.ctl, "DesktopWidth", Arg::Int(w))?;
            put(&s.ctl, "DesktopHeight", Arg::Int(h))?;
            let adv = get_dispatch(&s.ctl, "AdvancedSettings2")?;
            put(&adv, "RDPPort", Arg::Int(port as i32))?;
            apply_options(&s.ctl, &adv, opts);
            // Scales the picture while a resize is debounced, and on servers older than 2012 R2 that cannot resize.
            put(&adv, "SmartSizing", Arg::Bool(true))?;
            if let Some(pw) = pw {
                put(&adv, "ClearTextPassword", Arg::Str(pw))?;
            }
            enable_credssp(&unk)?;
            s.reconnect()?;
            Ok(s)
        }
    }

    pub fn reconnect(&self) -> Result<()> {
        self.connected_at.set(None);
        call(&self.ctl, "Connect", vec![])
    }

    /// Applies a debounced size change by reconnecting at the new resolution: the server keeps the
    /// Windows session, so open programs survive. Returns true while work is still in progress.
    pub fn tick(&self) -> bool {
        if let Some((w, h)) = self.reconnect_to.get() {
            // Desktop size can only be set while disconnected; wait for the disconnect to land.
            if self.status() != 0 {
                return true;
            }
            self.reconnect_to.set(None);
            // Server accepts 200..=8192; an even width avoids rejections from some hosts.
            let _ = put(&self.ctl, "DesktopWidth", Arg::Int(w.clamp(200, 8192) & !1));
            let _ = put(&self.ctl, "DesktopHeight", Arg::Int(h.clamp(200, 8192)));
            let _ = self.reconnect();
            return true;
        }
        let refreshing = self.status() == 1 && self.refresh_after_logon();
        let Some((w, h, since)) = self.pending.get() else {
            return refreshing;
        };
        if since.elapsed() < RESIZE_DEBOUNCE || self.status() != 1 {
            return true;
        }
        self.pending.set(None);
        if call(&self.ctl, "Disconnect", vec![]).is_ok() {
            self.reconnect_to.set(Some((w, h)));
        }
        true
    }

    /// Some servers leave parts of the picture white after logon until the tab is switched. Hiding
    /// and showing the control, as a tab switch does, makes it ask the server for the whole screen.
    fn refresh_after_logon(&self) -> bool {
        const AT: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(8)];
        let Some(since) = self.connected_at.get() else {
            self.connected_at.set(Some(Instant::now()));
            self.refreshed.set(0);
            return true;
        };
        let i = self.refreshed.get();
        let Some(due) = AT.get(i) else {
            return false;
        };
        if since.elapsed() >= *due && self.last.get().is_some() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = ShowWindow(self.hwnd, SW_SHOWNA);
            }
            self.refreshed.set(i + 1);
        }
        true
    }

    /// True between the resize disconnect and the reconnect, so the UI shows "connecting", not "ended".
    pub fn is_resizing(&self) -> bool {
        self.reconnect_to.get().is_some()
    }

    /// 0 = disconnected, 1 = connected, 2 = connecting.
    pub fn status(&self) -> i32 {
        get_int(&self.ctl, "Connected").unwrap_or(0)
    }

    /// Show at [x, y, w, h] (physical pixels) or hide with `None`.
    pub fn place(&self, rect: Option<[i32; 4]>) {
        if self.last.replace(rect) == rect {
            return;
        }
        unsafe {
            match rect {
                Some([x, y, w, h]) => {
                    if self.size.replace((w, h)) != (w, h) {
                        self.pending.set(Some((w, h, Instant::now())));
                    }
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                None => {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
        }
    }
}

impl RdpSession {
    /// Hides `holes` with a window region, so egui can draw over them without the session being
    /// resized (a resize would ask the server for a new resolution).
    pub fn set_holes(&self, holes: Vec<[i32; 4]>) {
        if *self.holes.borrow() == holes {
            return;
        }
        unsafe {
            let rgn = (!holes.is_empty()).then(|| {
                let rgn = CreateRectRgn(0, 0, 1 << 16, 1 << 16);
                for [x, y, w, h] in &holes {
                    let hole = CreateRectRgn(*x, *y, x + w, y + h);
                    CombineRgn(Some(rgn), Some(rgn), Some(hole), RGN_DIFF);
                    let _ = DeleteObject(hole.into());
                }
                rgn
            });
            // The window owns the region from here on.
            let _ = SetWindowRgn(self.hwnd, rgn, true);
            // The control's inner windows do not repaint on their own when the region changes and
            // stay white until the tab is switched; ask them to redraw.
            let _ = RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
        }
        *self.holes.borrow_mut() = holes;
    }
}

impl Drop for RdpSession {
    fn drop(&mut self) {
        if self.status() != 0 {
            let _ = call(&self.ctl, "Disconnect", vec![]);
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// EnableCredSspSupport lives on a non-IDispatch interface, so call its vtable slot directly.
unsafe fn enable_credssp(unk: &IUnknown) -> Result<()> {
    let mut p = std::ptr::null_mut();
    unsafe {
        unk.query(&IID_NON_SCRIPTABLE3, &mut p).ok()?;
        let ns = IUnknown::from_raw(p); // released on drop
        let vtbl = *(p as *const *const usize);
        let f: unsafe extern "system" fn(*mut c_void, i16) -> HRESULT =
            std::mem::transmute(*vtbl.add(SLOT_ENABLE_CREDSSP));
        let r = f(ns.as_raw(), -1); // VARIANT_TRUE
        r.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::INVOKE_PROPERTYPUT;
    use windows::Win32::System::Ole::{LoadTypeLibEx, REGKIND_NONE};

    /// Every property apply_options sets must exist on the interface it is set on.
    #[test]
    fn option_properties_exist_in_mstscax_typelib() {
        use windows::Win32::System::Com::ITypeInfo;
        unsafe {
            let tl = LoadTypeLibEx(w!("mstscax.dll"), REGKIND_NONE).unwrap();
            let find = |iface: &str| -> ITypeInfo {
                (0..tl.GetTypeInfoCount())
                    .find(|&i| {
                        let mut name = BSTR::default();
                        tl.GetDocumentation(i as i32, Some(&mut name), None, &mut 0, None)
                            .unwrap();
                        name == iface
                    })
                    .map(|i| tl.GetTypeInfo(i).unwrap())
                    .unwrap_or_else(|| panic!("{iface} not in typelib"))
            };
            let has = |ti: &ITypeInfo, prop: &str| {
                let h = HSTRING::from(prop);
                let mut id = 0;
                ti.GetIDsOfNames(&PCWSTR(h.as_ptr()), 1, &mut id).is_ok()
            };
            let client = find("IMsRdpClient10");
            assert!(has(&client, "AdvancedSettings9") && has(&client, "SecuredSettings2"));
            let adv = find("IMsRdpClientAdvancedSettings8");
            for p in [
                "RedirectClipboard",
                "RedirectDrives",
                "RedirectPrinters",
                "ConnectToAdministerServer",
            ] {
                assert!(has(&adv, p), "{p} missing on AdvancedSettings9");
            }
            let sec = find("IMsRdpClientSecuredSettings");
            for p in ["KeyboardHookMode", "AudioRedirectionMode"] {
                assert!(has(&sec, p), "{p} missing on SecuredSettings2");
            }
        }
    }

    #[test]
    fn credssp_slot_matches_mstscax_typelib() {
        unsafe {
            let tl = LoadTypeLibEx(w!("mstscax.dll"), REGKIND_NONE).unwrap();
            let ti = tl.GetTypeInfoOfGuid(&IID_NON_SCRIPTABLE3).unwrap();
            let n = (*ti.GetTypeAttr().unwrap()).cFuncs;
            let slot = (0..n as u32)
                .map(|i| *ti.GetFuncDesc(i).unwrap())
                .find(|fd| {
                    let mut name = BSTR::default();
                    ti.GetDocumentation(fd.memid, Some(&mut name), None, &mut 0, None)
                        .unwrap();
                    name == "EnableCredSspSupport" && fd.invkind == INVOKE_PROPERTYPUT
                })
                .map(|fd| fd.oVft as usize / size_of::<usize>());
            assert_eq!(slot, Some(SLOT_ENABLE_CREDSSP));
        }
    }
}
