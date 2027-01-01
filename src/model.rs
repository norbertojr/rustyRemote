use crate::i18n::trf;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Protocol {
    Rdp,
    Ssh,
    /// Web page, opened in a tab (WebView2). The host says http:// or https://.
    #[serde(alias = "Https")]
    Http,
    Vnc,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Ssh => 22,
            Protocol::Http => 80,
            Protocol::Vnc => 5900,
        }
    }

    pub fn is_web(self) -> bool {
        self == Protocol::Http
    }
}

/// Operating system of the remote host; drives the icon. More can be added later.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum Os {
    #[default]
    Windows,
    Linux,
}

/// Where remote audio plays (RDP AudioRedirectionMode 0/1/2).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum Sound {
    #[default]
    Local,
    Remote,
    Off,
}

/// Picture quality vs. speed of an RDP session.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum Quality {
    /// Windows picks by measuring the network.
    #[default]
    Auto,
    Speed,
    Best,
}

/// RDP device and input redirection, as in mRemoteNG's "Redirecionar" group.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct RdpOptions {
    /// Clipboard: copy/paste of text and files (Ctrl+C / Ctrl+V).
    pub clipboard: bool,
    pub drives: bool,
    pub printers: bool,
    /// Windows key combinations (Alt+Tab, Win...) go to the remote session.
    pub key_combos: bool,
    pub console: bool,
    pub sound: Sound,
    pub quality: Quality,
}

impl Default for RdpOptions {
    fn default() -> Self {
        Self {
            clipboard: true,
            drives: false,
            printers: false,
            key_combos: true,
            console: false,
            sound: Sound::Local,
            quality: Quality::Auto,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Node {
    pub id: u64,
    pub parent: Option<u64>,
    pub is_folder: bool,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub protocol: Protocol,
    #[serde(default)]
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub os: Os,
    #[serde(default)]
    pub rdp: RdpOptions,
    /// Also listed under "Favoritos" at the top of the sidebar.
    #[serde(default)]
    pub favorite: bool,
    /// Unix seconds of the last time it was opened; 0 = never. Feeds "Recentes".
    #[serde(default)]
    pub last_used: u64,
    /// HTTP: the user chose to open this site even though its certificate is not trusted.
    #[serde(default)]
    pub trust_cert: bool,
    /// Use the user, domain and password of the nearest folder above that has a user.
    #[serde(default)]
    pub inherit: bool,
    /// Set by `Store::resolved`: whose saved password this connection uses.
    #[serde(skip)]
    pub cred: Option<u64>,
}

impl Node {
    /// Id the saved password is kept under.
    pub fn cred_id(&self) -> u64 {
        self.cred.unwrap_or(self.id)
    }

    /// Address a web connection opens: the host as typed, with http:// when it has no scheme.
    pub fn url(&self) -> String {
        let h = self.host.trim();
        if h.contains("://") {
            h.to_string()
        } else {
            format!("http://{h}")
        }
    }

    /// Host and port the online check knocks on; for web, read from the address.
    // shortcut: a bare IPv6 address in a web address is not understood; parse [v6] if anyone needs it.
    pub fn target(&self) -> (String, u16) {
        if !self.protocol.is_web() {
            return (self.host.trim().to_string(), self.port);
        }
        let url = self.url();
        let (scheme, rest) = url.split_once("://").unwrap_or(("http", &url));
        let auth = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let auth = auth.rsplit_once('@').map_or(auth, |(_, a)| a);
        let usual = if scheme.eq_ignore_ascii_case("https") { 443 } else { 80 };
        match auth.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().unwrap_or(usual)),
            None => (auth.to_string(), usual),
        }
    }

    /// Unsaved node for "Conexão rápida": `[user@]host[:port]`. `None` when there is no host.
    // shortcut: a bare IPv6 address is read as host:port; accept [v6]:port if anyone needs it.
    pub fn quick(input: &str, protocol: Protocol, id: u64) -> Option<Node> {
        let input = input.trim();
        // A web address is kept whole: its scheme and port are read when it opens.
        let (user, rest) = match input.rsplit_once('@').filter(|_| !protocol.is_web()) {
            Some((u, r)) => (u.trim(), r.trim()),
            None => ("", input),
        };
        let (host, port) = match rest.rsplit_once(':').filter(|_| !protocol.is_web()) {
            Some((h, p)) => (h.trim(), p.trim().parse().ok()?),
            None => (rest, protocol.default_port()),
        };
        if host.is_empty() {
            return None;
        }
        Some(Node {
            id,
            parent: None,
            is_folder: false,
            name: host.into(),
            description: String::new(),
            protocol,
            host: host.into(),
            port,
            username: user.into(),
            domain: String::new(),
            os: if protocol == Protocol::Ssh {
                Os::Linux
            } else {
                Os::Windows
            },
            rdp: RdpOptions::default(),
            favorite: false,
            last_used: 0,
            trust_cert: false,
            inherit: false,
            cred: None,
        })
    }
}

/// What an export file carries, inside the encryption: the tree and the saved passwords by node id.
#[derive(Serialize, Deserialize)]
pub struct Bundle {
    pub nodes: Vec<Node>,
    pub passwords: Vec<(u64, String)>,
}

/// Days a deleted connection or folder waits in "Excluídos recentemente".
pub const TRASH_DAYS: u64 = 30;

/// A deleted node with everything under it; its saved passwords stay until it is purged.
#[derive(Clone, Serialize, Deserialize)]
pub struct Trashed {
    /// Unix seconds.
    pub deleted: u64,
    pub root: u64,
    /// Folder path it was in, for display (the folder may be gone by now).
    pub folder: String,
    pub nodes: Vec<Node>,
}

impl Trashed {
    pub fn node(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == self.root)
    }

