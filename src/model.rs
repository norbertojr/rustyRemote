use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Protocol {
    Rdp,
    Ssh,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Ssh => 22,
        }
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
}

impl Node {
    /// Unsaved node for "Conexão rápida": `[user@]host[:port]`. `None` when there is no host.
    // shortcut: a bare IPv6 address is read as host:port; accept [v6]:port if anyone needs it.
    pub fn quick(input: &str, protocol: Protocol, id: u64) -> Option<Node> {
        let input = input.trim();
        let (user, rest) = match input.rsplit_once('@') {
            Some((u, r)) => (u.trim(), r.trim()),
            None => ("", input),
        };
        let (host, port) = match rest.rsplit_once(':') {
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
        })
    }
}

/// What an export file carries, inside the encryption: the tree and the saved passwords by node id.
#[derive(Serialize, Deserialize)]
pub struct Bundle {
    pub nodes: Vec<Node>,
    pub passwords: Vec<(u64, String)>,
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
        copy.name = format!("{} (cópia)", copy.name);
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

    /// Removes the node and all its descendants; returns the removed ids.
    pub fn remove(&mut self, id: u64) -> Vec<u64> {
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
        self.nodes.retain(|n| !removed.contains(&n.id));
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut gone = s.remove(f);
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
    }
}
