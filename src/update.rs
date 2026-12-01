//! Updates from GitHub Releases. HTTP goes through the curl.exe that ships with Windows 10+,
//! so the app needs no HTTP/TLS crate. The release must carry the app as a `.exe` asset.
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

pub const REPO: &str = "norbertojr/rustyRemote";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, PartialEq)]
pub struct Release {
    pub version: String,
    url: String,
}

#[derive(Clone, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Installing,
    /// New exe swapped in; it runs from the next start (open sessions keep going until then).
    Installed(String),
    Failed(String),
}

#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<State>>,
    /// Path the app was started from, taken before any swap renames the running file.
    exe: PathBuf,
}

impl Updater {
    pub fn new() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        // Left over by the previous update (it was running then, so it could not be deleted).
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
        Self {
            state: Arc::new(Mutex::new(State::Idle)),
            exe,
        }
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    /// Starts the installed version; the caller then closes this one.
    pub fn restart(&self) -> Result<(), String> {
        Command::new(&self.exe)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Não foi possível reiniciar: {e}"))
    }

    fn run(
        &self,
        ctx: &eframe::egui::Context,
        busy: State,
        job: impl FnOnce() -> State + Send + 'static,
    ) {
        {
            let mut s = self.state.lock().unwrap();
            if matches!(*s, State::Checking | State::Installing) {
                return;
            }
            *s = busy;
        }
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            *me.state.lock().unwrap() = job();
            ctx.request_repaint();
        });
    }

    /// `auto`: install a newer version right away instead of offering it.
    pub fn check(&self, ctx: &eframe::egui::Context, auto: bool) {
        let exe = self.exe.clone();
        self.run(ctx, State::Checking, move || match latest() {
            Ok(Some(r)) if auto => installed(&exe, r),
            Ok(Some(r)) => State::Available(r),
            Ok(None) => State::UpToDate,
            Err(e) => State::Failed(e),
        });
    }

    pub fn install(&self, ctx: &eframe::egui::Context, r: Release) {
        let exe = self.exe.clone();
        self.run(ctx, State::Installing, move || installed(&exe, r));
    }
}

fn installed(exe: &std::path::Path, r: Release) -> State {
    match install(exe, &r) {
        Ok(()) => State::Installed(r.version),
        Err(e) => State::Failed(e),
    }
}

fn curl() -> Command {
    // Full System32 path: a curl.exe next to the app or on PATH must not be picked up.
    let root = std::env::var_os("SystemRoot").map_or(PathBuf::from(r"C:\Windows"), PathBuf::from);
    let mut c = Command::new(root.join(r"System32\curl.exe"));
    c.creation_flags(CREATE_NO_WINDOW).args([
        "-sSfL",
        "--proto",
        "=https",
        "-H",
        "User-Agent: rustyRemote",
    ]);
    c
}

fn latest() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let out = curl()
        .args([
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            &url,
        ])
        .output()
        .map_err(|e| format!("curl não iniciou: {e}"))?;
    if !out.status.success() {
        return Err("Não foi possível consultar o GitHub.".into());
    }
    parse(&out.stdout)
}

/// Picks the release's `.exe` asset when its tag is newer than this build.
fn parse(json: &[u8]) -> Result<Option<Release>, String> {
    let v: serde_json::Value =
        serde_json::from_slice(json).map_err(|_| "Resposta inválida do GitHub.".to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if !newer(tag, VERSION) {
        return Ok(None);
    }
    let url = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| n.to_lowercase().ends_with(".exe"))
        })
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or("A versão nova não tem o executável anexado.")?;
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        url: url.to_string(),
    }))
}

fn semver(s: &str) -> Option<(u64, u64, u64)> {
    let mut p = s
        .trim()
        .trim_start_matches('v')
        .split(['.', '-'])
        .map(|x| x.parse().ok());
    Some((p.next()??, p.next()??, p.next()??))
}

pub fn newer(tag: &str, current: &str) -> bool {
    matches!((semver(tag), semver(current)), (Some(t), Some(c)) if t > c)
}

/// Downloads next to the running exe and swaps the files; the new one runs from the next start.
fn install(exe: &std::path::Path, r: &Release) -> Result<(), String> {
    let new = exe.with_extension("exe.new");
    let old = exe.with_extension("exe.old");
    let ok = curl()
        .args(["--max-time", "600", "-o"])
        .arg(&new)
        .arg(&r.url)
        .status()
        .is_ok_and(|s| s.success());
    let bytes = std::fs::read(&new).unwrap_or_default();
    // An error page or a truncated download must never replace the app.
    if !ok || bytes.len() < 1_000_000 || !bytes.starts_with(b"MZ") {
        let _ = std::fs::remove_file(&new);
        return Err("Falha ao baixar a atualização.".into());
    }
    let _ = std::fs::remove_file(&old);
    // Windows lets a running exe be renamed, not overwritten.
    std::fs::rename(exe, &old).map_err(|e| format!("Não foi possível trocar o executável: {e}"))?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(format!("Não foi possível trocar o executável: {e}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_release_json() {
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("1.0.0", "0.9.9"));
        assert!(!newer("v0.1.0", "0.1.0"));
        assert!(!newer("v0.0.9", "0.1.0"));
        assert!(!newer("latest", "0.1.0"));
        let json = br#"{"tag_name":"v99.0.0","assets":[
            {"name":"notes.txt","browser_download_url":"https://x/notes.txt"},
            {"name":"rustyRemote.exe","browser_download_url":"https://x/rustyRemote.exe"}]}"#;
        let r = parse(json).unwrap().unwrap();
        assert_eq!(
            (r.version.as_str(), r.url.as_str()),
            ("99.0.0", "https://x/rustyRemote.exe")
        );
        assert!(
            parse(br#"{"tag_name":"v0.0.1","assets":[]}"#)
                .unwrap()
                .is_none()
        );
        assert!(parse(br#"{"tag_name":"v99.0.0","assets":[]}"#).is_err());
    }
}
