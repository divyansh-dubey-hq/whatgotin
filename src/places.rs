//! Which places are watched, and what may never be removed.
use crate::drives::{Drives, HERE};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

pub const APP: &str = env!("CARGO_PKG_NAME");

/// Folders that belong to the user. They are never listed and never touched. `ssh.rs` looks into
/// `.ssh`, to tell what changed there.
const PERSONAL: &[&str] = &[
    ".ssh",
    ".gnupg",
    "Documents",
    "Desktop",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Movies",
    "OneDrive",
    "Dropbox",
    "Google Drive",
    "iCloudDrive",
    "iCloud Drive",
    // The trash, so that thrown away files never look like part of an install.
    ".Trash",
    ".local/share/Trash",
    "Library/Mobile Documents",
    "Library/CloudStorage",
];

/// Small settings files in the home folder that installers like to edit.
const HOME_SETTINGS: &[&str] = &[
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".profile",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".zlogin",
    ".config/fish/config.fish",
    ".config/nushell/config.nu",
    ".config/nushell/env.nu",
    ".config/powershell/profile.ps1",
    ".config/powershell/Microsoft.PowerShell_profile.ps1",
    ".gitconfig",
    ".npmrc",
];

pub const ADMIN_KEYS: &str = "administrators_authorized_keys";

#[derive(Debug, Clone)]
pub struct Places {
    pub roots: Vec<PathBuf>,
    pub never: Vec<PathBuf>,
    pub settings_files: Vec<PathBuf>,
    pub ssh_folder: PathBuf,
    /// On Windows, the keys in this file let someone sign in as an administrator.
    pub admin_keys: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// Where `setup` puts this program.
    pub program_folder: PathBuf,
    /// Where Claude Code keeps its settings.
    pub claude_folder: PathBuf,
    /// Where else an install can put things.
    pub drives: Drives,
}

/// Why something may not be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    OutsideWatchedPlaces,
    IsWatchedPlace,
    NeverTouch,
    /// Something protected is in this folder, so it can't go as a whole.
    HoldsProtected,
    ThroughLink,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::OutsideWatchedPlaces => "it is outside the places this tool may change",
            Refusal::IsWatchedPlace => "it is a main folder of this computer",
            Refusal::NeverTouch => "it is protected",
            Refusal::HoldsProtected => "something protected is in it",
            Refusal::ThroughLink => "it is behind a link to another place",
        })
    }
}