    pub fn ids(&self) -> Vec<u64> {
        self.nodes.iter().map(|n| n.id).collect()
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Store {
    pub nodes: Vec<Node>,
    next_id: u64,
    /// Sidebar collapsed to the side rail (false = pinned open).
    #[serde(default)]
    pub sidebar_unpinned: bool,
    /// Light theme instead of Dracula.
    #[serde(default)]
    pub light_theme: bool,
    /// Skip the update check at startup (stored inverted so old files default to "on").
    #[serde(default)]
    pub auto_update_off: bool,
    /// UI language: English or Portuguese; `None` follows Windows.
    #[serde(default)]
    pub english: Option<bool>,
    /// Newest first.
    #[serde(default)]
    pub trash: Vec<Trashed>,
}

impl Store {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default();
        let dir = base.join("rustyRemote");
        // The app was called RustRemoteMG: move its folder once so nothing is lost.
        let old = base.join("RustRemoteMG");
        if !dir.exists() && old.exists() {
            let _ = fs::rename(&old, &dir);
        }
        dir.join("connections.json")
    }

    /// Missing file starts empty. A corrupt file is moved aside, never overwritten.
    pub fn load() -> Self {
        let path = Self::path();
        let Ok(bytes) = fs::read(&path) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            eprintln!("connections.json invalid ({e}); kept as connections.json.bad");
            let _ = fs::rename(&path, path.with_extension("json.bad"));
            Self::default()
        })
    }

    pub fn save(&self) -> io::Result<()> {
        let path = Self::path();
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, path)
    }

    pub fn get(&self, id: u64) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn children(&self, parent: Option<u64>) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(move |n| n.parent == parent)
    }

    pub fn add(&mut self, parent: Option<u64>, is_folder: bool) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let inherit = !is_folder && parent.is_some_and(|p| self.cred_folder(p).is_some());
        self.nodes.push(Node {
            id,
            parent,
            is_folder,
            name: if is_folder {
                "New Folder"
            } else {
                "New Connection"
            }
            .into(),
            description: String::new(),
            protocol: Protocol::Rdp,
            host: String::new(),
            port: Protocol::Rdp.default_port(),
            username: String::new(),
            domain: String::new(),
            os: Os::default(),
            favorite: false,
            last_used: 0,
            trust_cert: false,
            inherit,
            cred: None,
            rdp: RdpOptions::default(),
        });
        id
    }

    /// Adds imported nodes as new entries (fresh ids, folder tree kept, nothing overwritten).
    /// Returns (old id, new id) pairs so their passwords can follow them.
    pub fn import(&mut self, nodes: Vec<Node>) -> Vec<(u64, u64)> {
        let map: Vec<(u64, u64)> = nodes
            .iter()
            .map(|n| {
                self.next_id += 1;
                (n.id, self.next_id)
            })
            .collect();
        let new_id = |old: u64| map.iter().find(|(o, _)| *o == old).map(|(_, n)| *n);
        for mut n in nodes {
            n.id = new_id(n.id).unwrap_or(n.id);
            // A parent that was not exported lands at the root.
            n.parent = n.parent.and_then(new_id);
            self.nodes.push(n);
        }
        map
    }

    /// Copies a connection (not a folder) next to the original; returns the new id.
    pub fn duplicate(&mut self, id: u64) -> Option<u64> {
        let mut copy = self.get(id).filter(|n| !n.is_folder)?.clone();
        self.next_id += 1;
        copy.id = self.next_id;
        copy.name = trf("{} (cópia)", copy.name);
        copy.favorite = false;
        copy.last_used = 0;
        self.nodes.push(copy);
        Some(self.next_id)
    }

    /// Walks from `id` up to the root (bounded, so a corrupt parent cycle cannot hang the UI).
    fn ancestry(&self, id: u64) -> impl Iterator<Item = &Node> {
        let mut cur = Some(id);
        std::iter::from_fn(move || {
            let n = self.get(cur?)?;
            cur = n.parent;
            Some(n)
        })
        .take(self.nodes.len())
    }

    /// Nearest folder from `id` up (itself included) that has a user: where inherited credentials come from.
    pub fn cred_folder(&self, id: u64) -> Option<&Node> {
        self.ancestry(id).find(|n| n.is_folder && !n.username.trim().is_empty())
    }

    /// Copy of a connection ready to connect: with `inherit`, the folder's user, domain and password.
    pub fn resolved(&self, id: u64) -> Option<Node> {
        let mut n = self.get(id)?.clone();
        if let Some(f) = n.inherit.then(|| n.parent.and_then(|p| self.cred_folder(p))).flatten() {
            n.username = f.username.clone();
            n.domain = f.domain.clone();
            n.cred = Some(f.id);
        }
        Some(n)
    }

    /// "Parent / Child" name of a folder.
    pub fn folder_path(&self, id: u64) -> String {
        let mut parts: Vec<&str> = self.ancestry(id).map(|n| n.name.as_str()).collect();
        parts.reverse();
        parts.join(" / ")
    }

    /// True if `id` is `ancestor` or lies inside it; a folder must never move into itself.
    pub fn is_within(&self, id: u64, ancestor: u64) -> bool {
        self.ancestry(id).any(|n| n.id == ancestor)
    }

    /// Puts `id` right before `target`, in `target`'s folder (sidebar order is the order in `nodes`).
    /// Returns false when nothing changes or a folder would land inside itself.
    pub fn move_before(&mut self, id: u64, target: u64) -> bool {
        let Some(parent) = self.get(target).map(|t| t.parent) else {
            return false;
        };
        if id == target || parent.is_some_and(|p| self.is_within(p, id)) {
            return false;
        }
        let Some(from) = self.nodes.iter().position(|n| n.id == id) else {
            return false;
        };
        let mut node = self.nodes.remove(from);
        node.parent = parent;
        let to = self
            .nodes
            .iter()
            .position(|n| n.id == target)
            .unwrap_or(from);
        self.nodes.insert(to, node);
        true
    }

    /// Sorts a folder's direct children by name, ignoring case; other nodes keep their slots.
    pub fn sort_children(&mut self, parent: Option<u64>) {
        let slots: Vec<usize> = (0..self.nodes.len())
            .filter(|&i| self.nodes[i].parent == parent)
            .collect();
        let mut kids: Vec<Node> = slots.iter().map(|&i| self.nodes[i].clone()).collect();
        kids.sort_by_key(|n| n.name.to_lowercase());
        for (i, n) in slots.into_iter().zip(kids) {
            self.nodes[i] = n;
        }
    }

    /// Moves the node and everything under it to the trash.
    pub fn trash(&mut self, id: u64, now: u64) {
        let folder = self
            .get(id)
            .and_then(|n| n.parent)
            .map(|p| self.folder_path(p))
            .unwrap_or_default();
        let nodes = self.remove(id);
        if !nodes.is_empty() {
            self.trash.insert(0, Trashed { deleted: now, root: id, folder, nodes });
        }
    }

    /// Puts a trashed entry back; it lands at the root when its folder no longer exists.
    pub fn restore(&mut self, i: usize) {
        if i >= self.trash.len() {
            return;
        }
        let t = self.trash.remove(i);
        let orphan = t
            .node()
            .and_then(|n| n.parent)
            .is_some_and(|p| self.get(p).is_none());
        for mut n in t.nodes {
            if orphan && n.id == t.root {
                n.parent = None;
            }
            self.nodes.push(n);
        }
    }

    /// Drops entries older than TRASH_DAYS; returns their node ids so their passwords go too.
    pub fn expire(&mut self, now: u64) -> Vec<u64> {
        let (old, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.trash)
            .into_iter()
            .partition(|t| now.saturating_sub(t.deleted) >= TRASH_DAYS * 86_400);
        self.trash = keep;
        old.iter().flat_map(Trashed::ids).collect()
    }

    /// Removes the node and all its descendants from the tree; returns them.
    fn remove(&mut self, id: u64) -> Vec<Node> {
        let mut removed = vec![id];
        let mut i = 0;
        while i < removed.len() {
            let p = removed[i];
            removed.extend(
                self.nodes
                    .iter()
                    .filter(|n| n.parent == Some(p))
                    .map(|n| n.id),
            );
            i += 1;
        }
        let (gone, keep) = std::mem::take(&mut self.nodes)
            .into_iter()
            .partition(|n| removed.contains(&n.id));
        self.nodes = keep;
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_credentials() {
        let mut s = Store::default();
        let top = s.add(None, true);
        let sub = s.add(Some(top), true);
        s.get_mut(top).unwrap().username = "admin".into();
        s.get_mut(top).unwrap().domain = "LAB".into();
        let c = s.add(Some(sub), false);
        assert!(s.get(c).unwrap().inherit, "new connection under a folder with a user inherits");
        let r = s.resolved(c).unwrap();
        assert_eq!((r.username.as_str(), r.domain.as_str(), r.cred_id()), ("admin", "LAB", top));
        s.get_mut(c).unwrap().inherit = false;
        s.get_mut(c).unwrap().username = "me".into();
        let r = s.resolved(c).unwrap();
        assert_eq!((r.username.as_str(), r.cred_id()), ("me", c));
    }

    #[test]
    fn trash_restore_and_expire() {
        let mut s = Store::default();
        let f = s.add(None, true);
        let c = s.add(Some(f), false);
        let other = s.add(None, false);
        s.trash(c, 100);
        s.trash(f, 200);
        assert_eq!(s.nodes.len(), 1);
        assert_eq!(s.trash[0].root, f);
        // The connection comes back without its folder: it lands at the root.
        s.restore(1);
        assert_eq!(s.get(c).unwrap().parent, None);
        s.trash(other, 300);
        assert_eq!(s.expire(200 + TRASH_DAYS * 86_400), vec![f]);
        assert_eq!(s.trash.len(), 1);
        assert_eq!(s.trash[0].root, other);
    }

    #[test]
    fn import_gets_fresh_ids_and_keeps_tree() {
        let mut src = Store::default();
        let f = src.add(None, true);
        let c = src.add(Some(f), false);
        let mut dst = Store::default();
        let existing = dst.add(None, false);
        let mut nodes = src.nodes.clone();
        nodes.push(Node {
            id: 99,
            parent: Some(42),
            ..src.get(c).unwrap().clone()
        });
        let map = dst.import(nodes);
        assert_eq!(map.len(), 3);
        let (nf, nc) = (map[0].1, map[1].1);
        assert!(nf != existing && nc != existing && nf != nc);
        assert_eq!(
            dst.get(nc).unwrap().parent,
            Some(nf),
            "child follows its folder"
        );
        assert_eq!(
            dst.get(map[2].1).unwrap().parent,
            None,
            "unknown parent goes to root"
        );
        assert_eq!(dst.nodes.len(), 4, "nothing overwritten");
    }

    #[test]
    fn old_files_get_default_rdp_options() {
        let n: Node = serde_json::from_str(
            r#"{"id":1,"parent":null,"is_folder":false,"name":"a","protocol":"Rdp","port":3389}"#,
        )
        .unwrap();
        assert_eq!(n.rdp, RdpOptions::default());
        assert!(n.rdp.clipboard && n.rdp.key_combos && !n.rdp.drives);
        let partial: RdpOptions = serde_json::from_str(r#"{"drives":true}"#).unwrap();
        assert!(
            partial.drives && partial.clipboard,
            "missing keys keep their defaults"
        );
    }

    #[test]
    fn remove_takes_descendants_and_roundtrips() {
        let mut s = Store::default();
        let f = s.add(None, true);
        let sub = s.add(Some(f), true);
        let c = s.add(Some(sub), false);
        let keep = s.add(None, false);
        s.get_mut(f).unwrap().name = "Sul".into();
        s.get_mut(sub).unwrap().name = "TS".into();
        assert_eq!(s.folder_path(sub), "Sul / TS");
        assert!(s.is_within(c, f) && s.is_within(sub, sub) && !s.is_within(f, sub));
        assert!(s.duplicate(f).is_none(), "folders are not duplicated");
        let d = s.duplicate(c).unwrap();
        assert_eq!(s.get(d).unwrap().parent, Some(sub));
        assert!(d != c && s.get(d).unwrap().name.ends_with("(cópia)"));
        let gone_expected = [f, sub, c, d];
        let mut gone: Vec<u64> = s.remove(f).iter().map(|n| n.id).collect();
        gone.sort();
        assert_eq!(gone, gone_expected.to_vec());
        let mut back: Store = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back.nodes.len(), 1);
        assert_eq!(back.nodes[0].id, keep);
        assert!(
            back.add(None, false) > keep,
            "ids must not be reused after reload"
        );
    }

    #[test]
    fn reorder_and_sort() {
        let mut s = Store::default();
        let f = s.add(None, true);
        let [b, c, a] = [0; 3].map(|_| s.add(Some(f), false));
        for (id, name) in [(b, "b"), (c, "C"), (a, "a")] {
            s.get_mut(id).unwrap().name = name.into();
        }
        let names = |s: &Store| {
            s.children(Some(f))
                .map(|n| n.name.clone())
                .collect::<Vec<_>>()
        };
        assert!(s.move_before(a, b));
        assert_eq!(names(&s), ["a", "b", "C"]);
        assert!(!s.move_before(f, a), "folder cannot move into itself");
        s.sort_children(Some(f));
        assert_eq!(names(&s), ["a", "b", "C"]);
        s.move_before(c, a);
        s.sort_children(Some(f));
        assert_eq!(names(&s), ["a", "b", "C"]);
    }

    #[test]
    fn quick_connect_input() {
        let n = Node::quick(" root@10.0.0.9:2222 ", Protocol::Ssh, 7).unwrap();
        assert_eq!(
            (n.username.as_str(), n.host.as_str(), n.port, n.id),
            ("root", "10.0.0.9", 2222, 7)
        );
        let n = Node::quick("srv01", Protocol::Rdp, 1).unwrap();
        assert_eq!((n.username.as_str(), n.port), ("", 3389));
        assert!(Node::quick("srv:abc", Protocol::Rdp, 1).is_none());
        assert!(Node::quick("user@", Protocol::Rdp, 1).is_none());
        assert!(Node::quick("  ", Protocol::Rdp, 1).is_none());
        let mut w = Node::quick("router.local", Protocol::Http, 1).unwrap();
        assert_eq!(w.url(), "http://router.local");
        assert_eq!(w.target(), ("router.local".to_string(), 80));
        w.host = " https://admin@10.0.0.1:8443/painel?x=1 ".into();
        assert_eq!(w.url(), "https://admin@10.0.0.1:8443/painel?x=1");
        assert_eq!(w.target(), ("10.0.0.1".to_string(), 8443));
        w.host = "HTTPS://nas/".into();
        assert_eq!(w.target(), ("nas".to_string(), 443));
        let w = Node::quick("https://10.0.0.1:8443", Protocol::Http, 1).unwrap();
        assert_eq!(w.url(), "https://10.0.0.1:8443");
    }
}
