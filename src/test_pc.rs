//! A pretend computer for unit tests. Tests of the finished program have their own.
use crate::changes::{Changes, Own, Snapshot, compare, look_into_keys, take};
use crate::places::Places;
use crate::receipt::{FORMAT, Receipt};
use crate::system::FakeSystem;
use std::fs;
use std::path::PathBuf;

/// A throwaway computer.
pub struct Pc {
    pub dir: tempfile::TempDir,
    pub places: Places,
    pub system: FakeSystem,
}

/// A removal goes to the home folder first, and Windows never deletes a folder that a program is in.
impl Drop for Pc {
    fn drop(&mut self) {
        if std::env::current_dir().is_ok_and(|here| here.starts_with(self.dir.path())) {
            let _ = std::env::set_current_dir(env!("CARGO_MANIFEST_DIR"));
        }
    }
}

impl Pc {
    pub fn new() -> Pc {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("home")).unwrap();
        Pc {
            places: Places::for_test(dir.path()),
            system: FakeSystem::new(dir.path().join("system.json")),
            dir,
        }
    }
    pub fn path(&self, name: &str) -> PathBuf {
        name.split('/')
            .fold(self.dir.path().to_path_buf(), |p, part| p.join(part))
    }
    pub fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }
    pub fn take(&self) -> Snapshot {
        let mut shot = take(&self.places, &self.system).unwrap();
        let items = shot.system.items.clone();
        look_into_keys(&mut shot, &items, &self.system);
        shot
    }
    pub fn changes(&self, before: &Snapshot, names: &[&str]) -> Changes {
        let own = Own {
            names: names.iter().map(|n| n.to_string()).collect(),
            folders: Vec::new(),
        };
        compare(before, &self.take(), &own, &self.places)
    }

    /// Pretends to install something, and returns the receipt.
    pub fn install(&self, name: &str, installer: impl FnOnce()) -> Receipt {
        let before = self.take();
        installer();
        let changes = self.changes(&before, &[name]);
        Receipt {
            format: FORMAT,
            name: name.into(),
            by: None,
            commands: vec!["install".into()],
            started_ms: 0,
            finished_ms: 1,
            exit_code: Some(0),
            complete: true,
            recordings: Vec::new(),
            ran: Vec::new(),
            signs: Vec::new(),
            unclear: Vec::new(),
            trusted: 0,
            changes,
        }
    }
}