impl Places {
    pub fn for_this_computer() -> anyhow::Result<Places> {
        #[cfg(debug_assertions)]
        if let Some(dir) = test_root() {
            return Ok(Places::for_test(&dir));
        }
        let home =
            dirs::home_dir().ok_or_else(|| anyhow::anyhow!("can't find your home folder"))?;
        // `HOME=/home/me/` is the same folder.
        let home: PathBuf = home.components().collect();
        let data = dirs::data_local_dir()
            .ok_or_else(|| anyhow::anyhow!("can't find where to keep receipts"))?;
        let data_dir = data.join(APP);
        let program_folder = program_folder(&home, &data);

        let mut roots = vec![home.clone()];
        roots.extend(system_roots());
        let mut never = personal(&home);
        // These can be moved elsewhere, for example into OneDrive.
        never.extend(
            [
                dirs::document_dir(),
                dirs::desktop_dir(),
                dirs::download_dir(),
                dirs::picture_dir(),
                dirs::audio_dir(),
                dirs::video_dir(),
            ]
            .into_iter()
            .flatten(),
        );
        never.extend(synced_folders(&home));
        // An unset folder can be reported as the home folder itself.
        never.retain(|path| !same_path(path, &home));
        never.push(data_dir.clone());
        let admin_keys = admin_keys();
        never.extend(admin_keys.clone());

        let mut settings_files: Vec<_> = HOME_SETTINGS.iter().map(|f| home.join(f)).collect();
        settings_files.extend(system_settings());
        let mut drives = crate::system::drives();
        // Someone's home folder can be a whole disk.
        let is_other = |top: &PathBuf| !roots.iter().any(|root| is_inside(top, root));
        drives.tops.retain(is_other);
        drives.look_at.retain(is_other);
        Ok(Places {
            drives,
            roots,
            never,
            settings_files,
            ssh_folder: home.join(".ssh"),
            admin_keys,
            data_dir,
            program_folder,
            claude_folder: std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|folder| !folder.is_empty())
                .map_or(home.join(".claude"), PathBuf::from),
        })
    }

    /// A throwaway layout: `dir/home` and `dir/programs` are watched, `dir/data` holds receipts, and
    /// `dir/drive` is another disk.
    pub fn for_test(dir: &Path) -> Places {
        let home = dir.join("home");
        let data_dir = dir.join("data");
        let mut never = personal(&home);
        never.push(data_dir.clone());
        let programs = dir.join("programs");
        let admin_keys = programs.join("ssh").join(ADMIN_KEYS);
        never.push(admin_keys.clone());
        Places {
            roots: vec![home.clone(), programs],
            never,
            settings_files: HOME_SETTINGS.iter().map(|f| home.join(f)).collect(),
            ssh_folder: home.join(".ssh"),
            admin_keys: Some(admin_keys),
            data_dir,
            program_folder: program_folder(&home, &home.join("AppData").join("Local")),
            claude_folder: home.join(".claude"),
            drives: Drives::new(vec![dir.join("drive")], Vec::new(), HERE),
        }
    }

    /// Whether this isn't in a watched place. We only look there.
    pub fn is_elsewhere(&self, path: &Path) -> bool {
        self.root_of(path).is_none()
    }

    /// This program, once `setup` has put it in its place.
    pub fn program(&self) -> PathBuf {
        let ending = std::env::consts::EXE_SUFFIX;
        self.program_folder.join(format!("{APP}{ending}"))
    }

    /// Settings files may be edited even in places where nothing may be removed. PowerShell, for
    /// one, keeps its profile in Documents.
    pub fn is_settings_file(&self, path: &Path) -> bool {
        self.settings_files.iter().any(|file| same_path(file, path))
    }

    /// Whether this settings file, or this folder with some in it, could be one of the system. Only
    /// matters with admin rights.
    pub fn leads_elsewhere(&self, file: &Path) -> bool {
        // On macOS, anyone can give a file of the system a second name in their own folder. On
        // Windows, only someone who may change that file can. Every folder has more than one name,
        // such as `.` in itself, but nobody can give it one in another place.
        #[cfg(unix)]
        if fs::metadata(file)
            .is_ok_and(|m| !m.is_dir() && std::os::unix::fs::MetadataExt::nlink(&m) > 1)
        {
            return true;
        }
        // For a file that is gone, the folder counts that it would be in.
        let mut above = file.ancestors();
        let there = above.find_map(|path| Some((path, fs::canonicalize(path).ok()?)));
        !there.is_some_and(|(path, real)| self.is_in_its_place(path, &real))
    }

    /// Whether a settings file, or a folder above it, is in the watched place that its path says.
    /// `real` is where it really is, after following all links on the way.
    pub fn is_in_its_place(&self, path: &Path, real: &Path) -> bool {
        match self.root_of(path) {
            Some(root) => fs::canonicalize(root).is_ok_and(|root| is_inside(real, &root)),
            // Documents can be on another disk. There any program can swap even that folder for a
            // link, so nothing on the way may be one.
            None => same_path(&plain(real), path),
        }
    }

    /// Whether `real` is where this path in a watched place, or on another disk, says. There can't be
    /// any link on the way.
    pub fn is_exactly(&self, path: &Path, real: &Path) -> bool {
        let root = self.root_of(path).or_else(|| self.drives.top_of(path));
        root.is_some_and(|root| {
            let rest = path.components().skip(root.components().count());
            fs::canonicalize(root)
                .is_ok_and(|root| same_path(real, &root.join(rest.collect::<PathBuf>())))
        })
    }

    /// The watched place that this path is in.
    fn root_of(&self, path: &Path) -> Option<&Path> {
        let around = self.roots.iter().filter(|root| is_inside(path, root));
        let root = around.max_by_key(|root| root.components().count());
        root.map(PathBuf::as_path)
    }

    /// Whether removing something here takes admin rights.
    pub fn needs_admin(&self, path: &Path) -> bool {
        // On other disks, and in new folders at the top of this one, everyone may change things.
        #[cfg(windows)]
        return !self.is_elsewhere(path) && !is_inside(path, &self.roots[0]);
        #[cfg(unix)]
        return path.parent().is_some_and(|folder| !is_writable(folder));
    }

    pub fn may_remove(&self, path: &Path) -> Result<(), Refusal> {
        self.guard().check(path)
    }

    /// Prepares the checks once, for callers that have many paths to test.
    pub fn guard(&self) -> Guard<'_> {
        let real = |paths: &[PathBuf]| {
            paths
                .iter()
                .filter_map(|p| fs::canonicalize(p).ok())
                .collect()
        };
        Guard {
            places: self,
            real_roots: real(&self.roots),
            real_never: real(&self.never),
        }
    }
}

