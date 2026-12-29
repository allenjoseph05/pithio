//! Shortened tool results the proxy has sent, kept so that later requests of the same conversation carry the same
//! bytes: `originals/views/<handle of the original>-<hash of the tool call id and text part>`.

use super::Store;
use crate::pipeline::safety::sensitive;
use sha2::{Digest, Sha256};
use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FOLDER: &str = "views";
const RENEW_AFTER: Duration = Duration::from_secs(1800);

pub(super) struct ViewFile {
    pub path: PathBuf,
    pub bytes: u64,
    pub used: u64,
}

fn name(call: &str, part: usize, handle: &str) -> String {
    let place = Sha256::digest(format!("{part}\0{call}").as_bytes());
    format!("{handle}-{}", place.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
}

fn is_view(name: &str) -> bool {
    let hex = |s: &str| s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    name.split_once('-').is_some_and(|(handle, place)| hex(handle) && hex(place))
}

pub(super) fn files(store_dir: &Path) -> Vec<ViewFile> {
    let dir = store_dir.join(FOLDER);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(is_view))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let used = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
            Some(ViewFile { path: e.path(), bytes: m.len(), used })
        })
        .collect()
}

impl Store {
    /// Keep the text about to be sent in place of `original`, the text part number `part` of the result of tool call
    /// `call`, and return it. It replaces a text kept earlier for the same place. On an error (nothing can be written,
    /// or either text looks like it holds a secret) the original must be sent.
    pub fn keep_view(&self, call: &str, part: usize, original: &str, view: &str) -> std::io::Result<String> {
        if !self.keep || view.is_empty() || sensitive(original).is_some() || sensitive(view).is_some() {
            return Err(Error::new(ErrorKind::InvalidInput, "this view is not kept"));
        }
        let dir = self.dir.join(FOLDER);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(name(call, part, &Store::handle(original)));
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(view.as_bytes())?;
        tmp.persist(&path).map_err(|e| e.error)?;
        Ok(view.to_string())
    }

    /// Remove the text kept for this place, because the original is sent there now.
    pub fn drop_view(&self, call: &str, part: usize, original: &str) {
        let file = name(call, part, &Store::handle(original));
        for dir in std::iter::once(&self.dir).chain(&self.also) {
            let _ = std::fs::remove_file(dir.join(FOLDER).join(&file));
        }
    }

    /// The text sent before in place of `original` (see `keep_view`), if it is still kept. Its use renews it, and the
    /// original it refers to is stored again when that is gone; without that original there is no view.
    pub fn kept_view(&self, call: &str, part: usize, original: &str) -> Option<String> {
        let handle = Store::handle(original);
        let path = self.find(&format!("{FOLDER}/{}", name(call, part, &handle)));
        let view = std::fs::read_to_string(&path).ok().filter(|v| !v.is_empty())?;
        let used = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
        let renew = used.elapsed().is_ok_and(|age| age > RENEW_AFTER);
        if view.contains(&handle) && (renew || !self.find(&format!("{handle}.txt")).exists()) {
            self.put(original).ok()?;
        }
        if renew {
            let _ = std::fs::File::options().write(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
        }
        Some(view)
    }

    pub(super) fn view_files(&self) -> Vec<ViewFile> {
        self.cleaned_dirs().flat_map(|dir| files(dir)).collect()
    }

    pub(super) fn forget_views(&self, handle: Option<&str>) {
        for view in self.view_files() {
            let name = view.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if handle.is_none_or(|h| name.split_once('-').is_some_and(|(of, _)| of == h)) {
                let _ = std::fs::remove_file(&view.path);
            }
        }
    }

    pub(super) fn expire_views(&self, now: u64) {
        for view in self.view_files() {
            if view.used + self.retention_secs as u64 <= now {
                let _ = std::fs::remove_file(&view.path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age(store: &Store, secs: u64) {
        for view in store.view_files() {
            let file = std::fs::File::options().write(true).open(&view.path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
        }
    }

    #[test]
    fn a_view_belongs_to_one_call_one_part_and_one_original_and_the_last_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        assert_eq!(store.keep_view("a", 0, "original", "view").unwrap(), "view");
        assert_eq!(store.keep_view("a", 0, "original", "another view").unwrap(), "another view");
        let reopened = Store::new(dir.path()).unwrap();
        assert_eq!(reopened.kept_view("a", 0, "original").as_deref(), Some("another view"));
        for (call, part, original) in [("b", 0, "original"), ("a", 1, "original"), ("a", 0, "edited")] {
            assert_eq!(reopened.kept_view(call, part, original), None);
        }
        reopened.drop_view("a", 0, "original");
        assert_eq!(store.kept_view("a", 0, "original"), None);
        assert!(store.originals().is_empty(), "a view that names no handle stores no original");
    }

    #[test]
    fn secrets_and_a_store_that_keeps_nothing_give_no_view() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let secret = format!("AWS key AKIA{}", "ABCDEFGH23456789");
        assert!(store.keep_view("a", 0, &secret, "view").is_err());
        assert!(store.keep_view("a", 0, "original", &secret).is_err());
        assert!(store.view_files().is_empty());
        assert!(Store::unstored().keep_view("a", 0, "original", "view").is_err());
    }

    #[test]
    fn views_in_use_are_renewed_and_bring_their_original_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let handle = store.put("original").unwrap();
        store.keep_view("a", 0, "original", &format!("view of {handle}")).unwrap();
        store.keep_view("b", 0, "unused", "view").unwrap();
        age(&store, 6 * 86400);
        assert!(store.kept_view("a", 0, "original").is_some());
        std::fs::remove_file(store.dir.join(format!("{handle}.txt"))).unwrap();
        assert!(store.kept_view("a", 0, "original").is_some());
        assert_eq!(store.original_text(&handle).as_deref(), Some("original"));
        store.expire_views(UNIX_EPOCH.elapsed().unwrap().as_secs() + 2 * 86400);
        assert!(store.kept_view("a", 0, "original").is_some());
        assert_eq!(store.kept_view("b", 0, "unused"), None);
    }

    #[test]
    fn forgetting_and_the_size_limit_cover_views() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::new(dir.path()).unwrap();
        let handle = store.put("original").unwrap();
        store.keep_view("a", 0, "original", "view").unwrap();
        store.keep_view("a", 0, "other", "view").unwrap();
        assert!(store.forget_one(&handle));
        assert_eq!(store.kept_view("a", 0, "original"), None);
        assert!(store.kept_view("a", 0, "other").is_some());
        store.forget();
        assert_eq!(store.kept_view("a", 0, "other"), None);

        store.keep_view("old", 0, "original", &"x".repeat(800)).unwrap();
        age(&store, 2 * 86400);
        store.keep_view("new", 0, "original", &"x".repeat(800)).unwrap();
        store.max_bytes = 1000;
        assert_eq!(store.size(), 1600);
        store.cleanup();
        assert_eq!(store.kept_view("old", 0, "original"), None);
        assert!(store.kept_view("new", 0, "original").is_some());
    }
}
