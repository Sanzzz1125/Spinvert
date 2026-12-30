//! Dropped folders: every file inside (subfolders too) that Spinvert knows
//! is converted, and the results go into a NEW folder beside the original,
//! `<Folder>_converted`, with the same subfolders. The original folder is
//! only read.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use serde::Serialize;
use tauri::State;

use super::{Kind, kind, natural_cmp, output};
use crate::state::grants::Grants;

/// A dropped home folder or disk must not hang the app.
const MAX_ENTRIES: usize = 50_000;
/// Folders that are really one document or app.
const PACKAGES: &[&str] = &[
    "app",
    "bundle",
    "framework",
    "photoslibrary",
    "pages",
    "numbers",
    "key",
    "rtfd",
    "xcodeproj",
    "fcpbundle",
    "logicx",
    "band",
];

/// One file to convert, and the dropped folder it came from, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub root: Option<PathBuf>,
}

/// Dropped paths -> files, in the order dropped; a folder's files in name
/// order. Links are not followed, so nothing outside the folder is touched.
pub fn expand(paths: &[PathBuf]) -> Result<Vec<Source>> {
    let mut out = Vec::new();
    let mut budget = MAX_ENTRIES;
    for p in paths {
        if !p.is_dir() {
            out.push(Source {
                path: p.clone(),
                root: None,
            });
            continue;
        }
        if p.file_name().is_none() {
            bail!("drop a folder, not a whole disk");
        }
        let mut files = Vec::new();
        walk(p, &mut files, &mut budget)?;
        files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        out.extend(files.into_iter().map(|path| Source {
            path,
            root: Some(p.clone()),
        }));
    }
    Ok(out)
}

fn walk(root: &Path, files: &mut Vec<PathBuf>, budget: &mut usize) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            // One locked subfolder doesn't stop the rest.
            Err(_) if dir != root => continue,
            Err(e) => bail!("could not open this folder ({e})"),
        };
        for e in entries.flatten() {
            if *budget == 0 {
                bail!("too many files in this folder; drop a smaller one");
            }
            *budget -= 1;
            let name = e.file_name();
            let name = name.to_string_lossy();
            // Hidden files and Office's "~$" lock files.
            if name.starts_with('.') || name.starts_with("~$") {
                continue;
            }
            let Ok(t) = e.file_type() else { continue };
            let path = e.path();
            if t.is_dir() {
                if !PACKAGES.contains(&kind::ext(&path).as_str()) {
                    stack.push(path);
                }
            } else if t.is_file() && kind::of(&path) != Kind::Unknown {
                files.push(path);
            }
        }
    }
    Ok(())
}

/// Where each dropped folder's results go, picked once per batch.
#[derive(Default)]
pub struct ResultDirs(HashMap<PathBuf, PathBuf>);

impl ResultDirs {
    pub fn new(sources: &[Source]) -> Self {
        let mut map: HashMap<PathBuf, PathBuf> = HashMap::new();
        for root in sources.iter().filter_map(|s| s.root.as_ref()) {
            if !map.contains_key(root) {
                let taken: Vec<PathBuf> = map.values().cloned().collect();
                map.insert(root.clone(), free_dir(root, &taken));
            }
        }
        Self(map)
    }

    /// The results folder matching the file's place in the dropped folder.
    /// Created only when a result is actually written.
    pub fn dir_for(&self, s: &Source) -> Option<PathBuf> {
        let root = s.root.as_ref()?;
        let inner = s.path.parent()?.strip_prefix(root).ok()?;
        Some(self.0.get(root)?.join(inner))
    }

    /// Failed conversions can leave empty folders behind.
    pub fn remove_empty(&self) {
        for dir in self.0.values() {
            prune(dir);
        }
    }
}

/// Removes `dir` and its subfolders where they are empty; files are never
/// removed (`remove_dir` refuses a folder with anything in it).
fn prune(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                prune(&e.path());
            }
        }
        let _ = std::fs::remove_dir(dir);
    }
}

/// `<Folder>_converted`, or `<Folder>_converted 2`... beside the folder.
fn free_dir(root: &Path, taken: &[PathBuf]) -> PathBuf {
    let base = output::beside(root);
    let name = format!("{}_converted", folder_name(root));
    (1..)
        .map(|n| {
            base.join(if n == 1 {
                name.clone()
            } else {
                format!("{name} {n}")
            })
        })
        .find(|d| !d.exists() && !taken.contains(d))
        .unwrap_or(base)
}

pub fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Folder".into())
}

/// What the ring needs to know about a drag that includes folders.
#[derive(Debug, Serialize)]
pub struct Inspection {
    pub folders: usize,
    pub files: usize,
    /// Distinct extensions, so the ring can open at the right category.
    pub exts: Vec<String>,
}

pub fn inspect(paths: &[PathBuf]) -> Inspection {
    let folders = paths.iter().filter(|p| p.is_dir()).count();
    let sources = if folders == 0 {
        Vec::new()
    } else {
        expand(paths).unwrap_or_default()
    };
    Inspection {
        folders,
        files: sources.len(),
        exts: sources
            .iter()
            .map(|s| kind::ext(&s.path))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    }
}