pub struct Guard<'a> {
    places: &'a Places,
    real_roots: Vec<PathBuf>,
    real_never: Vec<PathBuf>,
}

impl Guard<'_> {
    pub fn check(&self, path: &Path) -> Result<(), Refusal> {
        if self.places.is_elsewhere(path) {
            let mut agreed = self.places.drives.agreed.iter();
            return match agreed.any(|folder| is_inside(path, folder)) {
                true => self.may_ask(path),
                false => Err(Refusal::OutsideWatchedPlaces),
            };
        }
        let root = check_names(path, &self.places.roots, &self.places.never)?;
        no_links_below(root, path)?;
        // Windows accepts other spellings of the same path, such as `.ssh.` or `DOCUME~1`.
        // Ask the system what the path really is, then check that too.
        if !is_link(path)
            && let Ok(real) = fs::canonicalize(path)
        {
            check_names(&real, &self.real_roots, &self.real_never)?;
        }
        Ok(())
    }

    /// Whether something that isn't in a watched place may go once you agree to it.
    pub fn may_ask(&self, path: &Path) -> Result<(), Refusal> {
        let (places, drives) = (self.places, &self.places.drives);
        let left_out: Vec<PathBuf> = places
            .never
            .iter()
            .chain(&drives.mounted)
            .cloned()
            .collect();
        let mut main = places.roots.clone();
        main.extend_from_slice(&drives.tops);
        if places.root_of(path).is_some() {
            return Err(match main.iter().any(|root| is_inside(root, path)) {
                true => Refusal::IsWatchedPlace,
                false => Refusal::OutsideWatchedPlaces,
            });
        }
        // The other disks are on the first one, except on Windows.
        let top = drives.top_of(path).ok_or(Refusal::OutsideWatchedPlaces)?;
        check_names(path, &main, &left_out)?;
        if drives.is_left_out(path) || drives.holds_left_out(path) {
            return Err(Refusal::NeverTouch);
        }
        no_links_below(top, path)?;
        // Another spelling of a path could lead to something that is left out.
        match fs::canonicalize(path) {
            Ok(real) if !is_link(path) && !places.is_exactly(path, &real) => {
                Err(Refusal::ThroughLink)
            }
            _ => Ok(()),
        }
    }
}

/// Whether one of the folders between these two is a link.
fn no_links_below(root: &Path, path: &Path) -> Result<(), Refusal> {
    let parts: Vec<_> = path.components().collect();
    for end in root.components().count() + 1..parts.len() {
        let folder: PathBuf = parts[..end].iter().collect();
        if is_link(&folder) {
            return Err(Refusal::ThroughLink);
        }
    }
    Ok(())
}

/// Returns the watched place that `path` is in.
fn check_names<'a>(
    path: &Path,
    roots: &'a [PathBuf],
    never: &[PathBuf],
) -> Result<&'a Path, Refusal> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Refusal::OutsideWatchedPlaces);
    }
    let root = roots
        .iter()
        .filter(|root| is_inside(path, root))
        .max_by_key(|root| root.components().count())
        .ok_or(Refusal::OutsideWatchedPlaces)?;
    if roots.iter().any(|root| is_inside(root, path)) {
        return Err(Refusal::IsWatchedPlace);
    }
    if never.iter().any(|n| is_inside(path, n)) {
        return Err(Refusal::NeverTouch);
    }
    // Only what is there needs protection. A new `.local` may go if no trash is in it.
    let is_there =
        |n: &Path| !fs::symlink_metadata(n).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    if never.iter().any(|n| is_inside(n, path) && is_there(n)) {
        return Err(Refusal::HoldsProtected);
    }
    Ok(root)
}

