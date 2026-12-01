//! Updates through Velopack, fed by this repo's GitHub Releases (published with `vpk`).
//! A found update is downloaded in the background; Velopack applies it the next time the app
//! starts (`VelopackApp::run` in `main`), or right away on "Reiniciar agora".
use std::sync::{Arc, Mutex};
use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateManager};

pub const REPO: &str = "norbertojr/rustyRemote";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    /// Downloaded; applied on the next start (open sessions keep going until then).
    Installed(String),
    Failed(String),
}

#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<State>>,
    /// `None` when not running from a Velopack install (e.g. `cargo run`): updates are off.
    um: Option<UpdateManager>,
}

impl Updater {
    pub fn new() -> Self {
        let source = GithubSource::new(&format!("https://github.com/{REPO}"), None, false);
        let um = UpdateManager::new(source, None, None).ok();
        let state = match um.as_ref().and_then(|u| u.get_update_pending_restart()) {
            Some(a) => State::Installed(a.Version),
            None => State::Idle,
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            um,
        }
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    /// Looks for a newer release and downloads it. No-op while busy or already downloaded.
    pub fn check(&self, ctx: &eframe::egui::Context) {
        let Some(um) = self.um.clone() else {
            *self.state.lock().unwrap() =
                State::Failed("Atualizações só funcionam na versão instalada pelo Setup.".into());
            return;
        };
        {
            let mut s = self.state.lock().unwrap();
            if matches!(*s, State::Checking | State::Installed(_)) {
                return;
            }
            *s = State::Checking;
        }
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let next = match um.check_for_updates() {
                Ok(UpdateCheck::UpdateAvailable(info)) => match um.download_updates(&info, None) {
                    Ok(()) => State::Installed(info.TargetFullRelease.Version.clone()),
                    Err(e) => State::Failed(format!("Falha ao baixar a atualização: {e}")),
                },
                Ok(_) => State::UpToDate,
                Err(e) => State::Failed(format!("Não foi possível verificar: {e}")),
            };
            *me.state.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    /// Exits, applies the downloaded update and starts the new version.
    pub fn restart(&self) -> Result<(), String> {
        let um = self.um.as_ref().ok_or("Sem atualização pendente.")?;
        let asset = um
            .get_update_pending_restart()
            .ok_or("Sem atualização pendente.")?;
        um.apply_updates_and_restart(&asset)
            .map_err(|e| e.to_string())
    }
}
