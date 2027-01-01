//! Opens a Windows server's shares in File Explorer, logged in with the connection's saved account.
use windows::Win32::NetworkManagement::WNet::{
    CONNECT_TEMPORARY, NET_CONNECT_FLAGS, NETRESOURCEW, RESOURCETYPE_ANY, WNetAddConnection2W,
    WNetCancelConnection2W,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// `\\host\IPC$`: logging in there makes every share on the host use that account.
fn ipc(host: &str) -> HSTRING {
    HSTRING::from(format!(r"\\{host}\IPC$"))
}

/// Logs in to `host` (if a user is given), then opens `\\host\share` (or `\\host`) in Explorer.
/// Runs on its own thread: an unreachable host blocks for a while.
/// shortcut: login errors are not shown; Explorer then asks for the password itself.
pub fn open(host: String, user: String, password: Option<String>, share: Option<&'static str>) {
    std::thread::spawn(move || {
        if !user.is_empty() {
            let remote = ipc(&host);
            let res = NETRESOURCEW {
                dwType: RESOURCETYPE_ANY,
                lpRemoteName: PWSTR(remote.as_ptr() as *mut u16),
                ..Default::default()
            };
            let user = HSTRING::from(user);
            let pass = password.map(HSTRING::from);
            unsafe {
                let _ = WNetAddConnection2W(
                    &res,
                    pass.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
                    PCWSTR(user.as_ptr()),
                    CONNECT_TEMPORARY,
                );
            }
        }
        let path = match share {
            Some(s) => format!(r"\\{host}\{s}"),
            None => format!(r"\\{host}"),
        };
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    });
}

/// Ends the login made by `open`, so the next one can use another account.
pub fn close(host: &str) {
    let remote = ipc(host);
    unsafe {
        let _ = WNetCancelConnection2W(&remote, NET_CONNECT_FLAGS(0), true);
    }
}