pub fn is_link(path: &Path) -> bool {
    // On Windows this is also true for junctions.
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

#[cfg(unix)]
fn is_writable(folder: &Path) -> bool {
    use std::ffi::{CString, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn access(path: *const c_char, mode: c_int) -> c_int;
    }
    const WRITE: c_int = 2;
    let Ok(path) = CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` ends in a zero and outlives the call, which only reads it.
    unsafe { access(path.as_ptr(), WRITE) == 0 }
}

fn same_name(a: Component, b: Component) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        let lower = |c: Component| c.as_os_str().to_string_lossy().to_lowercase();
        a == b || lower(a) == lower(b)
    } else {
        a == b
    }
}

/// True if `path` is `folder` or anything below it. Ignores capitals where the system does.
pub fn is_inside(path: &Path, folder: &Path) -> bool {
    let mut parts = path.components();
    folder
        .components()
        .all(|f| parts.next().is_some_and(|p| same_name(p, f)))
}

/// A form of the path that is equal for all spellings that the system treats as the same file:
/// with other capitals, or with `/` instead of `\\` on Windows.
pub fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase().replace('/', "\\")
    } else if cfg!(target_os = "macos") {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    is_inside(a, b) && is_inside(b, a)
}

/// Without the `\\?\` that Windows puts in front when it says where something really is.
pub fn plain(path: &Path) -> PathBuf {
    use std::path::Prefix::{VerbatimDisk, VerbatimUNC};
    let mut parts = path.components();
    let Some(Component::Prefix(start)) = parts.next() else {
        return path.to_path_buf();
    };
    let mut plain = std::ffi::OsString::new();
    match start.kind() {
        VerbatimDisk(letter) => plain.push(format!("{}:", letter as char)),
        VerbatimUNC(server, share) => {
            for part in [r"\\".as_ref(), server, r"\".as_ref(), share] {
                plain.push(part);
            }
        }
        _ => return path.to_path_buf(),
    }
    plain.push(parts.as_path());
    plain.into()
}

fn personal(home: &Path) -> Vec<PathBuf> {
    PERSONAL.iter().map(|name| home.join(name)).collect()
}

/// Finds folders such as `OneDrive - Company`.
fn synced_folders(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(home) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| is_synced(&e.file_name().to_string_lossy().to_lowercase()))
        .map(|e| e.path())
        .collect()
}

/// The name has to be in small letters.
fn is_synced(name: &str) -> bool {
    let mut starts = ["onedrive", "dropbox", "google drive", "icloud"].iter();
    starts.any(|start| name.starts_with(start))
}

/// Whether a folder with this name, in small letters, holds someone's own things.
pub fn is_personal(name: &str) -> bool {
    let mut names = PERSONAL.iter();
    is_synced(name) || names.any(|personal| personal.eq_ignore_ascii_case(name))
}

#[cfg(debug_assertions)]
pub fn test_root() -> Option<PathBuf> {
    std::env::var_os("ENGINE_TEST_ROOT").map(PathBuf::from)
}

/// Where programs for one user go: Windows has a folder for them, and elsewhere all share one.
fn program_folder(home: &Path, data: &Path) -> PathBuf {
    match cfg!(windows) {
        true => data.join("Programs").join(APP),
        false => home.join(".local").join("bin"),
    }
}

#[cfg(windows)]
fn system_roots() -> Vec<PathBuf> {
    crate::system::program_folders().into()
}

#[cfg(target_os = "macos")]
fn system_roots() -> Vec<PathBuf> {
    // `/etc` is a link to `/private/etc` on macOS.
    [
        "/Library",
        "/Applications",
        "/usr/local",
        "/opt",
        "/private/etc",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_roots() -> Vec<PathBuf> {
    ["/usr/local", "/opt", "/etc"]
        .iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(windows)]
fn admin_keys() -> Option<PathBuf> {
    let [data, ..] = crate::system::program_folders();
    Some(data.join("ssh").join(ADMIN_KEYS))
}

#[cfg(unix)]
fn admin_keys() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn system_settings() -> Vec<PathBuf> {
    let Some(documents) = dirs::document_dir() else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for folder in ["PowerShell", "WindowsPowerShell"] {
        for name in ["profile.ps1", "Microsoft.PowerShell_profile.ps1"] {
            files.push(documents.join(folder).join(name));
        }
    }
    files
}

#[cfg(unix)]
fn system_settings() -> Vec<PathBuf> {
    let etc = Path::new(if cfg!(target_os = "macos") {
        "/private/etc"
    } else {
        "/etc"
    });
    [
        "profile",
        "bashrc",
        "bash.bashrc",
        "zshrc",
        "zprofile",
        "environment",
        "paths",
    ]
    .iter()
    .map(|name| etc.join(name))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::link_dir;
    use std::fs;

    fn setup() -> (tempfile::TempDir, Places, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".nvm")).unwrap();
        fs::create_dir_all(dir.path().join("programs")).unwrap();
        let places = Places::for_test(dir.path());
        (dir, places, home)
    }

    #[test]
    fn allows_an_installed_folder() {
        let (_dir, p, home) = setup();
        assert_eq!(p.may_remove(&home.join(".nvm")), Ok(()));
        assert_eq!(p.may_remove(&home.join(".nvm/versions/node.exe")), Ok(()));
    }

    /// Any program can set these for the user, with or without admin rights.
    #[cfg(windows)]
    #[test]
    fn changed_variables_do_not_move_the_program_folders() {
        let changed = [
            "ProgramData",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "SystemDrive",
        ]
        .map(|name| (name, r"C:\Changed"));
        if std::env::var("ProgramData").as_deref() != Ok(r"C:\Changed") {
            let test = "places::tests::changed_variables_do_not_move_the_program_folders";
            assert!(crate::test_support::passes_with(test, &changed));
            let usual = changed[..3].iter().map(|(name, _)| std::env::var_os(name));
            let usual: Vec<PathBuf> = usual.flatten().map(PathBuf::from).collect();
            assert_eq!(system_roots(), usual);
            return;
        }
        for folder in system_roots().iter().chain(&admin_keys()) {
            assert!(!folder.starts_with(r"C:\Changed"), "{folder:?}");
        }
    }

    #[test]
    fn refuses_a_watched_place_itself() {
        let (dir, p, home) = setup();
        assert_eq!(p.may_remove(&home), Err(Refusal::IsWatchedPlace));
        assert_eq!(
            p.may_remove(&dir.path().join("programs")),
            Err(Refusal::IsWatchedPlace)
        );
    }

    #[test]
    fn elsewhere_only_a_folder_that_you_agreed_to_may_go() {
        let (dir, mut p, home) = setup();
        let drive = dir.path().join("drive");
        let people = if cfg!(target_os = "linux") {
            "home"
        } else {
            "Users"
        };
        for name in ["sdk/bin", "other", "Documents/x", "nas/x", people] {
            fs::create_dir_all(drive.join(name)).unwrap();
        }
        let sdk = drive.join("sdk");
        assert_eq!(p.may_remove(&sdk), Err(Refusal::OutsideWatchedPlaces));
        assert_eq!(p.guard().may_ask(&sdk), Ok(()));

        p.drives.mounted = vec![drive.join("nas/x")];
        p.never.push(drive.join("other/mine"));
        p.drives.agreed = vec![sdk.clone()];
        assert_eq!(p.may_remove(&sdk), Ok(()));
        assert_eq!(p.may_remove(&sdk.join("bin")), Ok(()));
        let climbs = p.may_remove(&sdk.join("../other"));
        assert_eq!(climbs, Err(Refusal::OutsideWatchedPlaces));
        assert_eq!(
            p.may_remove(&drive.join("other")),
            Err(Refusal::OutsideWatchedPlaces)
        );

        // Nobody can agree to these, whatever a receipt says.
        fs::create_dir_all(drive.join("other/mine")).unwrap();
        p.drives.agreed = vec![dir.path().to_path_buf()];
        for (path, refusal) in [
            (drive.clone(), Refusal::IsWatchedPlace),
            (drive.join("Documents"), Refusal::NeverTouch),
            (drive.join("Documents/x"), Refusal::NeverTouch),
            (drive.join(people), Refusal::NeverTouch),
            (drive.join(people).join("other"), Refusal::NeverTouch),
            (drive.join("nas"), Refusal::HoldsProtected),
            (drive.join("nas/x"), Refusal::NeverTouch),
            (drive.join("other"), Refusal::HoldsProtected),
            (drive.join("other/mine"), Refusal::NeverTouch),
            (dir.path().to_path_buf(), Refusal::OutsideWatchedPlaces),
            (home.clone(), Refusal::IsWatchedPlace),
        ] {
            assert_eq!(p.may_remove(&path), Err(refusal), "{path:?}");
            assert_eq!(p.guard().may_ask(&path), Err(refusal), "{path:?}");
        }

        // The rest of a disk can lead back to your own things.
        link_dir(&home, &drive.join("link"));
        assert_eq!(
            p.may_remove(&drive.join("link/.nvm")),
            Err(Refusal::ThroughLink)
        );
        assert_eq!(p.may_remove(&drive.join("link")), Ok(()));
    }

    #[test]
    fn knows_where_a_folder_elsewhere_really_is() {
        let (dir, p, _home) = setup();
        let sdk = dir.path().join("drive").join("sdk");
        fs::create_dir_all(sdk.join("bin")).unwrap();
        let real = |path: &Path| fs::canonicalize(path).unwrap();
        assert!(p.is_exactly(&sdk, &real(&sdk)));
        assert!(!p.is_exactly(&sdk, &real(&sdk.join("bin"))));
        // The same with a real disk. This only asks for its name.
        let here = Places::for_this_computer().unwrap();
        let top = &here.drives.tops[0];
        assert!(here.is_exactly(top, &real(top)));
        assert_eq!(here.may_remove(top), Err(Refusal::OutsideWatchedPlaces));
        assert_eq!(here.guard().may_ask(top), Err(Refusal::IsWatchedPlace));
    }

    #[test]
    fn refuses_keys_and_personal_folders() {
        let (_dir, p, home) = setup();
        for path in [
            ".ssh",
            ".ssh/id_rsa",
            ".gnupg/key",
            "Documents/a.txt",
            "Desktop",
        ] {
            assert_eq!(
                p.may_remove(&home.join(path)),
                Err(Refusal::NeverTouch),
                "{path}"
            );
        }
    }

    #[test]
    fn refuses_the_keys_for_administrators_but_not_what_is_next_to_them() {
        let (dir, p, _home) = setup();
        let ssh = dir.path().join("programs").join("ssh");
        fs::create_dir(&ssh).unwrap();
        assert_eq!(p.may_remove(&ssh), Ok(()));
        fs::write(ssh.join(ADMIN_KEYS), "x").unwrap();
        assert_eq!(p.may_remove(&ssh), Err(Refusal::HoldsProtected));
        let refused = p.may_remove(&ssh.join(ADMIN_KEYS));
        assert_eq!(refused, Err(Refusal::NeverTouch));
        assert_eq!(p.may_remove(&ssh.join("sshd_config")), Ok(()));
    }

    #[test]
    fn refuses_its_own_data() {
        let (_dir, p, _home) = setup();
        assert!(p.may_remove(&p.data_dir.join("receipts")).is_err());
    }

    #[test]
    fn refuses_paths_that_climb_out() {
        let (dir, p, home) = setup();
        for path in [
            home.join(".nvm/../../other"),
            home.join(".nvm/../.ssh"),
            dir.path().join("other"),
            dir.path().to_path_buf(),
            PathBuf::from(".nvm"),
        ] {
            assert_eq!(
                p.may_remove(&path),
                Err(Refusal::OutsideWatchedPlaces),
                "{path:?}"
            );
        }
    }

    #[test]
    fn refuses_a_folder_that_contains_something_protected() {
        let (_dir, mut p, home) = setup();
        p.never.push(home.join("tool/keep"));
        let tool = home.join("tool");
        fs::create_dir_all(&tool).unwrap();
        assert_eq!(p.may_remove(&tool), Ok(()));
        fs::create_dir_all(tool.join("keep")).unwrap();
        assert_eq!(p.may_remove(&tool), Err(Refusal::HoldsProtected));
    }

    #[test]
    fn refuses_to_go_through_a_link_but_allows_the_link_itself() {
        let (dir, p, home) = setup();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        link_dir(&outside, &home.join("link"));
        assert_eq!(
            p.may_remove(&home.join("link/file")),
            Err(Refusal::ThroughLink)
        );
        assert_eq!(p.may_remove(&home.join("link")), Ok(()));
    }

    #[test]
    fn knows_when_a_settings_file_is_somewhere_else() {
        let (dir, p, home) = setup();
        for folder in ["system", "home/.config", "disk/Documents/PowerShell"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        let fish = home.join(".config/fish/config.fish");
        // The temporary folder itself can be behind a link, or have a short name.
        let top = plain(&fs::canonicalize(dir.path()).unwrap());
        let documents = top.join("disk").join("Documents");
        // It doesn't matter whether the file is there.
        let check = |file: &Path, expected: bool| {
            assert_eq!(p.leads_elsewhere(file), !expected, "{file:?}");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "1").unwrap();
            assert_eq!(p.leads_elsewhere(file), !expected, "{file:?}");
        };
        check(&home.join(".bashrc"), true);
        check(&fish, true);
        check(&documents.join("PowerShell/profile.ps1"), true);
        // The same goes for folders, with and without others in them.
        for folder in [".config", ".config/fish"] {
            assert!(!p.leads_elsewhere(&home.join(folder)), "{folder}");
        }

        fs::remove_dir_all(home.join(".config/fish")).unwrap();
        let system = dir.path().join("system");
        link_dir(&system, &home.join(".config").join("fish"));
        link_dir(&system, &documents.join("WindowsPowerShell"));
        check(&fish, false);
        assert!(p.leads_elsewhere(&home.join(".config/fish")));
        check(&documents.join("WindowsPowerShell/profile.ps1"), false);
        // A link that stays in the home folder is fine.
        fs::create_dir(home.join("dotfiles")).unwrap();
        link_dir(
            &home.join("dotfiles"),
            &home.join(".config").join("nushell"),
        );
        check(&home.join(".config/nushell/config.nu"), true);

        // Nobody watches over the other disk, so there the whole folder can be a link.
        fs::rename(&documents, top.join("disk/old")).unwrap();
        link_dir(&top.join("disk").join("old"), &documents);
        check(&documents.join("PowerShell/profile.ps1"), false);
    }

    #[test]
    fn knows_whether_something_is_exactly_where_its_path_says() {
        let (dir, p, home) = setup();
        let real = |path: &Path| fs::canonicalize(path).unwrap();
        assert!(p.is_exactly(&home, &real(&home)));
        assert!(p.is_exactly(&home.join(".nvm"), &real(&home.join(".nvm"))));
        assert!(!p.is_exactly(&home.join(".nvm"), &real(&home)));
        assert!(!p.is_exactly(&home.join("other"), &real(&home.join(".nvm"))));
        assert!(!p.is_exactly(dir.path(), &real(dir.path())));
    }

    #[test]
    #[cfg(windows)]
    fn takes_off_what_windows_puts_in_front() {
        for (real, path) in [
            (r"\\?\C:\a\b.", r"C:\a\b."),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\UNC\pc\share\a", r"\\pc\share\a"),
            (r"C:\a", r"C:\a"),
        ] {
            assert_eq!(plain(real.as_ref()), Path::new(path));
        }
    }

    #[test]
    #[cfg(unix)]
    fn knows_when_a_settings_file_has_a_second_name() {
        let (dir, p, home) = setup();
        let (file, link) = (home.join(".bashrc"), home.join(".zshrc"));
        fs::write(&file, "1").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(!p.leads_elsewhere(&file) && !p.leads_elsewhere(&link));
        fs::hard_link(&file, dir.path().join("system-file")).unwrap();
        assert!(p.leads_elsewhere(&file) && p.leads_elsewhere(&link));
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn ignores_capitals() {
        let (_dir, p, home) = setup();
        assert_eq!(
            p.may_remove(&home.join(".SSH/id_rsa")),
            Err(Refusal::NeverTouch)
        );
        assert_eq!(p.may_remove(&home.join(".NVM")), Ok(()));
    }

    #[test]
    fn real_places_protect_the_home_folder() {
        let p = Places::for_this_computer().unwrap();
        let home = dirs::home_dir().unwrap();
        assert_eq!(p.may_remove(&home), Err(Refusal::IsWatchedPlace));
        assert_eq!(p.may_remove(&home.join(".ssh")), Err(Refusal::NeverTouch));
        assert_eq!(
            p.may_remove(&home.join("Documents")),
            Err(Refusal::NeverTouch)
        );
        assert_eq!(p.admin_keys.is_some(), cfg!(windows));
        if let Some(file) = &p.admin_keys {
            assert_eq!(p.may_remove(file), Err(Refusal::NeverTouch));
        }
    }

    #[test]
    #[cfg(windows)]
    fn refuses_other_spellings_of_protected_folders() {
        let (_dir, p, home) = setup();
        for name in [".ssh", "Documents"] {
            fs::create_dir_all(home.join(name)).unwrap();
        }
        for spelling in [".ssh.", ".ssh ", "Documents. ."] {
            assert!(p.may_remove(&home.join(spelling)).is_err(), "{spelling:?}");
        }
    }

    #[test]
    fn a_similar_name_is_not_inside() {
        assert!(!is_inside(Path::new("/a/.nvm-old"), Path::new("/a/.nvm")));
        assert!(is_inside(Path::new("/a/.nvm/x"), Path::new("/a/.nvm")));
    }
}
