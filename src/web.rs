//! HTTP tab: a WebView2 page (the Edge engine that ships with Windows) placed over the tab, the
//! same way the RDP control is.
use std::cell::{Cell, RefCell};
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::rc::Rc;

use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW, ICoreWebView2_14,
};
use webview2_com::ServerCertificateErrorDetectedEventHandler;
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn};
use windows::Win32::System::Ole::OleInitialize;
use windows::core::Interface;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewExtWindows,
};

/// The main window, handed to wry as the parent of the page.
struct Parent(isize);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
        // The main window lives as long as the app; the handle is only read during build.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(h))) })
    }
}

/// Written by the page's callbacks, read by the UI.
#[derive(Default)]
struct Shared {
    url: String,
    loading: bool,
    /// The site's certificate was refused (self-signed or for another name).
    cert_error: bool,
    /// A link asked for a new window: opened in this tab instead.
    open: Option<String>,
}

pub struct WebTab {
    view: WebView,
    _ctx: WebContext,
    shared: Rc<RefCell<Shared>>,
    /// Accept this site's certificate even when it is not trusted.
    trust: Rc<Cell<bool>>,
    last: Cell<Option<[i32; 4]>>,
    holes: RefCell<Vec<[i32; 4]>>,
}

fn bounds([x, y, w, h]: [i32; 4]) -> Rect {
    Rect {
        position: PhysicalPosition::new(x, y).into(),
        size: PhysicalSize::new(w.max(1) as u32, h.max(1) as u32).into(),
    }
}

impl WebTab {
    /// `parent` is the main window HWND, `rect` is [x, y, w, h] in physical pixels.
    pub fn connect(parent: isize, rect: [i32; 4], url: &str, trusted: bool) -> Result<Self, String> {
        unsafe {
            let _ = OleInitialize(None);
        }
        // Cookies and logins stay between runs, next to the app's install folder.
        let dir = std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("rustyRemote").join("WebView2"));
        let mut ctx = WebContext::new(dir);
        let shared = Rc::new(RefCell::new(Shared {
            url: url.into(),
            loading: true,
            ..Default::default()
        }));
        let (on_load, on_new) = (shared.clone(), shared.clone());
        let view = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(url)
            .with_bounds(bounds(rect))
            .with_visible(false)
            .with_on_page_load_handler(move |ev, u| {
                let mut s = on_load.borrow_mut();
                s.loading = matches!(ev, PageLoadEvent::Started);
                s.url = u;
            })
            .with_new_window_req_handler(move |u, _| {
                on_new.borrow_mut().open = Some(u);
                NewWindowResponse::Deny
            })
            .build_as_child(&Parent(parent))
            .map_err(|e| e.to_string())?;

        let trust = Rc::new(Cell::new(trusted));
        // Runtimes older than 2021 lack this event: certificate errors then show WebView2's own page.
        if let Ok(wv) = view.webview().cast::<ICoreWebView2_14>() {
            let (t, s) = (trust.clone(), shared.clone());
            let handler = ServerCertificateErrorDetectedEventHandler::create(Box::new(
                move |_, args| {
                    if let Some(args) = args {
                        if t.get() {
                            unsafe {
                                args.SetAction(
                                    COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW,
                                )?
                            };
                        } else {
                            s.borrow_mut().cert_error = true;
                        }
                    }
                    Ok(())
                },
            ));
            let mut token = 0i64;
            unsafe {
                let _ = wv.add_ServerCertificateErrorDetected(&handler, &mut token);
            }
        }
        Ok(Self {
            view,
            _ctx: ctx,
            shared,
            trust,
            last: Cell::new(None),
            holes: Default::default(),
        })
    }

    /// Runs queued work; true while the page is loading.
    pub fn tick(&self) -> bool {
        let open = self.shared.borrow_mut().open.take();
        if let Some(u) = open {
            let _ = self.view.load_url(&u);
        }
        self.shared.borrow().loading
    }

    pub fn url(&self) -> String {
        self.shared.borrow().url.clone()
    }

    pub fn cert_error(&self) -> bool {
        self.shared.borrow().cert_error
    }

    /// "Continue anyway": accept the certificate and load the page again.
    pub fn trust(&self) {
        self.trust.set(true);
        self.shared.borrow_mut().cert_error = false;
        let _ = self.view.reload();
    }

    pub fn back(&self) {
        let _ = self.view.evaluate_script("history.back()");
    }

    pub fn reload(&self) {
        let _ = self.view.reload();
    }

    /// Show at [x, y, w, h] (physical pixels) or hide with `None`.
    pub fn place(&self, rect: Option<[i32; 4]>) {
        if self.last.replace(rect) == rect {
            return;
        }
        match rect {
            Some(r) => {
                let _ = self.view.set_bounds(bounds(r));
                let _ = self.view.set_visible(true);
            }
            None => {
                let _ = self.view.set_visible(false);
            }
        }
    }

    /// Cuts `holes` (x, y, w, h relative to the page) out of the page so egui menus and windows
    /// drawn over it stay visible.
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
            let _ = SetWindowRgn(self.view.hwnd(), rgn, true);
        }
        *self.holes.borrow_mut() = holes;
    }
}