/// Looks inside dragged or pasted folders (names only, nothing is read).
#[tauri::command]
pub async fn inspect_drop(
    grants: State<'_, Grants>,
    paths: Vec<String>,
) -> Result<Inspection, String> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    if paths.iter().any(|p| !grants.allows_reading(p)) {
        return Err("not allowed".into());
    }
    tauri::async_runtime::spawn_blocking(move || inspect(&paths))
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::{run_batch, temp::TempDir};
    use super::*;

    fn png(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(20, 10, image::Rgb([200, 30, 30]))
            .save(p)
            .unwrap();
    }

    fn holiday(dir: &TempDir) -> PathBuf {
        let root = dir.join("Goa v1.2");
        png(&root.join("photo 10.png"));
        png(&root.join("photo 2.png"));
        png(&root.join("day 1/beach.png"));
        png(&root.join(".hidden/secret.png"));
        png(&root.join("Tool.app/icon.png"));
        std::fs::write(root.join("notes.txt"), "hello").unwrap();
        std::fs::write(root.join("unknown.xyz"), "?").unwrap();
        root
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn folder_results_mirror_the_folder_and_leave_it_alone() {
        let dir = TempDir::new("folder").unwrap();
        let root = holiday(&dir);
        let before = names(&root);

        let r = run_batch(std::slice::from_ref(&root), "jpg", &|_| {});
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.outputs.len(), 3);
        assert_eq!(r.note.as_deref(), Some("1 file skipped"), "the .txt");
        let out = dir.join("Goa v1.2_converted");
        assert_eq!(
            names(&out),
            ["day 1", "photo 10_converted.jpg", "photo 2_converted.jpg"]
        );
        assert_eq!(names(&out.join("day 1")), ["beach_converted.jpg"]);
        assert_eq!(names(&root), before, "original folder untouched");

        // Again: a second folder, never mixed into the first.
        run_batch(std::slice::from_ref(&root), "jpg", &|_| {});
        assert!(dir.join("Goa v1.2_converted 2").is_dir());
    }

    #[test]
    fn folder_merges_into_one_file_beside_it() {
        let dir = TempDir::new("folder-merge").unwrap();
        let root = holiday(&dir);
        std::fs::remove_file(root.join("notes.txt")).unwrap();
        for target in ["merge:pdf", "pdf"] {
            let r = run_batch(std::slice::from_ref(&root), target, &|_| {});
            assert!(r.errors.is_empty(), "{:?}", r.errors);
            assert_eq!(r.outputs.len(), 1, "{target}");
        }
        assert!(dir.join("Goa v1.2_merged.pdf").is_file());
        assert!(dir.join("Goa v1.2_merged 2.pdf").is_file());
    }

    #[test]
    fn a_text_file_does_not_stop_a_folder_of_tables() {
        let dir = TempDir::new("folder-tables").unwrap();
        let root = dir.join("Sales");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.csv"), "city,n\nPune,3\n").unwrap();
        std::fs::write(root.join("b.csv"), "city,n\nGoa,1\n").unwrap();
        std::fs::write(root.join("notes.md"), "just words\n").unwrap();
        for target in ["xlsx", "merge:xlsx", "merge:csv"] {
            let r = run_batch(std::slice::from_ref(&root), target, &|_| {});
            assert!(r.errors.is_empty(), "{target}: {:?}", r.errors);
            assert!(!r.outputs.is_empty(), "{target}");
        }
    }

    #[test]
    fn nothing_convertible_says_so_and_leaves_no_empty_folder() {
        let dir = TempDir::new("folder-none").unwrap();
        let root = dir.join("texts");
        std::fs::create_dir_all(&root).unwrap();
        let r = run_batch(std::slice::from_ref(&root), "jpg", &|_| {});
        assert!(r.errors[0].message.contains("nothing"), "{:?}", r.errors);
        std::fs::write(root.join("a.txt"), "hi").unwrap();
        std::fs::write(root.join("broken.png"), "not a picture").unwrap();
        let r = run_batch(std::slice::from_ref(&root), "jpg", &|_| {});
        assert!(r.outputs.is_empty());
        assert!(r.errors[0].message.starts_with("broken.png"));
        assert_eq!(names(dir.path()), ["texts"]);
    }

    #[test]
    fn inspection_counts_known_files() {
        let dir = TempDir::new("folder-look").unwrap();
        let root = holiday(&dir);
        let i = inspect(std::slice::from_ref(&root));
        assert_eq!((i.folders, i.files), (1, 4));
        assert_eq!(i.exts, ["png", "txt"]);
        assert_eq!(inspect(&[root.join("photo 2.png")]).folders, 0);
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_folder_are_not_followed() {
        let dir = TempDir::new("folder-link").unwrap();
        png(&dir.join("private/secret.png"));
        let root = dir.join("shared");
        png(&root.join("ok.png"));
        std::os::unix::fs::symlink(dir.join("private"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(dir.join("private/secret.png"), root.join("s.png")).unwrap();
        let files = expand(std::slice::from_ref(&root)).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, root.join("ok.png"));
    }
}
